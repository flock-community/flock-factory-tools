//! `factory run …`: start, drive and answer runs in the product repository (DESIGN §3).

use std::cmp::Reverse;
use std::collections::BTreeMap;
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
use runtime::egress::{factory_network, worker_networks};
use runtime::{
    AnswerSource, AnyPath, CheckPurpose, ConfinedCommands, Confinement, DriveOptions, Driver,
    DriverLock, Error, Event, GitPublisher, GitWorkspace, Isolation, IsolationKind, Item, ItemKind,
    Launcher, NETWORK, NewRun, Outcome, ProgramLauncher, Progress, PsProcesses, QueueFile,
    RandomIds, Record, RefReview, Rerun, Seams, StartMode, Status, Store, SystemClock, Times,
    WORKER_TIMEOUT, WaitingAt, WriteRules,
};
use serde_json::Value;
use time::OffsetDateTime;

use crate::items;
use crate::watch::printable;

/// How often a driver that waits at a gate looks for answers.
const POLL: Duration = Duration::from_secs(1);
/// How often it looks whether it was asked to stop meanwhile.
const STOP_POLL: Duration = Duration::from_millis(50);

#[derive(Subcommand, Debug)]
pub enum RunCommand {
    /// Create a run in the product repository you are in, and print its id.
    ///
    /// When the repository was synced, the synced files must match `.claude/factory.json` and
    /// `.factory/sync.lock`, be for this factory and version, and be committed.
    ///
    /// Exit codes: 0 created; 1 the factory has errors, the ticket has an unfinished run, or the
    /// input of a run with a ticket key has no example or too many for the factory's `x-tickets`;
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
        #[command(flatten)]
        isolation: IsolationArgs,
    },
    /// Drive a run until it is done or failed, waiting at gates. Prints every event. Ctrl-C
    /// ends its workers and leaves the run for `resume`. Workers are Claude Code, from the
    /// files `factory sync` wrote when the run started, unless `--launcher` names a program.
    ///
    /// Exit codes: 0 done; 1 failed; 3 interrupted, needs `resume`; 4 with `--no-wait`, the
    /// run waits for an answer: the open items are printed, `run answer` them and `resume`;
    /// 2 anything else.
    Drive(DriveArgs),
    /// Drive a run whose driver is gone: stop its leftover workers, put the branch and the
    /// worktree back at the last commit the runtime recorded and start the current stages again.
    ///
    /// Exit codes: as for `drive`.
    Resume(DriveArgs),
    /// Do one stage of an earlier run again, with the factory as it is now, in a new run that
    /// starts where that stage started: at its commit, with the review and the results it had.
    /// To see what a change to a prompt, a permission, a check or these tools does.
    ///
    /// Only that stage runs: its analysers, its worker and its checks. No gate is asked, no edge
    /// followed, nothing published, and the earlier run stays as it is. Ends with the two next to
    /// each other, also on top of the new run's `result.md`.
    ///
    /// Exit codes: 0 the stage ended and its checks passed; 1 it failed, or its worker asked
    /// questions; 3 interrupted: start it again; 2 anything else, also when the earlier run no
    /// longer has what the stage started with.
    Again {
        /// The earlier run. One still going will do, when the stage has ended in it.
        run: String,
        /// The stage.
        stage: String,
        /// Its round [default: its last].
        #[arg(long, value_name = "N")]
        round: Option<u64>,
        #[command(flatten)]
        how: LaunchArgs,
    },
    /// List the gates and questions that wait for an answer.
    Questions {
        /// The run [default: the only unfinished run].
        run: Option<String>,
        /// Print a JSON array.
        #[arg(long)]
        json: bool,
    },
    /// Answer a gate or a question, or with `--suggested` every open question whose worker
    /// suggested an answer.
    ///
    /// Exit codes: 0 accepted; 1 refused (unknown id, already answered, answer not allowed, no
    /// suggestion to take); 2 another error.
    Answer {
        /// The id from `run questions`, as in `20261218-153000.1`, or its number alone (`1`)
        /// when one run waits. With `--suggested`: the run [default: the only unfinished run].
        #[arg(value_name = "ID|RUN", required_unless_present = "suggested")]
        id: Option<String>,
        /// One of the gate's answers, or the answer to a question.
        #[arg(required_unless_present = "suggested")]
        answer: Option<String>,
        /// Notes for the next stage.
        notes: Option<String>,
        /// Answer each open question that carries a suggestion with it. A gate has none.
        #[arg(long, conflicts_with_all = ["answer", "notes"])]
        suggested: bool,
    },
    /// Close a review thread as a person: for a finding that is wrong or settled.
    ///
    /// Appends an ORF `status` event as you (`git config user.name`, type `human`). A run that
    /// waits keeps waiting: answer its gate as before. Exit codes: 0 closed; 1 refused by ORF's
    /// writer rules; 2 another error, also inside a worker or a Claude Code tool call.
    Close {
        /// The thread root's comment id, as `run status` lists it.
        thread: String,
        /// How it ends.
        status: Closing,
        /// Why, for the review and the pull request.
        reason: String,
        /// The run [default: the only unfinished run].
        #[arg(long)]
        run: Option<String>,
    },
    /// Publish a done run again: push the branch and the review when `origin` lacks them, open
    /// the pull request when the branch has none. Changes nothing when all is there.
    ///
    /// Exit codes: 0 all is there, or the run changed nothing; 1 something is still missing,
    /// or the run is not done; 2 another error.
    Publish {
        /// The run [default: the only unfinished run, else the last one].
        run: Option<String>,
    },
    /// Where a run is and what waits for you; with the run named, its whole record: history,
    /// summaries, failed checks, grades and open review threads.
    Status {
        /// The run [default: the only unfinished run, else the last one].
        run: Option<String>,
    },
    /// Where the time of the last finished runs went: how long each step took, how long they
    /// waited for a person, and which checks sent work back.
    Times {
        /// How many runs, the latest first.
        #[arg(long, value_name = "N", default_value_t = 20, value_parser = clap::value_parser!(u16).range(1..))]
        last: u16,
    },
}

/// How a run's workers and `run` checks are confined (DESIGN §8), fixed when it starts. What a
/// machine needs is the same for every run on it, so each can be set once in the environment;
/// `/factory` in a Claude Code session has no other way to give it.
#[derive(Args, Debug, Default, Clone)]
pub struct IsolationArgs {
    /// `bwrap` (Linux) or `seatbelt` (macOS): the machine read-only, the worktree writable, the
    /// environment a list; `none`: as you, with your environment and home [default: what this
    /// machine has of the first two].
    #[arg(long, value_name = "KIND", env = "FACTORY_ISOLATION")]
    isolation: Option<String>,
    /// A folder workers and checks may also write, shared with this machine and every other run.
    /// Several in one value have a `:` between them.
    #[arg(
        long = "writable",
        value_name = "PATH",
        env = "FACTORY_WRITABLE",
        value_delimiter = ':'
    )]
    writable: Vec<PathBuf>,
    /// A build cache (`~/.gradle`): every worker and check finds it as it is on this machine, and
    /// what it changes there is gone when it ends. Needs bubblewrap 0.11 on Linux. On a Mac:
    /// `.gradle`, `.m2/repository`, `.npm` and `.cargo`, of which each gets a copy [default:
    /// those that this project's build uses].
    #[arg(
        long = "cache",
        value_name = "PATH",
        env = "FACTORY_CACHES",
        value_delimiter = ':'
    )]
    caches: Vec<PathBuf>,
    /// A folder every worker and check gets empty and to itself, also inside a `--writable` one
    /// or a `--cache`: where daemons register, so that none outside is found and does the work there.
    #[arg(
        long = "private",
        value_name = "PATH",
        env = "FACTORY_PRIVATE",
        value_delimiter = ':'
    )]
    private: Vec<PathBuf>,
    /// An environment variable passed in besides the base list, by name.
    #[arg(
        long = "env",
        value_name = "NAME",
        env = "FACTORY_ENV",
        value_delimiter = ':'
    )]
    env: Vec<String>,
}

impl IsolationArgs {
    /// As [`resolve`](Self::resolve), but where bubblewrap is missing and no kind was asked
    /// for, `none`: the doctor still reports, and its isolation item says why.
    pub(crate) fn resolve_or_none(&self) -> Result<Isolation, Fail> {
        if self.isolation.is_none() && IsolationKind::here().is_none() {
            return Ok(Isolation::default());
        }
        self.resolve()
    }

    /// The isolation a run gets, or why it gets none.
    pub(crate) fn resolve(&self) -> Result<Isolation, Fail> {
        let kind = match &self.isolation {
            Some(word) => word.parse::<IsolationKind>().map_err(Fail::usage)?,
            None => IsolationKind::here().ok_or_else(|| Fail::usage(runtime::NO_BWRAP))?,
        };
        if !kind.available() {
            return Err(Fail::usage(match kind {
                IsolationKind::Seatbelt => runtime::NO_SEATBELT,
                _ => runtime::NO_BWRAP,
            }));
        }
        if kind == IsolationKind::Bwrap {
            runtime::bwrap_works().map_err(Fail::usage)?;
        }
        let writable = folders("--writable", &self.writable)?;
        let mut caches = folders("--cache", &self.caches)?;
        if kind == IsolationKind::Bwrap && !caches.is_empty() && !runtime::layers_supported() {
            return Err(Fail::usage(format!("--cache {}", runtime::NO_LAYERS)));
        }
        if kind == IsolationKind::Seatbelt
            && let Some(cache) = caches
                .iter()
                .find(|cache| runtime::seatbelt::cache_variable(cache).is_none())
        {
            return Err(Fail::usage(format!(
                "--cache {}: on a Mac each worker and check gets a copy, and the factory can point a build at one of `.gradle`, `.m2/repository`, `.npm` and `.cargo` only; give this folder as `--writable`, which every process of every run then shares",
                cache.display()
            )));
        }
        let mut private = folders("--private", &self.private)?;
        if caches.is_empty() && writable.is_empty() && private.is_empty() {
            (caches, private) = usual_caches(kind);
        }
        for path in &private {
            if let Some(hidden) = writable
                .iter()
                .chain(&caches)
                .find(|folder| folder.starts_with(path))
            {
                return Err(Fail::usage(format!(
                    "--private {}: it is empty inside, which would hide `{}`, given to be shared or kept; give the folder within it that must not be shared",
                    path.display(),
                    hidden.display()
                )));
            }
        }
        for name in &self.env {
            let mut chars = name.chars();
            let first = chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
            if !first || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(Fail::usage(format!(
                    "--env {name}: give the name of an environment variable, not its value"
                )));
            }
        }
        Ok(Isolation {
            kind,
            writable,
            caches,
            private,
            env: self.env.clone(),
        })
    }
}

/// The caches of the build tools this product uses, and where their daemons register, for a run that
/// was given none: a build then works without any option. A daemon outside must not be found, since
/// what it does is not confined.
fn usual_caches(kind: IsolationKind) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let able = match kind {
        IsolationKind::None => false,
        IsolationKind::Bwrap => runtime::layers_supported(),
        IsolationKind::Seatbelt => true,
    };
    let (Some(home), Ok(repo), true) = (std::env::var_os("HOME"), product(), able) else {
        return Default::default();
    };
    let mut found = (Vec::new(), Vec::new());
    let there = |name: &str| Path::new(&home).join(name).canonicalize().ok();
    for (sign, cache, daemons) in [
        (
            "gradlew",
            ".gradle",
            &[
                ".gradle/daemon",
                ".local/share/kotlin/daemon",
                "Library/Application Support/kotlin/daemon",
            ][..],
        ),
        ("pom.xml", ".m2/repository", &[]),
        ("package.json", ".npm", &[]),
        ("Cargo.toml", ".cargo", &[]),
    ] {
        if repo.join(sign).is_file()
            && let Some(cache) = there(cache)
        {
            found.0.push(cache);
            found
                .1
                .extend(daemons.iter().filter_map(|name| there(name)));
        }
    }
    found
}

/// The folders given with `flag`, canonical. Each must be there: a confined process has a
/// read-only machine to mount it on.
fn folders(flag: &str, given: &[PathBuf]) -> Result<Vec<PathBuf>, Fail> {
    given
        .iter()
        .map(|path| {
            let found = fs::canonicalize(path).map_err(|e| {
                Fail::usage(format!(
                    "{flag} {}: {e}; it must exist, create it first",
                    path.display()
                ))
            })?;
            if !found.is_dir() {
                return Err(Fail::usage(format!(
                    "{flag} {}: not a folder",
                    path.display()
                )));
            }
            Ok(found)
        })
        .collect()
}

/// How `run close` ends a thread: ORF's statuses that close one.
#[derive(clap::ValueEnum, Clone, Copy, Debug)]
pub enum Closing {
    /// Settled: fixed, or answered.
    Resolved,
    /// Wrong, or not to be done.
    Wontfix,
}

#[derive(Args, Debug, Default)]
pub struct DriveArgs {
    /// The run [default: the only unfinished run].
    pub(crate) run: Option<String>,
    #[command(flatten)]
    pub(crate) how: LaunchArgs,
    /// When the run waits for an answer and nothing else can go on, end the drive and exit 4
    /// instead of waiting, for an operator that is itself a program.
    #[arg(long)]
    pub(crate) no_wait: bool,
}

/// What runs the workers, and how far.
#[derive(Args, Debug, Default, Clone)]
pub struct LaunchArgs {
    /// The program that runs each worker: the request as JSON on stdin, the result as JSON on
    /// stdout.
    #[arg(long, value_name = "PROGRAM")]
    pub(crate) launcher: Option<PathBuf>,
    /// Seconds a worker may run before its process tree is ended [default: what the last drive
    /// of this run was given, else `x-limits` of the factory, else 3600].
    #[arg(long, value_name = "SECONDS")]
    pub(crate) worker_timeout: Option<f64>,
    /// Claude Code's `--max-turns` for each stage start [default: what the last drive of this
    /// run was given, else no limit].
    #[arg(long, value_name = "N", conflicts_with = "launcher")]
    pub(crate) max_turns: Option<u32>,
    /// Claude Code's `--max-budget-usd` for each stage start [default: what the last drive of
    /// this run was given, else `x-limits` of the factory, else no limit].
    #[arg(long, value_name = "USD", conflicts_with = "launcher")]
    pub(crate) max_budget_usd: Option<f64>,
    /// How many checks may run at once on this machine, over all runs; the others wait for their
    /// turn [default: one for every 8 cores].
    #[arg(long, value_name = "N", env = "FACTORY_CHECKS", value_parser = clap::value_parser!(u16).range(1..))]
    pub(crate) checks: Option<u16>,
}

/// The limits a drive runs with: given, else the last drive's, else the factory's, else none but
/// the runtime's time limit.
pub(crate) struct Limits {
    worker_timeout: f64,
    max_turns: Option<u32>,
    max_budget_usd: Option<f64>,
}

impl LaunchArgs {
    /// The options that give another `factory` the same.
    pub(crate) fn as_options(&self) -> Vec<std::ffi::OsString> {
        let mut options = Vec::new();
        let mut give = |name: &str, value: Option<std::ffi::OsString>| {
            if let Some(value) = value {
                options.extend([name.into(), value]);
            }
        };
        give("--launcher", self.launcher.clone().map(Into::into));
        let number = |n: &dyn ToString| n.to_string().into();
        give("--worker-timeout", self.worker_timeout.map(|n| number(&n)));
        give("--max-turns", self.max_turns.map(|n| number(&n)));
        give("--max-budget-usd", self.max_budget_usd.map(|n| number(&n)));
        give("--checks", self.checks.map(|n| number(&n)));
        options
    }

    /// Checked, so that nothing is made for a drive that can't start.
    pub(crate) fn checked_limits(&self, last: Option<&DriveOptions>) -> Result<Limits, Fail> {
        let limits = self.limits(last, profile::Limits::default());
        if !(limits.worker_timeout.is_finite() && limits.worker_timeout > 0.0) {
            return Err(Fail::usage(
                "--worker-timeout takes a positive number of seconds",
            ));
        }
        let positive = |usd: f64| usd.is_finite() && usd > 0.0;
        if !limits.max_budget_usd.is_none_or(positive) || limits.max_turns == Some(0) {
            return Err(Fail::usage(
                "--max-turns and --max-budget-usd take positive numbers",
            ));
        }
        Ok(limits)
    }

    fn limits(&self, last: Option<&DriveOptions>, factory: profile::Limits) -> Limits {
        let last = last.cloned().unwrap_or_default();
        Limits {
            worker_timeout: self
                .worker_timeout
                .or(last.worker_timeout)
                .or(factory.timeout.map(|seconds| seconds as f64))
                .unwrap_or(WORKER_TIMEOUT.as_secs_f64()),
            max_turns: self.max_turns.or(last.max_turns),
            max_budget_usd: self
                .max_budget_usd
                .or(last.max_budget_usd)
                .or(factory.max_usd),
        }
    }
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
            isolation,
        } => (
            "start",
            isolation
                .resolve()
                .and_then(|isolation| start(factory, idea, input, ticket.as_deref(), &isolation)),
        ),
        RunCommand::Drive(args) => ("drive", human().and_then(|()| drive(args, false))),
        RunCommand::Resume(args) => ("resume", human().and_then(|()| drive(args, true))),
        RunCommand::Again {
            run,
            stage,
            round,
            how,
        } => (
            "again",
            human().and_then(|()| again(&run, &stage, round, how)),
        ),
        RunCommand::Questions { run, json } => ("questions", questions(run, json)),
        RunCommand::Answer {
            id, answer, notes, ..
        } => (
            "answer",
            human().and_then(|()| match (id, answer) {
                (Some(id), Some(answer)) => answer_item(&id, &answer, notes.as_deref()),
                (run, _) => answer_suggested(run),
            }),
        ),
        RunCommand::Close {
            thread,
            status,
            reason,
            run,
        } => (
            "close",
            human().and_then(|()| close_thread(run, &thread, status, &reason)),
        ),
        RunCommand::Publish { run } => ("publish", publish(run)),
        RunCommand::Status { run } => ("status", status(run)),
        RunCommand::Times { last } => ("times", times(last.into())),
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
pub(crate) fn human() -> Result<(), Fail> {
    // Inside a confinement the walk up the parent processes ends before the driver.
    if std::env::var_os(runtime::CONFINED).is_some() {
        return Err(Fail::usage(
            "refused: this runs inside a run's confinement; only a human answers and drives",
        ));
    }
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
pub(crate) fn resolve_or_last(repo: &Path, run: Option<String>) -> Result<Store, Fail> {
    if run.is_some() {
        return resolve(repo, run);
    }
    let mut finished = Vec::new();
    if let Ok(entries) = fs::read_dir(runs_dir(repo)) {
        for entry in entries.flatten() {
            let store = Store::open(entry.path());
            match store.state() {
                // Whoever names no run means one that delivers something.
                Ok(state) if state.again.is_some() => {}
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
pub(crate) fn resolve(repo: &Path, run: Option<String>) -> Result<Store, Fail> {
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
                && state.again.is_none()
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

pub(crate) fn load(dir: &Path, errors_code: u8) -> Result<Factory, Fail> {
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

/// The run's factory, from where the run keeps it, checked to be the one it was created with.
pub(crate) fn run_factory(store: &Store, state: &runtime::RunState) -> Result<Factory, String> {
    let dir = store.factory_dir(state);
    profile::load(&dir)
        .factory
        .filter(|f| f.name == state.factory.name && f.version == state.factory.version)
        .ok_or_else(|| {
            format!(
                "the run's factory {} {} can't be loaded from {}",
                state.factory.name,
                state.factory.version,
                dir.display()
            )
        })
}

/// Where the run's workers' synced files are read: the run's copy, or for a run created
/// before runs kept one, the product repository as it is now.
pub(crate) fn synced_root(repo: &Path, store: &Store, state: &runtime::RunState) -> PathBuf {
    if state.factory.kept {
        store.synced_copy()
    } else {
        repo.to_path_buf()
    }
}

fn start(
    factory_dir: Option<PathBuf>,
    idea: Option<String>,
    input: Option<PathBuf>,
    ticket: Option<&str>,
    isolation: &Isolation,
) -> Result<u8, Fail> {
    if let Ok(Some(note)) = std::env::current_dir()
        .map_err(Into::into)
        .and_then(|here| runtime::other_checkout(&here))
    {
        eprintln!("note: {note}");
    }
    let repo = product()?;
    if let (Some(here), Some(main)) = (started_from(&repo), runtime::default_branch(&repo))
        && here != main
    {
        eprintln!(
            "note: this checkout is on `{here}`: the run starts from it, and its pull request goes there when `origin` has it, not to `{main}`"
        );
    }
    // Read without judging: `synced_for_start` says what is wrong with the records.
    let recorded = claude_code::recorded_factory_path(&repo);
    let factory_dir = match (factory_dir, recorded) {
        (Some(dir), _) => dir,
        (None, Some(path)) => path,
        (None, None) => {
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
    let (text, input_file) = match (idea, input) {
        (Some(idea), _) => (idea, None),
        (None, Some(file)) => (
            fs::read_to_string(&file)
                .map_err(|e| Fail::usage(format!("{}: {e}", file.display())))?,
            Some(file.display().to_string()),
        ),
        (None, None) => return Err(Fail::usage("give --idea or --input")),
    };
    let (id, synced) = create_run(
        &repo,
        &Starting {
            factory_dir: &factory_dir,
            factory: &factory,
            input: &text,
            input_file: input_file.as_deref(),
            ticket,
            entry: None,
            isolation,
            again: None,
            at: None,
        },
    )?;
    println!("{id}");
    // stdout is the id alone, for scripts; what to do next is for the person.
    if synced {
        eprintln!("next: factory run drive {id}");
    } else {
        eprintln!(
            "next: run `factory sync <factory>`, commit `.claude/`, and start a new run; this run can only be driven with --launcher"
        );
    }
    Ok(0)
}

/// A run to create in the product repository: `run start`'s, or a trial's of the eval.
pub(crate) struct Starting<'a> {
    /// The factory directory, canonical: the run keeps a copy of it.
    pub factory_dir: &'a Path,
    pub factory: &'a Factory,
    pub input: &'a str,
    pub input_file: Option<&'a str>,
    pub ticket: Option<&'a str>,
    /// The stage the run enters at; `None` for `blueprint.start`.
    pub entry: Option<&'a str>,
    /// How its workers and checks are confined.
    pub isolation: &'a Isolation,
    /// The start of another run it does again, from where that one began.
    pub again: Option<&'a Rerun>,
    /// The commit and the branch the run starts from; `None` for what is checked out.
    pub at: Option<(&'a str, &'a str)>,
}

/// Creates the run at `repo`'s HEAD, as `run start` does, or where a rerun begins; its id, and
/// whether the repository was synced.
pub(crate) fn create_run(repo: &Path, s: &Starting<'_>) -> Result<(String, bool), Fail> {
    if s.isolation.kind != IsolationKind::None
        && let Some(file) = claude_sandbox_on(repo)
    {
        return Err(Fail::usage(format!(
            "{} sets `sandbox.enabled: true`, and Claude Code's own sandbox cannot be combined with `--isolation {}`: inside it every command fails, under bubblewrap with exit 0. Remove the key or set it to false, or start the run with `--isolation none`",
            file.display(),
            s.isolation.kind.word()
        )));
    }
    if s.isolation.kind != IsolationKind::None
        && let Some(path) = s.isolation.private.iter().find(|p| repo.starts_with(p))
    {
        return Err(Fail::usage(format!(
            "--private {}: it is empty inside, which would hide the repository {}",
            path.display(),
            repo.display()
        )));
    }
    // A rerun's worktree gets the synced files as they are, so a change can be tried uncommitted.
    let synced = synced_for_start(repo, s.factory, s.again.is_none(), s.at)?;
    let seam = |e: runtime::SeamError| Fail::usage(e.to_string());
    let head = runtime::start_commit(repo, s.at.map(|(commit, _)| commit)).map_err(start_failed)?;
    let commit = s.again.map_or(&head, |rerun| &rerun.base).clone();
    // Refused before anything is written; `runtime::start` reads them again at the same commits.
    runtime::addons_at(repo, &head, s.factory).map_err(start_failed)?;
    runtime::documents_at(repo, &commit, s.factory, s.input).map_err(start_failed)?;
    // DESIGN §3: after `run start` a run reads nothing that can change under it.
    let keep = runtime::Keep {
        factory: s.factory_dir.to_path_buf(),
        synced: if synced {
            let files =
                claude_code::run_files(repo).map_err(|e| Fail::usage(e.to_string().trim_end()))?;
            Some((repo.to_path_buf(), files))
        } else {
            None
        },
        ..runtime::Keep::default()
    };
    runtime::check_identity(repo).map_err(seam)?;
    runtime::exclude_run_directory(repo).map_err(seam)?;

    let runs = runs_dir(repo);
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
    // The pull request goes back to this branch (DESIGN §3 rule 11); a detached HEAD has none.
    let started_from = match s.again {
        Some(rerun) => rerun.run.started_from.clone(),
        None => match s.at {
            Some((_, branch)) => Some(branch.to_string()),
            None => started_from(repo),
        },
    };
    let mut number = 1;
    let id = loop {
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
            factory: s.factory,
            factory_ref: &s.factory_dir.to_string_lossy(),
            input: s.input,
            input_file: s.input_file,
            ticket: s.ticket,
            branch: &branch,
            started_from: started_from.as_deref(),
            keep: Some(&keep),
            entry: s.entry,
            isolation: Some(s.isolation),
        };
        let started = match s.again {
            Some(rerun) => {
                let prepare = |worktree: &Path| match synced {
                    true => Ok(claude_code::lay_over(repo, worktree)?),
                    false => Ok(()),
                };
                runtime::start_again(&runs, &new, repo, rerun, &prepare, &SystemClock)
            }
            None => runtime::start(&runs, &new, repo, &commit, &SystemClock),
        };
        match started {
            Ok(_) => break id,
            Err(Error::RunExists { .. }) => continue,
            Err(error) => return Err(start_failed(error)),
        }
    };
    Ok((id, synced))
}

/// A refused start is the person's to fix (1); a seam that failed is not (2).
fn start_failed(error: Error) -> Fail {
    match error {
        Error::Refused(message) => Fail(1, message),
        Error::Seam { source, .. } => Fail::usage(source.to_string()),
        other => other.into(),
    }
}

/// DESIGN §4: when the repository was synced, a run starts only from what `sync` wrote, for
/// this factory, and `committed`, since the run's worktree holds only what is committed. Whether
/// it was synced.
fn synced_for_start(
    repo: &Path,
    factory: &Factory,
    committed: bool,
    at: Option<(&str, &str)>,
) -> Result<bool, Fail> {
    let Some(lock) =
        claude_code::read_lock(repo).map_err(|e| Fail::usage(e.to_string().trim_end()))?
    else {
        return Ok(false);
    };
    claude_code::verify(repo, repo).map_err(|e| Fail::usage(e.to_string().trim_end()))?;
    if lock.factory != factory.name || lock.version != factory.version {
        return Err(Fail::usage(format!(
            "the repository was synced for {} {}, not {} {}; run `factory sync` and commit .claude/",
            lock.factory, lock.version, factory.name, factory.version
        )));
    }
    if !committed {
        return Ok(true);
    }
    if let Some((commit, branch)) = at {
        let same = runtime::same_as(repo, commit, &SYNCED_PATHS);
        return match same.map_err(|e| Fail::usage(e.to_string()))? {
            true => Ok(true),
            false => Err(Fail::usage(format!(
                "`.claude/` here is not that of the latest `{branch}`, where the run starts: get that branch here (`git pull`), or merge what `factory sync` wrote into it"
            ))),
        };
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
    Ok(true)
}

/// What `sync` writes in the product repository that the run's worktree must have.
const SYNCED_PATHS: [&str; 4] = [
    ".claude/skills",
    ".claude/commands",
    ".claude/settings.json",
    ".claude/factory.json",
];

/// A drive's launcher and the write rules its workers are checked against.
type Workers = (Box<dyn Launcher>, Box<dyn WriteRules>);

/// Which paths each worker of a run may change, as its drive has them: a given program may
/// change any.
pub(crate) fn write_rules(
    repo: &Path,
    args: &LaunchArgs,
    factory: &Factory,
    store: &Store,
    state: &runtime::RunState,
) -> Result<Box<dyn WriteRules>, Fail> {
    if args.launcher.is_some() {
        return Ok(Box::new(AnyPath));
    }
    let root = synced_root(repo, store, state);
    let workers = factory.workers.keys().map(String::as_str);
    let rules = claude_code::SyncedWriteRules::load(&root, workers);
    Ok(Box::new(
        rules.map_err(|e| Fail::usage(e.to_string().trim_end()))?,
    ))
}

/// The launcher and the write rules of a drive: a given program with no rules, or Claude Code
/// with the rules `sync` fixed.
fn workers(
    command: &str,
    args: &LaunchArgs,
    limits: &Limits,
    repo: &Path,
    factory: &Factory,
    store: &Store,
    state: &runtime::RunState,
) -> Result<Workers, Fail> {
    let confinement = &confinement(repo, store, state, factory)?;
    let worktree = store.worktree();
    let limit = Duration::from_secs_f64(limits.worker_timeout);
    if let Some(program) = &args.launcher {
        // Workers start in the worktree: a relative path must not be read from there.
        let program = if program.components().count() > 1 {
            fs::canonicalize(program)
                .map_err(|e| Fail::usage(format!("{}: {e}", program.display())))?
        } else {
            program.clone()
        };
        return Ok((
            Box::new(ProgramLauncher::new(program, limit).with_confinement(confinement.clone())),
            Box::new(AnyPath),
        ));
    }
    let root = synced_root(repo, store, state);
    let stale = |e: claude_code::Error| Fail::usage(e.to_string().trim_end());
    let lock = claude_code::read_lock(&root).map_err(stale)?;
    let Some(lock) = lock else {
        // Its worktree was cut before the synced files were committed, so it never has them.
        if state.factory.kept && claude_code::read_lock(repo).is_ok_and(|lock| lock.is_some()) {
            return Err(Fail::usage(format!(
                "run {} started before this repository was synced, so it has no synced worker files; run `factory sync <factory>`, commit `.claude/`, and start a new run; this run can only be driven with --launcher",
                state.id
            )));
        }
        return Err(Fail::usage(NEVER_SYNCED));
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
    claude_code::verify(&root, &worktree).map_err(stale)?;
    let rules =
        claude_code::SyncedWriteRules::load(&root, factory.workers.keys().map(String::as_str))
            .map_err(stale)?;
    let limits = claude_code::Limits {
        max_turns: limits.max_turns,
        max_budget_usd: limits.max_budget_usd,
        max_tokens: factory.limits.max_tokens,
    };
    let mut launcher =
        claude_code::ClaudeLauncher::new(CLAUDE, &root, limits, limit).with_installed(installed);
    if state.factory.kept {
        launcher = launcher.with_kept_copy();
    }
    let networks = worker_networks(factory);
    if state.isolation.kind != IsolationKind::None && !networks.is_empty() {
        reachable(std::env::var("ANTHROPIC_BASE_URL").ok().as_deref())?;
    }
    launcher = launcher
        .with_confinement(confinement.clone(), secrets(factory), networks)
        .with_sign_in(sign_in(state.isolation.kind)?);
    // `factory review append` in a worker must be this factory, also when it isn't installed.
    if let Some(dir) = runtime::this_program()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        launcher = launcher.with_tools_first(&dir);
    }
    Ok((Box::new(launcher), Box::new(rules)))
}

/// Where a person can keep a Claude token of the factory's own, used before this machine's login.
/// No confined process can read it.
const TOKEN_FILE: &str = ".config/factory/claude-token";

/// What workers sign in with when the environment has nothing: the token in that file, and on a Mac
/// else the login of this machine, which is in the Keychain and so out of a worker's reach. Read
/// once here, so that a login that is not there is said before anything starts.
pub(crate) fn sign_in(kind: IsolationKind) -> Result<Option<claude_code::SignIn>, Fail> {
    let set = |name: &&str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let names = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ];
    if names.iter().any(set) {
        return Ok(None);
    }
    let file = std::env::var_os("HOME").map(|home| Path::new(&home).join(TOKEN_FILE));
    let token = file.and_then(|file| fs::read_to_string(file).ok());
    let token = token.map(|token| token.trim().to_string());
    match token.filter(|token| !token.is_empty()) {
        Some(token) => Ok(Some(claude_code::SignIn::Token(token))),
        None if kind == IsolationKind::Seatbelt => {
            let keychain = claude_code::Keychain::new(CLAUDE);
            keychain
                .token()
                .map_err(|why| Fail::usage(format!("the agents have no Claude sign-in: {why}")))?;
            Ok(Some(claude_code::SignIn::Keychain(keychain)))
        }
        None => Ok(None),
    }
}

/// A model server a worker with a closed network could not reach: the way out is for https, and
/// `localhost` is the worker's own.
fn reachable(base_url: Option<&str>) -> Result<(), Fail> {
    let Some(url) = base_url.filter(|url| !url.is_empty()) else {
        return Ok(());
    };
    let host = &claude_code::provider_hosts(Some(url))[0];
    if url.starts_with("https://") && host != "localhost" && !host.starts_with("127.") {
        return Ok(());
    }
    Err(Fail::usage(format!(
        "ANTHROPIC_BASE_URL is {url}, and the factory has a `networkPolicy`: its workers reach the model over https only, and not on this machine's localhost; use an https address, or start the run with `--isolation none`"
    )))
}

const NEVER_SYNCED: &str =
    "this repository was never synced: run `factory sync <factory>` first, and commit .claude/";

/// Claude Code, as found on the `PATH`.
const CLAUDE: &str = "claude";

/// The secrets the factory names for each worker: its own and the factory's.
fn secrets(factory: &Factory) -> std::collections::BTreeMap<String, Vec<String>> {
    let names = |list: &Option<Value>| -> Vec<String> {
        list.iter()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    };
    let shared = names(&factory.secrets);
    factory
        .workers
        .iter()
        .map(|(name, worker)| {
            let mut all = shared.clone();
            all.extend(names(&worker.secrets));
            (name.clone(), all)
        })
        .collect()
}

/// The product's Claude Code settings file that turns Claude Code's own sandbox on, if any (DESIGN
/// §8). A file that is not JSON is not judged here.
fn claude_sandbox_on(repo: &Path) -> Option<PathBuf> {
    ["settings.json", "settings.local.json"]
        .iter()
        .map(|name| repo.join(".claude").join(name))
        .find(|file| {
            fs::read_to_string(file)
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .is_some_and(|settings| {
                    settings.pointer("/sandbox/enabled") == Some(&serde_json::Value::Bool(true))
                })
        })
}

/// The confinement of the run in `store`, refused when it needs a bubblewrap this machine
/// lacks.
fn confinement(
    repo: &Path,
    store: &Store,
    state: &runtime::RunState,
    factory: &Factory,
) -> Result<Confinement, Fail> {
    if !state.isolation.kind.available() {
        return Err(Fail::usage(format!(
            "run {} confines its workers and checks with {}, which this machine doesn't have{}",
            state.id,
            state.isolation.kind.word(),
            match state.isolation.kind {
                IsolationKind::Bwrap => ", or not any more: start a new run",
                _ => ": start a new run",
            }
        )));
    }
    Ok(Confinement {
        isolation: state.isolation.clone(),
        repo: Some(repo.to_path_buf()),
        run_dir: Some(store.dir().to_path_buf()),
        network: factory_network(factory),
    })
}

fn drive(args: DriveArgs, resume: bool) -> Result<u8, Fail> {
    let command = if resume { "resume" } else { "drive" };
    let repo = product()?;
    let store = resolve(&repo, args.run.clone())?;
    let state = store.state()?;
    if let Some(again) = &state.again {
        return Err(Fail::usage(again.not_continued(&state.id)));
    }
    args.how.checked_limits(state.options.as_ref())?;
    // Before the sync and the worktree are looked at: a done run's worktree is gone. A done
    // run whose driver died before it called the publisher still has that step to drive.
    match state.status {
        Status::Done if state.published => {
            eprintln!(
                "factory run {command}: run {} is already done; nothing to drive",
                state.id
            );
            say_unpublished(&state);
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
    let publisher = GitPublisher::new(&repo);
    let stop = on_ctrl_c()?;
    let result_file = store.dir().join("result.md");
    let run_dir = store.dir().to_path_buf();
    let no_wait = args.no_wait;
    let (progress, state) = drive_store(
        command,
        &args,
        &repo,
        store,
        &state,
        &Driving {
            publisher: &publisher,
            stop: &stop,
            resume,
            observe: |record| println!("{}", describe(record)),
        },
    )?;
    Ok(match progress {
        Progress::Done => {
            say_unpublished(&state);
            0
        }
        Progress::Failed => {
            eprintln!(
                "factory run: failed; the worktree stays, the result is in {}",
                result_file.display()
            );
            1
        }
        Progress::Interrupted => {
            let how = if stop.load(Ordering::SeqCst) {
                "stopped"
            } else {
                "interrupted"
            };
            eprintln!(
                "factory run: {how}{}; go on with `factory run resume {}`",
                unserved(&state),
                state.id
            );
            3
        }
        // The driver has returned, so no worker runs and the lock is released.
        Progress::Waiting if no_wait => {
            for item in runtime::questions(&Store::open(run_dir))? {
                print!("{}", show_item(&item));
            }
            eprintln!(
                "factory run: waiting for an answer; give it with `factory run answer <id> <answer>`, then go on with `factory run resume {}`",
                state.id
            );
            4
        }
        // `drive_while` waits for as long as it is asked to.
        Progress::Waiting => 2,
    })
}

/// Set once Ctrl-C was pressed.
pub(crate) fn on_ctrl_c() -> Result<Arc<AtomicBool>, Fail> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
        .map_err(|e| Fail::usage(format!("cannot handle Ctrl-C: {e}")))?;
    Ok(stop)
}

/// `run again`: a run of its own that does one start of `run` again and ends.
fn again(run: &str, stage: &str, round: Option<u64>, how: LaunchArgs) -> Result<u8, Fail> {
    let repo = product()?;
    let old = resolve(&repo, Some(run.to_string()))?;
    let before = old.state()?;
    how.checked_limits(before.options.as_ref())?;
    // The factory `run start` would take; a repository never synced has only the run's word.
    let factory_dir = claude_code::recorded_factory_path(&repo)
        .unwrap_or_else(|| PathBuf::from(&before.factory.reference));
    let factory = load(&factory_dir, 2)?;
    let factory_dir = fs::canonicalize(&factory_dir).map_err(|e| Fail::usage(e.to_string()))?;
    let rerun = runtime::rerun(&old, &repo, &factory, stage, round)?;
    // What `workers` would refuse once the run is made.
    if how.launcher.is_none() {
        let lock =
            claude_code::read_lock(&repo).map_err(|e| Fail::usage(e.to_string().trim_end()))?;
        if lock.is_none() {
            return Err(Fail::usage(NEVER_SYNCED));
        }
        claude_code::check_version(Path::new(CLAUDE)).map_err(Fail::usage)?;
    }
    let (id, _) = create_run(
        &repo,
        &Starting {
            factory_dir: &factory_dir,
            factory: &factory,
            input: &rerun.run.input,
            input_file: rerun.run.input_file.as_deref(),
            ticket: rerun.run.ticket.as_deref(),
            entry: rerun.run.entry.as_deref(),
            isolation: &rerun.run.isolation,
            again: Some(&rerun),
            at: None,
        },
    )
    // Here 1 says that the stage failed.
    .map_err(|Fail(_, message)| Fail::usage(message))?;
    println!("{id}");
    let store = Store::open(runs_dir(&repo).join(&id));
    let state = store.state()?;
    let stop = on_ctrl_c()?;
    let (progress, state) = drive_store(
        "again",
        &DriveArgs {
            run: None,
            how,
            no_wait: true,
        },
        &repo,
        store.clone(),
        &state,
        &Driving {
            publisher: &runtime::NoPublisher,
            stop: &stop,
            resume: false,
            observe: |record| println!("{}", describe(record)),
        },
    )?;
    if let Some(text) = runtime::comparison(&old, &store, &repo)? {
        runtime::write_comparison(&store, &text)?;
        println!("\n{text}");
    }
    eprintln!(
        "factory run again: the result is in {}",
        store.dir().join("result.md").display()
    );
    Ok(match progress {
        Progress::Done => 0,
        Progress::Failed if !state.interrupted() => 1,
        Progress::Failed | Progress::Interrupted => {
            eprintln!(
                "factory run again: interrupted{}; start it again with `{}`",
                unserved(&state),
                go_on(&state)
            );
            3
        }
        Progress::Waiting => 2,
    })
}

/// How a drive goes: what publishes a done run, what asks it to stop, whether it resumes, and
/// where each event is shown.
pub(crate) struct Driving<'a> {
    pub publisher: &'a dyn runtime::Publisher,
    pub stop: &'a AtomicBool,
    pub resume: bool,
    pub observe: fn(&Record),
}

/// Drives the run in `store` as `run drive` and `run resume` do; how it stands when the driver
/// returns. With `args.no_wait` it returns at the first wait for an answer.
pub(crate) fn drive_store(
    command: &str,
    args: &DriveArgs,
    repo: &Path,
    store: Store,
    state: &runtime::RunState,
    driving: &Driving<'_>,
) -> Result<(Progress, runtime::RunState), Fail> {
    let how = &args.how;
    let max_logs = max_logs()?;
    let factory = load(&store.factory_dir(state), 2)?;
    let limits = how.limits(state.options.as_ref(), factory.limits);
    let (launcher, write_rules) = workers(command, how, &limits, repo, &factory, &store, state)?;
    let commands = runtime::InTurn {
        commands: ConfinedCommands(confinement(repo, &store, state, &factory)?),
        dir: runtime::turns_dir().map_err(|e| Fail::usage(e.to_string()))?,
        places: how.checks.map_or_else(runtime::checks_at_once, usize::from),
        stop: driving.stop,
    };
    let layers = store.dir().join(runtime::LAYERS);
    let review = RefReview::new(repo, &state.id).map_err(|e| Fail::usage(e.to_string()))?;
    let workspace = GitWorkspace::open(store.worktree(), &state.branch);
    let seams = Seams {
        launcher: launcher.as_ref(),
        workspace: &workspace,
        review: &review,
        commands: &commands,
        publisher: driving.publisher,
        clock: &SystemClock,
        ids: &RandomIds,
        processes: &PsProcesses,
        write_rules: write_rules.as_ref(),
    };
    let mut driver = Driver::open(&factory, store, seams)?;
    // A driver that was killed left them; with the lock held nothing uses them.
    runtime::remove_layers(&layers);
    driver.record_options(DriveOptions {
        launcher: how
            .launcher
            .as_ref()
            .map(|program| program.to_string_lossy().into_owned()),
        worker_timeout: Some(limits.worker_timeout),
        max_turns: limits.max_turns,
        max_budget_usd: limits.max_budget_usd,
    });
    driver.observe(driving.observe);
    driver.stop_when(driving.stop);
    let no_wait = args.no_wait;
    let stop = driving.stop;
    let mut wait = |_: &runtime::RunState| {
        if no_wait {
            return false;
        }
        let since = Instant::now();
        while since.elapsed() < POLL && !stop.load(Ordering::SeqCst) {
            sleep(STOP_POLL);
        }
        true
    };
    let progress = if driving.resume {
        driver.resume_while(&mut wait)?
    } else {
        driver.drive_while(&mut wait)?
    };
    if let Err(error) = runtime::trim_logs(&runs_dir(repo), max_logs) {
        eprintln!("factory run {command}: can't remove old agent logs: {error}");
    }
    Ok((progress, driver.state().clone()))
}

/// What the agents' outputs of all runs of a project may take together, in bytes.
fn max_logs() -> Result<u64, Fail> {
    const NAME: &str = "FACTORY_LOGS_GB";
    let Some(given) = std::env::var_os(NAME) else {
        return Ok(2_000_000_000);
    };
    let gb = given.to_str().and_then(|text| text.parse::<f64>().ok());
    match gb.filter(|gb| gb.is_finite() && *gb >= 0.0) {
        Some(gb) => Ok((gb * 1e9) as u64),
        None => Err(Fail::usage(format!("{NAME} takes a number of gigabytes"))),
    }
}

/// DESIGN §3 rule 11: a done run whose branch, review or pull request is not on the remote
/// says so, and how to do that part again.
fn say_unpublished(state: &runtime::RunState) {
    if state.unpublished.is_empty() {
        return;
    }
    let missing: Vec<String> = state
        .unpublished
        .iter()
        .map(|missing| format!("{} ({})", missing.what, missing.why))
        .collect();
    eprintln!(
        "factory run: not published: {}; go on with `factory run publish {}`",
        missing.join(", "),
        state.id
    );
}

fn publish(run: Option<String>) -> Result<u8, Fail> {
    let repo = product()?;
    let store = resolve_or_last(&repo, run)?;
    let publisher = GitPublisher::new(&repo);
    let state = store.state()?;
    let review = RefReview::new(&repo, &state.id).map_err(|e| Fail::usage(e.to_string()))?;
    let before = store.events()?.len();
    let factory = run_factory(&store, &state);
    if let Err(why) = &factory {
        eprintln!("factory run: the findings are not counted: {why}");
    }
    let publication = runtime::publish(
        &store,
        factory.as_ref().ok(),
        &publisher,
        &review,
        &PsProcesses,
        &SystemClock,
    )
    .map_err(|error| match error {
        Error::Refused(message) => Fail(1, message),
        other => other.into(),
    })?;
    let events = store.events()?;
    match events.get(before..) {
        Some([record]) => println!("{}", describe(record)),
        _ => println!("nothing to do: {}", publication.note),
    }
    let state = store.state()?;
    say_unpublished(&state);
    Ok(if state.unpublished.is_empty() { 0 } else { 1 })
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
    let id = items::full_id(&repo, id).map_err(|e| Fail(1, e))?;
    items::answer(&repo, &id, answer, notes, &AnswerSource::Terminal).map_err(answer_refused)?;
    println!("{id}: {answer}");
    Ok(0)
}

fn answer_refused(error: Error) -> Fail {
    match error {
        Error::Refused(message) => Fail(1, message),
        other => other.into(),
    }
}

fn answer_suggested(run: Option<String>) -> Result<u8, Fail> {
    let repo = product()?;
    let store = resolve(&repo, run)?;
    let (suggested, rest) =
        items::answer_suggested(&store, &AnswerSource::Terminal).map_err(answer_refused)?;
    for item in &suggested {
        let answer = item.suggested.as_deref().unwrap_or_default();
        println!("{}: {answer} ({})", item.id, items::SUGGESTED);
    }
    if !rest.is_empty() {
        let ids: Vec<&str> = rest.iter().map(|item| item.id.as_str()).collect();
        eprintln!("factory run: still waiting for you: {}", ids.join(", "));
    }
    if suggested.is_empty() {
        return Err(Fail(1, "no open question carries a suggestion".into()));
    }
    Ok(0)
}

fn close_thread(
    run: Option<String>,
    thread: &str,
    closing: Closing,
    reason: &str,
) -> Result<u8, Fail> {
    let repo = product()?;
    let store = resolve(&repo, run)?;
    let state = store.state()?;
    if let Some(again) = &state.again {
        return Err(Fail::usage(again.not_continued(&state.id)));
    }
    if state.status.finished() {
        return Err(Fail::usage(format!(
            "run {} is over; its review was published as it was",
            state.id
        )));
    }
    if reason.trim().is_empty() {
        return Err(Fail::usage("give a reason: it goes into the review"));
    }
    let name = git_user(&repo)?;
    let handle = handle(&name);
    if handle.is_empty() {
        return Err(Fail::usage(format!(
            "git's user.name {name:?} gives no name for the review: ORF's actor name has no white \
             space and no `@`; set one with `git config user.name \"Your Name\"`"
        )));
    }
    let status = match closing {
        Closing::Resolved => "resolved",
        Closing::Wontfix => "wontfix",
    };
    let log = orf::RefLog::new(&repo, &format!("refs/orf/{}", state.id))
        .map_err(|e| Fail::usage(e.to_string()))?;
    let text = log
        .read()
        .map_err(|e| Fail::usage(e.to_string()))?
        .map(|snapshot| snapshot.text)
        .unwrap_or_default();
    let (events, _) = orf::parse_log(&text);
    let mut number = events.len() + 1;
    let eid = loop {
        let eid = format!("{}:close:{thread}:{number}", state.id);
        if !events.iter().any(|e| e["eid"] == eid.as_str()) {
            break eid;
        }
        number += 1;
    };
    let event = serde_json::json!({
        "eid": eid,
        "type": "status",
        "at": runtime::Clock::now(&SystemClock),
        "actor": { "name": handle, "type": "human", "x_display_name": name },
        "comment": thread,
        "status": status,
        "status_reason": reason,
    });
    match log.append(&event) {
        Ok(_) => {}
        Err(orf::AppendError::Refused(diagnostics)) => {
            let lines: Vec<String> = diagnostics.iter().map(ToString::to_string).collect();
            return Err(Fail(1, format!("ORF refused it:\n{}", lines.join("\n"))));
        }
        Err(error) => return Err(Fail::usage(error.to_string())),
    }
    runtime::close(&store, thread, status, reason, &AnswerSource::Terminal)?;
    println!("{thread}: {status}");
    Ok(0)
}

/// The person closing a thread, as git knows them in the product repository.
/// The branch `HEAD` points to in `repo`, or `None` when it is detached.
fn started_from(repo: &Path) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["symbolic-ref", "--quiet", "HEAD"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let branch = name.strip_prefix("refs/heads/")?;
    (output.status.success() && !branch.is_empty()).then(|| branch.to_string())
}

/// ORF's actor name for a person: their git name with each run of white space as one `-` and
/// every `@` dropped, as ORF's `name` has neither. ECMAScript's `\s`, which the schema uses,
/// also counts U+FEFF.
fn handle(name: &str) -> String {
    name.replace('@', "")
        .split(|c: char| c.is_whitespace() || c == '\u{feff}')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn git_user(repo: &Path) -> Result<String, Fail> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["config", "user.name"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Fail::usage(format!("cannot run git: {e}")))?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() || name.is_empty() {
        return Err(Fail::usage(
            "git has no user.name, which names you in the review; set it with `git config user.name \"Your Name\"`",
        ));
    }
    Ok(name)
}

/// How much of the history `run status` shows when no run is named.
const LAST_EVENTS: usize = 10;

/// The last finished runs that deliver something, the latest first, and where their time went.
fn times(last: usize) -> Result<u8, Fail> {
    let repo = product()?;
    let mut runs = Vec::new();
    if let Ok(entries) = fs::read_dir(runs_dir(&repo)) {
        for entry in entries.flatten() {
            let store = Store::open(entry.path());
            // One that can't be read is `run status`'s to report.
            if let Ok(state) = store.state()
                && state.again.is_none()
                && let Some(times) = Times::of(&store.events()?)
            {
                runs.push((state, times));
            }
        }
    }
    runs.sort_by(|a, b| b.0.id.cmp(&a.0.id));
    runs.truncate(last);
    if runs.is_empty() {
        return Err(Fail::usage("no run has finished here"));
    }
    let count = runs.len() as u64;
    let average =
        |of: fn(&Times) -> u64| took(runs.iter().map(|(_, t)| of(t)).sum::<u64>() / count);
    let mut out = format!(
        "{count} finished {}, on average {}, of which {} waiting for a person\n\n",
        if count == 1 { "run" } else { "runs" },
        average(|t| t.total),
        average(|t| t.waited)
    );

    let mut steps: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    let mut back: BTreeMap<&str, u64> = BTreeMap::new();
    for (_, times) in &runs {
        for (step, millis) in &times.steps {
            let sum = steps.entry(step).or_default();
            *sum = (sum.0 + 1, sum.1 + millis);
        }
        for why in &times.sent_back {
            *back.entry(why).or_default() += 1;
        }
    }
    // Under a second it holds nobody up.
    steps.retain(|_, (runs, sum)| *sum / *runs >= 1000);
    let mut steps: Vec<_> = steps.into_iter().collect();
    steps.sort_by_key(|(_, (_, sum))| Reverse(*sum));
    let _ = writeln!(
        out,
        "{:<32} {:>4} {:>12} {:>12}",
        "step", "runs", "average", "together"
    );
    for (step, (runs, sum)) in steps {
        let _ = writeln!(
            out,
            "{step:<32} {runs:>4} {:>12} {:>12}",
            took(sum / runs),
            took(sum)
        );
    }
    out.push_str("Steps can run beside each other, so they don't add up to a run.\n");

    if !back.is_empty() {
        out.push_str("\nsent work back:\n");
        let mut back: Vec<_> = back.into_iter().collect();
        back.sort_by_key(|(_, times)| Reverse(*times));
        for (why, times) in back {
            let _ = writeln!(out, "{times:>4} x {}", printable(why));
        }
    }

    out.push_str("\nruns:\n");
    for (state, times) in &runs {
        let _ = writeln!(
            out,
            "  {} {:<12} {:<6} {:>12}, waited {}, sent back {}",
            state.id,
            state.ticket.as_deref().unwrap_or("-"),
            if state.status == Status::Done {
                "done"
            } else {
                "failed"
            },
            took(times.total),
            took(times.waited),
            times.sent_back.len()
        );
    }
    print!("{out}");
    Ok(0)
}

/// A duration as a person compares it.
pub(crate) fn took(millis: u64) -> String {
    let seconds = millis / 1000;
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", (seconds + 30) / 60),
        _ => format!("{} h {:02} min", seconds / 3600, seconds % 3600 / 60),
    }
}

fn status(run: Option<String>) -> Result<u8, Fail> {
    let repo = product()?;
    // Without a run named it answers "where are we?", in a screen; a long run's whole record is
    // hundreds of lines.
    let whole = run.is_some();
    let store = resolve_or_last(&repo, run)?;
    let report = runtime::status(&store)?;
    let run = &report.run;
    let mut out = String::new();
    // DESIGN §3: a run nobody drives says so, and how to go on; a clean stop removes the lock,
    // so a missing lock counts as much as a stale one. The queue starts one when it has a place.
    let driver = if run.status.finished() || QueueFile::of(&repo).drives(&run.id) {
        None
    } else {
        Some(store.driver(&PsProcesses)?)
    };
    out.push_str(&headline(run, driver));
    if let Some(again) = &run.again {
        let _ = writeln!(
            out,
            "  rerun of {}: {}, round {}",
            again.run, again.stage, again.round
        );
    }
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
    let so_far = if run.status.finished() { "" } else { " so far" };
    let _ = writeln!(
        out,
        "  cost{so_far}: {}",
        runtime::Spent::of(&report.history)
    );
    let events = report.history.len();
    let from = if whole {
        0
    } else {
        events.saturating_sub(LAST_EVENTS)
    };
    let _ = match from {
        0 => writeln!(out, "history:"),
        _ => writeln!(out, "history, the last {LAST_EVENTS} of {events} events:"),
    };
    for at in from..events {
        let _ = writeln!(out, "  {}", describe_in(&report.history, at));
    }
    for closed in runtime::pending_closes(&store)? {
        let _ = writeln!(
            out,
            "  not yet seen by a driver: thread-closed {}: {} by a person ({}): {}",
            closed.thread,
            closed.status,
            source_text(&Some(closed.source.clone())),
            closed.reason.replace('\n', " / ")
        );
    }
    if !whole {
        waiting(&mut out, &report.open);
        let _ = writeln!(
            out,
            "summaries, checks, grades and threads: `factory run status {}`",
            run.id
        );
        print!("{out}");
        return Ok(0);
    }
    let _ = writeln!(out, "summaries:");
    // A rerun begins with the other run's.
    let mut summaries = run.summaries.clone();
    if let Some(again) = &run.again {
        summaries.retain(|s| s.stage == again.stage && s.round == again.round);
    }
    if summaries.is_empty() {
        let _ = writeln!(out, "  none");
    }
    // Whole: a define run's tickets exist nowhere else.
    for summary in &summaries {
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
    let review = RefReview::new(&repo, &run.id).map_err(|e| Fail::usage(e.to_string()))?;
    let text = runtime::Review::read(&review).map_err(|e| Fail::usage(e.to_string()))?;
    let roots = if text.is_empty() {
        Ok(Default::default())
    } else {
        runtime::current_annotations(&review)
            .and_then(|annotations| Ok((annotations, runtime::open_threads(&review)?)))
    };
    // What an empty list says: that there are none, or why nothing could be listed.
    // A grade on every hunk is not a thread someone has to answer, so the two are listed apart.
    let (((grades, annotations), threads), empty): ((_, Vec<Value>), _) = match roots {
        Ok(_) if text.is_empty() => (
            Default::default(),
            "none: the review starts with the first drive".to_string(),
        ),
        Ok(roots) => (roots, "none".to_string()),
        Err(error) => (
            Default::default(),
            format!("the review can't be read: {error}"),
        ),
    };
    let tags = |out: &mut String, thread: &Value| {
        for tag in thread["tags"].as_array().into_iter().flatten() {
            let _ = writeln!(out, "    tag {}", runtime::tag_text(tag));
        }
    };
    let _ = writeln!(out, "grades:");
    if grades.is_empty() {
        let _ = writeln!(out, "  {empty}");
    }
    let annotation = |out: &mut String, annotation: &Value| {
        let id = annotation["id"].as_str().unwrap_or_default();
        let _ = match (annotation["path"].as_str(), annotation["line"].as_u64()) {
            (Some(path), Some(line)) => writeln!(out, "  {id} at {path}:{line}"),
            (Some(path), None) => writeln!(out, "  {id} at {path}"),
            _ => writeln!(out, "  {id}"),
        };
        tags(out, annotation);
    };
    for grade in &grades {
        annotation(&mut out, grade);
    }
    // Only when there are any: most runs have grades and threads alone.
    if !annotations.is_empty() {
        let _ = writeln!(out, "other annotations:");
        for other in &annotations {
            annotation(&mut out, other);
        }
    }
    let _ = writeln!(out, "open review threads:");
    if threads.is_empty() {
        let _ = writeln!(out, "  {empty}");
    }
    for thread in &threads {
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
        tags(&mut out, thread);
    }
    waiting(&mut out, &report.open);
    print!("{out}");
    Ok(0)
}

fn waiting(out: &mut String, open: &[Item]) {
    let _ = writeln!(out, "waiting for you:");
    if open.is_empty() {
        let _ = writeln!(out, "  nothing");
    }
    for item in open {
        for line in show_item(item).lines() {
            let _ = writeln!(out, "  {line}");
        }
    }
}

/// Why the model's provider ended an interrupted run's workers, when it did.
pub(crate) fn unserved(run: &runtime::RunState) -> String {
    run.unserved
        .as_ref()
        .map_or_else(String::new, |reason| format!(" ({reason})"))
}

/// Where a run is and who drives it, with how to go on when nobody does. `driver` is `None` when
/// it doesn't matter or isn't known.
pub(crate) fn headline(run: &runtime::RunState, driver: Option<DriverLock>) -> String {
    let mut out = String::new();
    let status = json_word(&run.status);
    let next = format!("`{}`", go_on(run));
    match driver {
        // The recorded status stays `running` through an interrupt; what the person needs is
        // that nothing runs and how to go on.
        Some(DriverLock::Stale(_) | DriverLock::Absent) if run.interrupted() => {
            let _ = writeln!(
                out,
                "run {}: interrupted{}: go on with {next}",
                run.id,
                unserved(run)
            );
        }
        Some(DriverLock::Stale(pid)) => {
            let _ = writeln!(
                out,
                "run {}: {status}, but its driver (process {pid}) is gone: go on with {next}",
                run.id
            );
        }
        Some(DriverLock::Absent) => {
            let _ = writeln!(
                out,
                "run {}: {status}, no driver is running: go on with {next}",
                run.id
            );
        }
        None if !run.unpublished.is_empty() => {
            let missing: Vec<&str> = run.unpublished.iter().map(|m| m.what.as_str()).collect();
            let _ = writeln!(
                out,
                "run {0}: {status}, but not published ({1}): go on with `factory run publish {0}`",
                run.id,
                missing.join(", ")
            );
            for missing in &run.unpublished {
                let _ = writeln!(out, "  not published: {}: {}", missing.what, missing.why);
            }
        }
        Some(DriverLock::Held(_)) | None => {
            let _ = writeln!(out, "run {}: {status}", run.id);
        }
    }
    out
}

/// The command that drives a run nobody drives.
pub(crate) fn go_on(run: &runtime::RunState) -> String {
    if let Some(again) = &run.again {
        return again.command();
    }
    let command = match run.status {
        Status::Created => "drive",
        _ => "resume",
    };
    format!("factory run {command} {}", run.id)
}

/// How much evidence is shown to a person who follows along; what decides comes first in it.
const EVIDENCE_CHARS: usize = 1_000;

/// [`show_item`] for a person who follows along: long evidence cut, with where the rest is.
pub(crate) fn show_item_short(item: &Item) -> String {
    let Some((end, _)) = item.evidence.char_indices().nth(EVIDENCE_CHARS) else {
        return show_item(item);
    };
    let cut = &item.evidence[..end];
    let cut = cut.rfind(char::is_whitespace).map_or(cut, |at| &cut[..at]);
    let run = crate::items::run_of(&item.id);
    show_item(&Item {
        evidence: format!(
            "{}…\n\n(all of it: `factory run questions {run}`)",
            cut.trim_end()
        ),
        ..item.clone()
    })
}

pub(crate) fn show_item(item: &Item) -> String {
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
    if let Some(suggested) = &item.suggested {
        let _ = writeln!(out, "  suggested: {}", suggested.replace('\n', "\n    "));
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

/// A run's status in the word `run.json` has for it.
pub(crate) fn status_word(run: &runtime::RunState) -> String {
    json_word(&run.status)
}

fn node(stage: &Option<String>) -> &str {
    stage.as_deref().unwrap_or("start")
}

/// One event as one line.
pub(crate) fn describe(record: &Record) -> String {
    describe_with(record, None)
}

/// One event of `records` as one line; an edge condition also says where the run went, when a
/// later event of `records` tells.
pub(crate) fn describe_in(records: &[Record], at: usize) -> String {
    describe_with(&records[at], went(records, at))
}

/// Where the run went from the stage whose edge conditions `records[at]` holds: the targets of
/// the `edges-followed` that follows for that stage, or its escalation.
fn went(records: &[Record], at: usize) -> Option<String> {
    let Event::ChecksEvaluated {
        stage,
        purpose: CheckPurpose::Edges,
        ..
    } = &records[at].event
    else {
        return None;
    };
    for record in &records[at + 1..] {
        match &record.event {
            Event::EdgesFollowed {
                stage: from, to, ..
            } if from == stage => {
                return Some(to.join(", "));
            }
            Event::ItemOpened(item)
                if item.kind == ItemKind::Escalation && item.stage == *stage =>
            {
                return Some("the escalation gate".to_string());
            }
            Event::ChecksEvaluated {
                stage: from,
                purpose: CheckPurpose::Edges,
                ..
            } if from == stage => return None,
            _ => {}
        }
    }
    None
}

fn describe_with(record: &Record, went: Option<String>) -> String {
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
            let hosts = denials.iter().filter(|d| d.tool == NETWORK).count();
            let mut denied = match denials.len() - hosts {
                0 => String::new(),
                n => format!(", {n} tool calls denied"),
            };
            if hosts > 0 {
                denied.push_str(&format!(", {hosts} hosts refused"));
            }
            format!(
                "worker-exited {stage} round {round}: {outcome} (exit {exit_code}{limit}{denied})"
            )
        }
        Event::Interrupted {
            stages,
            requested,
            reason,
        } => {
            let how = match reason {
                Some(reason) => format!(": {reason}"),
                None if *requested => " (stop requested)".to_string(),
                None => String::new(),
            };
            format!("interrupted {}{how}", stages.join(", "))
        }
        Event::WorkRejected {
            stages,
            moved,
            paths,
            addons,
        } => {
            let why = match moved {
                Some(found) => format!("the head moved to {}", short(found)),
                None if addons.is_empty() => {
                    format!("not theirs to write: {}", paths.join(", "))
                }
                None if paths.is_empty() => format!("add-on rules: {}", addons.join("; ")),
                None => format!(
                    "not theirs to write: {}; add-on rules: {}",
                    paths.join(", "),
                    addons.join("; ")
                ),
            };
            format!("work-rejected {}: {why}", stages.join(", "))
        }
        Event::Resumed { stages, waiting } => resumed(stages, waiting),
        Event::DriveStarted { resume, options } => {
            let how = if *resume { "resume" } else { "drive" };
            let mut limits = Vec::new();
            if let Some(program) = &options.launcher {
                limits.push(format!("launcher {program}"));
            }
            if let Some(seconds) = options.worker_timeout {
                limits.push(format!("worker timeout {seconds} s"));
            }
            if options.launcher.is_none() {
                if let Some(turns) = options.max_turns {
                    limits.push(format!("max {turns} turns"));
                }
                if let Some(usd) = options.max_budget_usd {
                    limits.push(format!("max {usd} USD"));
                }
            }
            format!("drive-started ({how}): {}", limits.join(", "))
        }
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
            purpose: CheckPurpose::Checks,
            results,
        } => {
            let results: Vec<String> = results
                .iter()
                .map(|r| format!("{} {}", r.check, if r.passed { "passed" } else { "failed" }))
                .collect();
            format!(
                "checks-evaluated {} round {round} checks: {}",
                node(stage),
                results.join("; ")
            )
        }
        Event::FindingsCounted {
            stage,
            round,
            head,
            fixed,
        } => format!(
            "findings-counted {stage} round {round} at {}: {fixed} fixed to classify",
            short(head)
        ),
        Event::StageSkipped { stage, round } => format!(
            "stage-skipped {stage} round {round}: no finding was fixed, so there is nothing to \
             classify"
        ),
        Event::AnalysersRan {
            stage,
            round,
            head,
            analysers,
        } => {
            let analysers: Vec<String> = analysers
                .iter()
                .map(|ran| {
                    let how = match (ran.passed, ran.already) {
                        (_, true) => "wrote its result before".to_string(),
                        (true, false) => format!("tagged {} hunks", ran.hunks),
                        (false, false) => "failed".to_string(),
                    };
                    format!("{} {how}", ran.analyser)
                })
                .collect();
            format!(
                "analysers-ran {stage} round {round} at {}: {}",
                short(head),
                analysers.join("; ")
            )
        }
        Event::ChecksEvaluated {
            stage,
            round,
            purpose: CheckPurpose::Require,
            results,
        } => {
            let results: Vec<String> = results
                .iter()
                .map(|r| format!("{} {}", r.check, if r.passed { "passed" } else { "failed" }))
                .collect();
            format!(
                "require-evaluated {} round {round}: {}",
                node(stage),
                results.join("; ")
            )
        }
        // DESIGN §3 rule 11: an edge condition only chose a route, so it is told in the
        // words of a worker's input, never as a check that failed.
        Event::ChecksEvaluated {
            stage,
            round,
            purpose: CheckPurpose::Edges,
            results,
        } => {
            let results: Vec<String> = results
                .iter()
                .map(|r| {
                    let held = if r.passed { "held" } else { "did not hold" };
                    format!("{} {held}", r.check)
                })
                .collect();
            let went = went.map(|went| format!(" → {went}")).unwrap_or_default();
            format!(
                "edge-conditions {} round {round}: {}{went}",
                node(stage),
                results.join("; ")
            )
        }
        Event::ChecksHeld {
            stage,
            round,
            reason,
        } => format!("checks-held {stage} round {round}: {reason}"),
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
            id,
            answer,
            notes,
            source,
        } => {
            let from = source_text(source);
            match notes.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                Some(notes) => format!(
                    "item-answered {id}: {answer} ({from}), notes: {}",
                    cut(notes, NOTES_CHARS)
                ),
                None => format!("item-answered {id}: {answer} ({from})"),
            }
        }
        Event::ThreadClosed(closed) => format!(
            "thread-closed {}: {} by a person ({}): {}",
            closed.thread,
            closed.status,
            source_text(&Some(closed.source.clone())),
            closed.reason
        ),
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
        Event::RunFailed { reason, .. } => format!("run-failed: {reason}"),
        Event::Conflicted(conflict) => format!(
            "conflicted with {} at {} in {}; back to {}",
            conflict.branch,
            short(&conflict.commit),
            conflict.paths.join(", "),
            conflict.stage
        ),
        Event::Again(again) => format!(
            "again {} round {} of run {}, at {}",
            again.stage,
            again.round,
            again.run,
            short(&again.head)
        ),
    };
    // One line per event, whatever a reason or summary holds.
    format!("{} {}", record.at, detail.replace('\n', " / "))
}

/// What a resume starts again; one that starts nothing says what the run waits at instead.
fn resumed(stages: &[String], waiting: &[WaitingAt]) -> String {
    if !stages.is_empty() {
        return format!("resumed {}", stages.join(", "));
    }
    if waiting.is_empty() {
        return "resumed: nothing was running".to_string();
    }
    let at: Vec<String> = waiting
        .iter()
        .map(|w| {
            let stage = node(&w.stage);
            let what = match (w.kind, &w.gate) {
                (ItemKind::Gate, Some(gate)) => format!("gate {gate} of {stage}"),
                (ItemKind::Question, _) => format!("a question of {stage}"),
                _ => format!("the escalation of {stage}"),
            };
            format!("{} ({what})", w.item)
        })
        .collect();
    format!("resumed: nothing to start: waiting at {}", at.join(", "))
}

/// Characters of an answer's notes on its `item-answered` line; the events keep them whole.
const NOTES_CHARS: usize = 200;

pub(crate) fn cut(text: &str, chars: usize) -> String {
    if text.chars().count() > chars {
        text.chars().take(chars - 1).collect::<String>() + "…"
    } else {
        text.to_string()
    }
}

fn source_text(source: &Option<AnswerSource>) -> String {
    match source {
        Some(AnswerSource::ControlRoom { session }) => format!(
            "from control-room session {}",
            session.chars().take(8).collect::<String>()
        ),
        Some(source) => source.to_string(),
        None => "source not recorded".to_string(),
    }
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_handle_has_no_white_space_and_no_at() {
        assert_eq!(super::handle("Product Owner"), "Product-Owner");
        assert_eq!(
            super::handle("  Ann \t van\u{a0}Dam @home "),
            "Ann-van-Dam-home"
        );
        assert_eq!(super::handle("a@b"), "ab");
        assert_eq!(super::handle(" @ \u{feff}"), "");
    }
}
