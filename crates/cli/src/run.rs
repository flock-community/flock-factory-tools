//! `factory run …`: start, drive and answer runs in the product repository (DESIGN §3).

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use clap::{Args, Subcommand};
use profile::Factory;
use runtime::{
    AnswerSource, AnyPath, CheckPurpose, Driver, Error, Event, GitPublisher, GitWorkspace, Item,
    ItemKind, Launcher, NewRun, Outcome, ProgramLauncher, Progress, PsProcesses, RandomIds, Record,
    RefReview, Seams, ShellCommands, StartMode, Status, Store, SystemClock, WriteRules,
};
use time::OffsetDateTime;

/// How often a driver that waits at a gate looks for answers.
const POLL: Duration = Duration::from_secs(1);
/// How often it looks whether it was asked to stop meanwhile.
const STOP_POLL: Duration = Duration::from_millis(50);

#[derive(Subcommand, Debug)]
pub enum RunCommand {
    /// Create a run in the product repository you are in, and print its id.
    ///
    /// When the repository was synced, the synced files must match `.factory/sync.lock`, be
    /// for this factory and version, and be committed.
    ///
    /// Exit codes: 0 created; 1 the factory has errors, or the ticket has an unfinished run;
    /// 2 not in a git repository, the synced files refused, usage, or another error.
    Start {
        /// The directory holding `factory.yaml` [default: the one `factory sync` last used here].
        factory: Option<PathBuf>,
        /// The run's input as text.
        #[arg(long, required_unless_present = "input", conflicts_with = "input")]
        idea: Option<String>,
        /// The run's input from a file.
        #[arg(long, value_name = "FILE")]
        input: Option<PathBuf>,
        /// A ticket key, kept for tracing.
        #[arg(long, value_name = "KEY")]
        ticket: Option<String>,
    },
    /// Drive a run until it is done or failed, waiting at gates. Prints every event. Ctrl-C
    /// ends its workers and leaves the run for `resume`. Workers are Claude Code, from the
    /// files `factory sync` wrote, unless `--launcher` names a program.
    ///
    /// Exit codes: 0 done; 1 failed; 3 interrupted, needs `resume`; 2 anything else.
    Drive(DriveArgs),
    /// Drive a run whose driver is gone: stop its leftover workers, put the branch and the
    /// worktree back at the last commit the runtime recorded and start the current stages again.
    ///
    /// Exit codes: as for `drive`.
    Resume(DriveArgs),
    /// List the gates and questions that wait for an answer.
    Questions {
        /// The run [default: the only unfinished run].
        run: Option<String>,
        /// Print a JSON array.
        #[arg(long)]
        json: bool,
    },
    /// Answer a gate or a question.
    ///
    /// Exit codes: 0 accepted; 1 refused (unknown id, already answered, answer not allowed);
    /// 2 another error.
    Answer {
        /// The id from `run questions`, as in `20261218-153000.1`.
        id: String,
        /// One of the gate's answers, or the answer to a question.
        answer: String,
        /// Notes for the next stage.
        notes: Option<String>,
    },
    /// State, history, failed checks and open review threads.
    Status {
        /// The run [default: the only unfinished run].
        run: Option<String>,
    },
}

#[derive(Args, Debug)]
pub struct DriveArgs {
    /// The run [default: the only unfinished run].
    run: Option<String>,
    /// The program that runs each worker: the request as JSON on stdin, the result as JSON on
    /// stdout.
    #[arg(long, value_name = "PROGRAM")]
    launcher: Option<PathBuf>,
    /// Seconds a worker may run before its process group is ended.
    #[arg(long, value_name = "SECONDS", default_value_t = 3600.0)]
    worker_timeout: f64,
    /// Claude Code's `--max-turns` for each stage start.
    #[arg(long, value_name = "N", default_value_t = claude_code::MAX_TURNS, conflicts_with = "launcher")]
    max_turns: u32,
    /// Claude Code's `--max-budget-usd` for each stage start.
    #[arg(long, value_name = "USD", default_value_t = claude_code::MAX_BUDGET_USD, conflicts_with = "launcher")]
    max_budget_usd: f64,
}

/// Why a command stopped, with its exit code.
pub(crate) struct Fail(pub u8, pub String);

impl Fail {
    pub(crate) fn usage(message: impl Into<String>) -> Fail {
        Fail(2, message.into())
    }
}

impl From<Error> for Fail {
    fn from(error: Error) -> Fail {
        let code = match error {
            Error::TicketBusy { .. }
            | Error::UnknownItem { .. }
            | Error::AlreadyAnswered { .. }
            | Error::AnswerNotAllowed { .. } => 1,
            _ => 2,
        };
        Fail(code, error.to_string())
    }
}

pub fn run(command: RunCommand) -> ExitCode {
    let (name, result) = match command {
        RunCommand::Start {
            factory,
            idea,
            input,
            ticket,
        } => ("start", start(factory, idea, input, ticket.as_deref())),
        RunCommand::Drive(args) => ("drive", human().and_then(|()| drive(args, false))),
        RunCommand::Resume(args) => ("resume", human().and_then(|()| drive(args, true))),
        RunCommand::Questions { run, json } => ("questions", questions(run, json)),
        RunCommand::Answer { id, answer, notes } => (
            "answer",
            human().and_then(|()| answer_item(&id, &answer, notes.as_deref())),
        ),
        RunCommand::Status { run } => ("status", status(run)),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(Fail(code, message)) => {
            eprintln!("factory run {name}: {message}");
            ExitCode::from(code)
        }
    }
}

/// DESIGN §4: only a human answers and drives, whatever a worker's deny rules say.
fn human() -> Result<(), Fail> {
    if std::env::var_os("CLAUDECODE").is_some() {
        return Err(Fail::usage(
            "refused: CLAUDECODE is set, so this is a Claude Code tool call; answer and drive from your own terminal",
        ));
    }
    if crate::review::calling_worker(false)
        .map_err(Fail::usage)?
        .is_some()
    {
        return Err(Fail::usage(
            "refused: this runs inside a worker's process tree; only a human answers and drives",
        ));
    }
    Ok(())
}

/// The product repository's main checkout, from wherever this was called.
pub(crate) fn product() -> Result<PathBuf, Fail> {
    let here = std::env::current_dir().map_err(|e| Fail::usage(e.to_string()))?;
    runtime::product_repo(&here).map_err(|e| Fail::usage(e.to_string()))
}

fn runs_dir(repo: &Path) -> PathBuf {
    repo.join(".factory").join("runs")
}

/// The named run, or the only unfinished one, or for `run status` without any, the last run.
fn resolve_or_last(repo: &Path, run: Option<String>) -> Result<Store, Fail> {
    if run.is_some() {
        return resolve(repo, run);
    }
    let mut finished = Vec::new();
    if let Ok(entries) = fs::read_dir(runs_dir(repo)) {
        for entry in entries.flatten() {
            let store = Store::open(entry.path());
            match store.state() {
                Ok(state) if state.status.finished() => finished.push((state.id, store)),
                // An unfinished run: `resolve` picks it or says which to name.
                Ok(_) => return resolve(repo, None),
                Err(_) => {}
            }
        }
    }
    // Run ids are start times, so the greatest is the last.
    finished.sort_by(|a, b| a.0.cmp(&b.0));
    match finished.pop() {
        Some((_, store)) => Ok(store),
        None => Err(Fail::usage(
            "no run yet; start one with `factory run start`",
        )),
    }
}

/// The named run, or the only unfinished one.
fn resolve(repo: &Path, run: Option<String>) -> Result<Store, Fail> {
    let runs = runs_dir(repo);
    if let Some(id) = run {
        let store = Store::open(runs.join(&id));
        if !store.dir().join("events.jsonl").is_file() {
            return Err(Fail::usage(format!("no run {id} in {}", runs.display())));
        }
        return Ok(store);
    }
    let mut unfinished = Vec::new();
    if let Ok(entries) = fs::read_dir(&runs) {
        for entry in entries.flatten() {
            let store = Store::open(entry.path());
            if let Ok(state) = store.state()
                && !state.status.finished()
            {
                unfinished.push((state.id, store));
            }
        }
    }
    unfinished.sort_by(|a, b| a.0.cmp(&b.0));
    match unfinished.len() {
        1 => Ok(unfinished.remove(0).1),
        0 => Err(Fail::usage(
            "no unfinished run; start one with `factory run start`",
        )),
        _ => {
            let ids: Vec<&str> = unfinished.iter().map(|(id, _)| id.as_str()).collect();
            Err(Fail::usage(format!(
                "several unfinished runs, name one: {}",
                ids.join(", ")
            )))
        }
    }
}

fn load(dir: &Path, errors_code: u8) -> Result<Factory, Fail> {
    let loaded = profile::load(dir);
    for diagnostic in &loaded.diagnostics {
        eprintln!("{diagnostic}");
    }
    match loaded.factory {
        Some(factory) if !loaded.has_errors() => Ok(factory),
        _ => Err(Fail(
            errors_code,
            format!("the factory in {} has errors", dir.display()),
        )),
    }
}

fn start(
    factory_dir: Option<PathBuf>,
    idea: Option<String>,
    input: Option<PathBuf>,
    ticket: Option<&str>,
) -> Result<u8, Fail> {
    let repo = product()?;
    let lock = claude_code::read_lock(&repo).map_err(|e| Fail::usage(e.to_string()))?;
    let factory_dir = match (factory_dir, &lock) {
        (Some(dir), _) => dir,
        (
            None,
            Some(claude_code::SyncLock {
                path: Some(path), ..
            }),
        ) => path.clone(),
        (None, _) => {
            return Err(Fail::usage(
                "give the factory directory or run `factory sync <factory>`",
            ));
        }
    };
    let factory_dir = factory_dir.as_path();
    if !factory_dir.join("factory.yaml").is_file() {
        return Err(Fail(
            1,
            format!("no factory.yaml in {}", factory_dir.display()),
        ));
    }
    let factory = load(factory_dir, 1)?;
    let factory_dir = fs::canonicalize(factory_dir).map_err(|e| Fail::usage(e.to_string()))?;
    let text = match (idea, input) {
        (Some(idea), _) => idea,
        (None, Some(file)) => fs::read_to_string(&file)
            .map_err(|e| Fail::usage(format!("{}: {e}", file.display())))?,
        (None, None) => return Err(Fail::usage("give --idea or --input")),
    };
    synced_for_start(&repo, &factory)?;
    let seam = |e: runtime::SeamError| Fail::usage(e.to_string());
    runtime::check_identity(&repo).map_err(seam)?;
    runtime::exclude_run_directory(&repo).map_err(seam)?;

    let runs = runs_dir(&repo);
    let now = OffsetDateTime::now_utc();
    let base = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    );
    let mut number = 1;
    let (id, store) = loop {
        let id = match number {
            1 => base.clone(),
            n => format!("{base}-{n}"),
        };
        number += 1;
        if runs.join(&id).exists() {
            continue;
        }
        let branch = format!("factory/{id}");
        let new = NewRun {
            id: &id,
            factory: &factory,
            factory_ref: &factory_dir.to_string_lossy(),
            input: &text,
            ticket,
            branch: &branch,
        };
        match runtime::create(&runs, &new, &SystemClock) {
            Ok(store) => break (id, store),
            Err(Error::RunExists { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    };
    if let Err(error) = GitWorkspace::create(&repo, &format!("factory/{id}"), &store.worktree()) {
        // A run without its worktree can't be driven; leave nothing that looks like one.
        let _ = fs::remove_dir_all(store.dir());
        return Err(Fail::usage(error.to_string()));
    }
    println!("{id}");
    // stdout is the id alone, for scripts; what to do next is for the person.
    if lock.is_some() {
        eprintln!("next: factory run drive");
    } else {
        eprintln!(
            "next: factory run drive, once `factory sync <factory>` has run here (or with --launcher)"
        );
    }
    Ok(0)
}

/// DESIGN §4: when the repository was synced, a run starts only from what `sync` wrote, for
/// this factory, and committed, since the run's worktree holds only what is committed.
fn synced_for_start(repo: &Path, factory: &Factory) -> Result<(), Fail> {
    let Some(lock) = claude_code::read_lock(repo).map_err(|e| Fail::usage(e.to_string()))? else {
        return Ok(());
    };
    claude_code::verify(repo, repo).map_err(|e| Fail::usage(e.to_string().trim_end()))?;
    if lock.factory != factory.name || lock.version != factory.version {
        return Err(Fail::usage(format!(
            "the repository was synced for {} {}, not {} {}; run `factory sync` and commit .claude/",
            lock.factory, lock.version, factory.name, factory.version
        )));
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["status", "--porcelain", "--"])
        .args(SYNCED_PATHS)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Fail::usage(format!("cannot run git: {e}")))?;
    let changed = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() || !changed.trim().is_empty() {
        return Err(Fail::usage(format!(
            "commit the synced files first: the run's worktree holds only what is committed\n{}",
            changed.trim_end()
        )));
    }
    Ok(())
}

/// What `sync` writes in the product repository that the run's worktree must have.
const SYNCED_PATHS: [&str; 3] = [
    ".claude/skills",
    ".claude/commands",
    ".claude/settings.json",
];

/// A drive's launcher and the write rules its workers are checked against.
type Workers = (Box<dyn Launcher>, Box<dyn WriteRules>);

/// The launcher and the write rules of a drive: a given program with no rules, or Claude Code
/// with the rules `sync` fixed.
fn workers(
    command: &str,
    args: &DriveArgs,
    repo: &Path,
    factory: &Factory,
    worktree: &Path,
) -> Result<Workers, Fail> {
    let limit = Duration::from_secs_f64(args.worker_timeout);
    if let Some(program) = &args.launcher {
        // Workers start in the worktree: a relative path must not be read from there.
        let program = if program.components().count() > 1 {
            fs::canonicalize(program)
                .map_err(|e| Fail::usage(format!("{}: {e}", program.display())))?
        } else {
            program.clone()
        };
        return Ok((
            Box::new(ProgramLauncher::new(program, limit)),
            Box::new(AnyPath),
        ));
    }
    if !(args.max_budget_usd.is_finite() && args.max_budget_usd > 0.0) || args.max_turns == 0 {
        return Err(Fail::usage(
            "--max-turns and --max-budget-usd take positive numbers",
        ));
    }
    let lock = claude_code::read_lock(repo).map_err(|e| Fail::usage(e.to_string()))?;
    let Some(lock) = lock else {
        return Err(Fail::usage(
            "this repository was never synced: run `factory sync <factory>` first, and commit .claude/",
        ));
    };
    if lock.factory != factory.name || lock.version != factory.version {
        return Err(Fail::usage(format!(
            "the repository was synced for {} {}, not {} {}; run `factory sync` first",
            lock.factory, lock.version, factory.name, factory.version
        )));
    }
    let installed = claude_code::check_version(Path::new(CLAUDE)).map_err(Fail::usage)?;
    if let Some(warning) = installed.warning() {
        eprintln!("factory run {command}: warning: {warning}");
    }
    claude_code::verify(repo, worktree).map_err(|e| Fail::usage(e.to_string().trim_end()))?;
    let rules =
        claude_code::SyncedWriteRules::load(repo, factory.workers.keys().map(String::as_str))
            .map_err(|e| Fail::usage(e.to_string().trim_end()))?;
    let limits = claude_code::Limits {
        max_turns: args.max_turns,
        max_budget_usd: args.max_budget_usd,
    };
    let mut launcher =
        claude_code::ClaudeLauncher::new(CLAUDE, repo, limits, limit).with_installed(installed);
    // `factory review append` in a worker must be this factory, also when it isn't installed.
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        launcher = launcher.with_tools_first(&dir);
    }
    Ok((Box::new(launcher), Box::new(rules)))
}

/// Claude Code, as found on the `PATH`.
const CLAUDE: &str = "claude";

fn drive(args: DriveArgs, resume: bool) -> Result<u8, Fail> {
    if !(args.worker_timeout.is_finite() && args.worker_timeout > 0.0) {
        return Err(Fail::usage(
            "--worker-timeout takes a positive number of seconds",
        ));
    }
    let command = if resume { "resume" } else { "drive" };
    let repo = product()?;
    let store = resolve(&repo, args.run.clone())?;
    let state = store.state()?;
    // Before the sync and the worktree are looked at: a done run's worktree is gone.
    match state.status {
        Status::Done => {
            eprintln!(
                "factory run {command}: run {} is already done; nothing to drive",
                state.id
            );
            return Ok(0);
        }
        Status::Failed => {
            let reason = state.failure.as_deref().unwrap_or("no reason recorded");
            eprintln!(
                "factory run {command}: run {} has already failed: {}; nothing to drive",
                state.id,
                reason.replace('\n', " ")
            );
            return Ok(1);
        }
        _ => {}
    }
    let factory = load(Path::new(&state.factory.reference), 2)?;
    let (launcher, write_rules) = workers(command, &args, &repo, &factory, &store.worktree())?;
    let review = RefReview::new(&repo, &state.id).map_err(|e| Fail::usage(e.to_string()))?;
    let workspace = GitWorkspace::open(store.worktree(), &state.branch);
    let publisher = GitPublisher::new(&repo);
    let seams = Seams {
        launcher: launcher.as_ref(),
        workspace: &workspace,
        review: &review,
        commands: &ShellCommands,
        publisher: &publisher,
        clock: &SystemClock,
        ids: &RandomIds,
        processes: &PsProcesses,
        write_rules: write_rules.as_ref(),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
        .map_err(|e| Fail::usage(format!("cannot handle Ctrl-C: {e}")))?;
    let mut driver = Driver::open(&factory, store, seams)?;
    driver.observe(|record| println!("{}", describe(record)));
    driver.stop_when(&stop);
    let mut wait = |_: &runtime::RunState| {
        let since = Instant::now();
        while since.elapsed() < POLL && !stop.load(Ordering::SeqCst) {
            sleep(STOP_POLL);
        }
        true
    };
    let progress = if resume {
        driver.resume_while(&mut wait)?
    } else {
        driver.drive_while(&mut wait)?
    };
    Ok(match progress {
        Progress::Done => 0,
        Progress::Failed => 1,
        Progress::Interrupted => {
            let how = if stop.load(Ordering::SeqCst) {
                "stopped"
            } else {
                "interrupted"
            };
            eprintln!(
                "factory run: {how}; go on with `factory run resume {}`",
                driver.state().id
            );
            3
        }
        // `drive_while` waits for as long as it is asked to.
        Progress::Waiting => 2,
    })
}

fn questions(run: Option<String>, json: bool) -> Result<u8, Fail> {
    let repo = product()?;
    let store = resolve(&repo, run)?;
    let open = runtime::questions(&store)?;
    if json {
        let text = serde_json::to_string_pretty(&open).map_err(|e| Fail::usage(e.to_string()))?;
        println!("{text}");
    } else if open.is_empty() {
        println!("nothing waits for an answer");
    } else {
        for item in &open {
            print!("{}", show_item(item));
        }
    }
    Ok(0)
}

fn answer_item(id: &str, answer: &str, notes: Option<&str>) -> Result<u8, Fail> {
    let repo = product()?;
    let unknown = || Fail::from(Error::UnknownItem { id: id.to_string() });
    let (run, _) = id.rsplit_once('.').ok_or_else(unknown)?;
    let store = Store::open(runs_dir(&repo).join(run));
    if run.is_empty() || run.contains('/') || !store.dir().join("events.jsonl").is_file() {
        return Err(unknown());
    }
    runtime::answer(&store, id, answer, notes, &AnswerSource::Terminal)?;
    println!("{id}: {answer}");
    Ok(0)
}

fn status(run: Option<String>) -> Result<u8, Fail> {
    let repo = product()?;
    let store = resolve_or_last(&repo, run)?;
    let report = runtime::status(&store)?;
    let run = &report.run;
    let mut out = String::new();
    let _ = writeln!(out, "run {}: {}", run.id, json_word(&run.status));
    if let Some(failure) = &run.failure {
        let _ = writeln!(out, "  failure: {failure}");
    }
    let _ = writeln!(
        out,
        "  factory {} {}, branch {}{}",
        run.factory.name,
        run.factory.version,
        run.branch,
        run.ticket
            .as_ref()
            .map_or(String::new(), |t| format!(", ticket {t}"))
    );
    if !run.current.is_empty() {
        let _ = writeln!(out, "  current: {}", run.current.join(", "));
    }
    let _ = writeln!(out, "history:");
    for record in &report.history {
        let _ = writeln!(out, "  {}", describe(record));
    }
    let _ = writeln!(out, "summaries:");
    if run.summaries.is_empty() {
        let _ = writeln!(out, "  none");
    }
    // Whole: a define run's tickets exist nowhere else.
    for summary in &run.summaries {
        let _ = writeln!(out, "  {}, round {}:", summary.stage, summary.round);
        for line in summary.summary.lines() {
            let _ = writeln!(out, "    {line}");
        }
    }
    let _ = writeln!(out, "failed checks:");
    if report.failed_checks.is_empty() {
        let _ = writeln!(out, "  none");
    }
    for failed in &report.failed_checks {
        let stage = failed.stage.as_deref().unwrap_or("start");
        let _ = writeln!(out, "  {stage} round {}: {}", failed.round, failed.check);
        for line in failed.detail.lines() {
            let _ = writeln!(out, "    {line}");
        }
    }
    let _ = writeln!(out, "open review threads:");
    let review = RefReview::new(&repo, &run.id).map_err(|e| Fail::usage(e.to_string()))?;
    let text = runtime::Review::read(&review).map_err(|e| Fail::usage(e.to_string()))?;
    if text.is_empty() {
        let _ = writeln!(out, "  none: the review starts with the first drive");
    } else {
        match runtime::open_threads(&review) {
            Ok(threads) if threads.is_empty() => {
                let _ = writeln!(out, "  none");
            }
            Ok(threads) => {
                for thread in threads {
                    let text = |key: &str| thread[key].as_str().unwrap_or_default().to_string();
                    let blocking = if thread["blocking"] == true {
                        ", blocking"
                    } else {
                        ""
                    };
                    let _ = writeln!(
                        out,
                        "  {} ({}{blocking}): {}",
                        text("id"),
                        text("kind"),
                        text("body")
                    );
                    for tag in thread["tags"].as_array().into_iter().flatten() {
                        let _ = writeln!(out, "    tag {}", runtime::tag_text(tag));
                    }
                }
            }
            Err(error) => {
                let _ = writeln!(out, "  the review can't be read: {error}");
            }
        }
    }
    let _ = writeln!(out, "waiting for you:");
    if report.open.is_empty() {
        let _ = writeln!(out, "  nothing");
    }
    for item in &report.open {
        for line in show_item(item).lines() {
            let _ = writeln!(out, "  {line}");
        }
    }
    print!("{out}");
    Ok(0)
}

fn show_item(item: &Item) -> String {
    let mut out = String::new();
    let kind = json_word(&item.kind);
    let stage = item.stage.as_deref().unwrap_or("start");
    let what = match (&item.kind, &item.gate) {
        (ItemKind::Gate, Some(gate)) => format!("{kind} {gate} of {stage}"),
        _ => format!("{kind} of {stage}"),
    };
    let _ = writeln!(out, "{}  {what}, round {}", item.id, item.round);
    for line in item.prompt.lines() {
        let _ = writeln!(out, "  {line}");
    }
    if item.answers.is_empty() {
        let _ = writeln!(out, "  answer: any text");
    } else {
        let _ = writeln!(out, "  answers: {}", item.answers.join(", "));
    }
    if !item.evidence.trim().is_empty() {
        let _ = writeln!(out, "  evidence:");
        for line in item.evidence.lines() {
            let _ = writeln!(out, "    {line}");
        }
    }
    out
}

/// A value's JSON spelling, for enums that serialize as one word.
fn json_word(value: &impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn node(stage: &Option<String>) -> &str {
    stage.as_deref().unwrap_or("start")
}

/// One event as one line.
pub(crate) fn describe(record: &Record) -> String {
    let detail = match &record.event {
        Event::RunCreated { id, branch, .. } => format!("run-created {id} on {branch}"),
        Event::RunStarted { base, .. } => format!("run-started at {}", short(base)),
        Event::StageStarted {
            stage,
            worker,
            round,
            mode,
            ..
        } => {
            let how = match mode {
                StartMode::Start => "",
                StartMode::Resume => ", resumed with answers",
                StartMode::Restart => ", again",
            };
            format!("stage-started {stage} round {round} ({worker}{how})")
        }
        Event::WorkerExited {
            stage,
            round,
            exit_code,
            timed_out,
            outcome,
            denials,
            ..
        } => {
            let outcome = match outcome {
                Outcome::Done { .. } => "done".to_string(),
                Outcome::Questions { questions } => format!("{} questions", questions.len()),
                Outcome::Failed { reason } => format!("failed: {reason}"),
                Outcome::Interrupted => "interrupted".to_string(),
            };
            let limit = if *timed_out { ", timed out" } else { "" };
            let denied = match denials.len() {
                0 => String::new(),
                n => format!(", {n} tool calls denied"),
            };
            format!(
                "worker-exited {stage} round {round}: {outcome} (exit {exit_code}{limit}{denied})"
            )
        }
        Event::Interrupted { stages, requested } => {
            let how = if *requested { " (stop requested)" } else { "" };
            format!("interrupted {}{how}", stages.join(", "))
        }
        Event::WorkRejected {
            stages,
            moved,
            paths,
        } => {
            let why = match moved {
                Some(found) => format!("the head moved to {}", short(found)),
                None => format!("not theirs to write: {}", paths.join(", ")),
            };
            format!("work-rejected {}: {why}", stages.join(", "))
        }
        Event::Resumed { stages } => format!("resumed {}", stages.join(", ")),
        Event::WorkerProgram {
            program,
            version,
            checked_against,
        } => format!("worker-program {program} {version} (checked against {checked_against})"),
        Event::Committed { head, moved } => {
            let how = if *moved { "" } else { " (nothing changed)" };
            format!("committed {}{how}", short(head))
        }
        Event::ChecksEvaluated {
            stage,
            round,
            purpose,
            results,
        } => {
            let what = match purpose {
                CheckPurpose::Checks => "checks",
                CheckPurpose::Edges => "edge conditions",
            };
            let results: Vec<String> = results
                .iter()
                .map(|r| format!("{} {}", r.check, if r.passed { "passed" } else { "failed" }))
                .collect();
            format!(
                "checks-evaluated {} round {round} {what}: {}",
                node(stage),
                results.join("; ")
            )
        }
        Event::StageFailed {
            stage, round, to, ..
        } => format!("stage-failed {stage} round {round}, next {to}"),
        Event::ItemOpened(item) => {
            let gate = item
                .gate
                .as_deref()
                .map_or(String::new(), |g| format!(" {g}"));
            format!(
                "item-opened {} {}{gate} of {}: answer with `factory run answer {} <answer>`",
                item.id,
                json_word(&item.kind),
                node(&item.stage),
                item.id
            )
        }
        Event::ItemAnswered {
            id, answer, source, ..
        } => {
            let from = match source {
                Some(AnswerSource::Terminal) => "from a terminal".to_string(),
                Some(AnswerSource::ControlRoom { session }) => format!(
                    "from control-room session {}",
                    session.chars().take(8).collect::<String>()
                ),
                None => "source not recorded".to_string(),
            };
            format!("item-answered {id}: {answer} ({from})")
        }
        Event::StartAllowed { stage, .. } => format!("start-allowed {}", node(stage)),
        Event::ChoiceNeeded { stage, eligible } => {
            format!("choice-needed {}: {}", node(stage), eligible.join(", "))
        }
        Event::ChoiceStarted { stage, attempt, .. } => {
            format!("choice-started {} attempt {attempt}", node(stage))
        }
        Event::ChoiceExited {
            stage,
            choice,
            accepted,
            exit_code,
            ..
        } => {
            let choice = choice.as_deref().unwrap_or("nothing");
            let verdict = if *accepted { "accepted" } else { "refused" };
            format!(
                "choice-exited {}: {choice}, {verdict} (exit {exit_code})",
                node(stage)
            )
        }
        Event::EdgesFollowed {
            stage, round, to, ..
        } => format!(
            "edges-followed {} round {round} to {}",
            node(stage),
            to.join(", ")
        ),
        Event::RunDone => "run-done".to_string(),
        Event::Published { publication } => match &publication.result {
            Some(result) => format!(
                "published: {}; result: {}",
                publication.note,
                result.display()
            ),
            None => format!("published: {}", publication.note),
        },
        Event::RunFailed { reason } => format!("run-failed: {reason}"),
    };
    // One line per event, whatever a reason or summary holds.
    format!("{} {}", record.at, detail.replace('\n', " / "))
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}
