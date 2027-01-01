//! `factory doctor` and `factory init` (DESIGN §5): what a product repository needs before its
//! first run. Nothing here knows a language or a build tool by name beyond the generic lists of
//! manifests: what to look for comes from the factory.

mod clean;
mod gate;
mod github;
mod gitleaks;
mod init;
mod locks;
mod rules;

use std::fmt;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use profile::{Check, Edges, Factory, Given};
use runtime::egress::{factory_network, worker_networks};
use runtime::{CommandRequest, Commands, ConfinedCommands, Confinement, Isolation, IsolationKind};
use serde_json::Value;

use clean::Clean;

pub use claude_code::protected_paths;
pub use github::{Meets, gaps, repository};
pub use init::{Written, init, templates};
pub use profile::owns;
pub use rules::write_paths;

/// How many lines of a failed command's output an item shows.
const OUTPUT_LINES: usize = 20;

/// The files every product repository has; `init` writes them.
const DOCS: [&str; 4] = [
    "docs/adr/",
    "GLOSSARY.md",
    "docs/product-brief.md",
    "AGENTS.md",
];

/// What to leave out.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Skip what needs the network: branch protection.
    pub offline: bool,
    /// Check that each `run` check's program exists, but don't run it.
    pub no_run: bool,
    /// The confinement a run started with the same options would get: each `run` check runs
    /// in it, so a build that cannot run confined is found here and not in a run.
    pub isolation: Isolation,
    /// What the agents of a run here would sign in with, or why there is nothing; asked for only
    /// where their own way is closed, on a Mac.
    pub sign_in: Option<Result<Option<claude_code::SignIn>, String>>,
}

/// One line of the doctor's report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// What was checked.
    pub name: String,
    /// How it went.
    pub outcome: Outcome,
}

/// How one item went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It holds; a note when there is something worth saying.
    Ok(Option<String>),
    /// It doesn't: what is wrong, what to do, and the tail of a command's output.
    Fail {
        problem: String,
        fix: String,
        output: Vec<String>,
    },
    /// Left out, and why.
    Skip(String),
}

impl Item {
    fn ok(name: impl Into<String>) -> Item {
        Item {
            name: name.into(),
            outcome: Outcome::Ok(None),
        }
    }

    fn note(name: impl Into<String>, note: impl Into<String>) -> Item {
        Item {
            name: name.into(),
            outcome: Outcome::Ok(Some(note.into())),
        }
    }

    fn fail(name: impl Into<String>, problem: impl Into<String>, fix: impl Into<String>) -> Item {
        Item {
            name: name.into(),
            outcome: Outcome::Fail {
                problem: problem.into(),
                fix: fix.into(),
                output: Vec::new(),
            },
        }
    }

    fn skip(name: impl Into<String>, why: impl Into<String>) -> Item {
        Item {
            name: name.into(),
            outcome: Outcome::Skip(why.into()),
        }
    }

    fn with_output(mut self, text: &str) -> Item {
        if let Outcome::Fail { output, .. } = &mut self.outcome {
            let lines: Vec<&str> = text.lines().collect();
            let from = lines.len().saturating_sub(OUTPUT_LINES);
            output.extend(lines[from..].iter().map(|l| l.to_string()));
        }
        self
    }

    fn with_lines(mut self, lines: Vec<String>) -> Item {
        if let Outcome::Fail { output, .. } = &mut self.outcome {
            output.extend(lines);
        }
        self
    }

    /// Whether it failed.
    pub fn failed(&self) -> bool {
        matches!(self.outcome, Outcome::Fail { .. })
    }
}

impl fmt::Display for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.outcome {
            Outcome::Ok(None) => write!(f, "ok   {}", self.name),
            Outcome::Ok(Some(note)) => write!(f, "ok   {}: {note}", self.name),
            Outcome::Skip(why) => write!(f, "skip {} ({why})", self.name),
            Outcome::Fail {
                problem,
                fix,
                output,
            } => {
                write!(f, "FAIL {}: {problem}\n     fix: {fix}", self.name)?;
                for line in output {
                    write!(f, "\n     | {line}")?;
                }
                Ok(())
            }
        }
    }
}

/// Runs every item of DESIGN §5 in order against `repo` (the main checkout), handing each to
/// `report` as soon as it is known. Never stops at a failure. Returns whether none failed.
pub fn doctor(
    factory: &Factory,
    repo: &Path,
    options: &Options,
    report: &mut dyn FnMut(&Item),
) -> bool {
    let mut all_ok = true;
    let mut emit = |item: Item| {
        all_ok &= !item.failed();
        report(&item);
    };
    emit(synced(factory, repo));
    emit(claude_code_version());
    if let Some(sign_in) = &options.sign_in {
        emit(if options.offline || options.no_run {
            let option = if options.offline {
                "--offline"
            } else {
                "--no-run"
            };
            Item::skip(SIGNS_IN, option)
        } else {
            signs_in(factory, sign_in, &options.isolation)
        });
    }
    emit(factory_on_path());
    emit(secrets_set(factory, |name| {
        std::env::var_os(name).is_some_and(|v| !v.is_empty())
    }));
    let mut clean = Clean::new(repo);
    let checks = run_checks(factory);
    if checks.is_empty() {
        emit(Item::note("run checks", "the factory has none"));
    }
    for (command, timeout) in checks {
        let (program, passes) = run_check(factory, repo, &mut clean, &command, timeout, options);
        emit(program);
        emit(passes);
    }
    // Only that they can start: what one says depends on a run's diff and its build.
    let mut seen = Vec::new();
    for analyser in &factory.analysers {
        if !seen.contains(&&analyser.run) {
            seen.push(&analyser.run);
            emit(program_item(repo, "analyser", &analyser.run));
        }
    }
    gate::gate(factory, repo, &mut clean, options, &mut emit);
    drop(clean);
    emit(write_folders(factory, repo));
    emit(addons(factory, repo));
    if !factory.documents.is_empty() {
        emit(documents(factory, repo));
    }
    let protected = protected_paths(factory);
    emit(denied(factory, repo, &protected));
    emit(owned(repo, &protected));
    emit(if options.offline {
        Item::skip(BRANCH_PROTECTION, "--offline")
    } else {
        branch_protection(repo)
    });
    emit(docs(repo));
    emit(lock_files(repo));
    emit(secrets(repo));
    emit(isolation(factory, &options.isolation));
    all_ok
}

/// DESIGN §8: what keeps a worker from the rest of the machine, as `run start` here would
/// choose it. Informational: `run start` itself refuses what can't be had.
fn isolation(factory: &Factory, isolation: &Isolation) -> Item {
    const NAME: &str = "isolation";
    match isolation.kind {
        IsolationKind::Bwrap | IsolationKind::Seatbelt => {
            let mut writes = "the worktree".to_string();
            for folder in &isolation.writable {
                writes.push_str(&format!(", {}", folder.display()));
            }
            if !isolation.caches.is_empty() {
                let folders: Vec<String> = isolation
                    .caches
                    .iter()
                    .map(|folder| folder.display().to_string())
                    .collect();
                writes.push_str(&format!(
                    ", change only a copy of their own of {}",
                    folders.join(", ")
                ));
            }
            if !isolation.private.is_empty() {
                let folders: Vec<String> = isolation
                    .private
                    .iter()
                    .map(|folder| folder.display().to_string())
                    .collect();
                writes.push_str(&format!(
                    ", each has an empty folder of its own at {}",
                    folders.join(", ")
                ));
            }
            let mut env = "a listed environment".to_string();
            if !isolation.env.is_empty() {
                env.push_str(&format!(" with {}", isolation.env.join(", ")));
            }
            Item::note(
                NAME,
                format!(
                    "a run started here gets {}: workers and checks see the machine read-only, write {writes}, and get {env}; {}; the run checks above ran in it; no container or virtual machine",
                    isolation.kind.word(),
                    network(factory)
                ),
            )
        }
        IsolationKind::None if IsolationKind::here().is_none() => Item::note(
            NAME,
            "a run started here gets none: bubblewrap is not installed, so `run start` refuses without `--isolation none`, and workers then run as this user on this machine",
        ),
        IsolationKind::None => Item::note(
            NAME,
            format!(
                "a run started here with `--isolation none` gets none: workers and checks run as this user, with this user's environment and home, as the run checks above did{}",
                if worker_networks(factory).is_empty() {
                    ""
                } else {
                    "; the factory's networkPolicy closes nothing then"
                }
            ),
        ),
    }
}

/// What the factory lets its workers and checks reach.
fn network(factory: &Factory) -> String {
    let list = |hosts: &[String]| match hosts {
        [] => "nothing".to_string(),
        hosts => hosts.join(", "),
    };
    let networks = worker_networks(factory);
    let open: Vec<&str> = factory
        .workers
        .keys()
        .map(String::as_str)
        .filter(|name| !networks.contains_key(*name))
        .collect();
    let shared = factory_network(factory);
    let mut text = match &shared {
        Some(hosts) => format!("their network reaches {}", list(hosts)),
        None => "checks have this machine's network".to_string(),
    };
    for (name, hosts) in &networks {
        if Some(hosts) != shared.as_ref() {
            text.push_str(&format!(", {name}'s {}", list(hosts)));
        }
    }
    if open.is_empty() {
        text.push_str(", and a worker's the model");
    } else if shared.is_none() {
        text.push_str(&format!(", and so have {}", open.join(", ")));
    }
    text
}

/// The names in the factory's `secrets` and in the effective `secrets` of each worker a run
/// starts, sorted. A worker only an automation names is never started by these tools.
fn secret_names(factory: &Factory) -> Vec<String> {
    let mut names = std::collections::BTreeSet::new();
    let blueprint = &factory.blueprint;
    let started = std::iter::once(&blueprint.worker)
        .chain(blueprint.stages.iter().map(|stage| &stage.worker))
        .filter_map(|name| factory.workers.get(name));
    let lists = std::iter::once(&factory.secrets).chain(started.map(|w| &w.secrets));
    for list in lists.flatten() {
        names.extend(
            list.as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string),
        );
    }
    names.into_iter().collect()
}

/// Nothing injects a secret: a worker gets each one it is named from the driver's environment,
/// so every name must be set there. Only names are printed, never a value.
fn secrets_set(factory: &Factory, is_set: impl Fn(&str) -> bool) -> Item {
    const NAME: &str = "secrets";
    let names = secret_names(factory);
    if names.is_empty() {
        return Item::note(NAME, "the factory names none");
    }
    let missing: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|n| !is_set(n))
        .collect();
    if missing.is_empty() {
        Item::note(NAME, format!("{} set: {}", names.len(), names.join(", ")))
    } else {
        Item::fail(
            NAME,
            format!("not set here: {}", missing.join(", ")),
            "set each in the environment where `factory run drive` runs; a worker gets the secrets the factory names for it from there, and the tools inject nothing",
        )
    }
}

/// The factory `repo` was synced with on this machine: the path `.factory/sync.lock` records,
/// if any, also in a lock `synced` refuses, so doctor can say why.
pub fn synced_factory(repo: &Path) -> Option<PathBuf> {
    claude_code::recorded_factory_path(repo)
}

const RECORDS: &str = ".claude/factory.json and .factory/sync.lock";

fn sync_fix(factory: &Factory) -> String {
    format!(
        "run `factory sync {}` in the repository, then `git add .claude && git commit`",
        factory.root.display()
    )
}

fn synced(factory: &Factory, repo: &Path) -> Item {
    const NAME: &str = "synced";
    let lock = match claude_code::read_lock(repo) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            return Item::fail(
                NAME,
                "never synced: no .claude/factory.json",
                sync_fix(factory),
            );
        }
        Err(error) => return Item::fail(NAME, one_line(&error.to_string()), sync_fix(factory)),
    };
    if lock.factory != factory.name || lock.version != factory.version {
        return Item::fail(
            NAME,
            format!(
                "synced with {} {}, the factory is {} {}",
                lock.factory, lock.version, factory.name, factory.version
            ),
            sync_fix(factory),
        );
    }
    if let Err(error) = claude_code::verify(repo, repo) {
        let problem = match error {
            claude_code::Error::Stale(differences) => format!(
                "the synced files don't match {RECORDS}: {}",
                differences.join(", ")
            ),
            other => one_line(&other.to_string()),
        };
        return Item::fail(NAME, problem, sync_fix(factory));
    }
    match uncommitted(repo) {
        Ok(paths) if paths.is_empty() => {
            Item::note(NAME, format!("{} {}", factory.name, factory.version))
        }
        Ok(paths) => Item::fail(
            NAME,
            format!("not committed: {}", paths.join(", ")),
            "`git add .claude && git commit`: a run's worktree has only what is committed",
        ),
        Err(error) => Item::fail(
            NAME,
            error,
            "check that `git status` works in the repository",
        ),
    }
}

/// The files the records list outside `.factory/`, `.claude/factory.json` among them, that git
/// doesn't have as they are now.
fn uncommitted(repo: &Path) -> Result<Vec<String>, String> {
    let locked: Vec<String> = claude_code::locked_files(repo)
        .map_err(|e| one_line(&e.to_string()))?
        .into_iter()
        .filter(|path| !path.starts_with(".factory/"))
        .collect();
    let status = git(
        repo,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored",
            "--",
            ".claude",
        ],
    )?;
    let mut paths: Vec<String> = status
        .split('\0')
        .filter_map(|record| record.get(3..))
        .filter(|path| locked.iter().any(|l| l == path))
        .map(str::to_string)
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

fn claude_code_version() -> Item {
    const NAME: &str = "claude code";
    match claude_code::check_version(Path::new("claude")) {
        Ok(installed) => match installed.warning() {
            Some(warning) => Item::note(NAME, format!("{}; {warning}", installed.version)),
            None => Item::note(NAME, installed.version),
        },
        Err(problem) => Item::fail(
            NAME,
            problem,
            format!(
                "install Claude Code {} or a newer patch of it and put `claude` on the PATH",
                claude_code::CLAUDE_CODE_VERSION
            ),
        ),
    }
}

const SIGNS_IN: &str = "agents sign in";

/// One small question to Claude Code, confined and signed in as a worker is. That it runs for the
/// person says nothing: their login is in the Keychain, which is closed to a worker.
fn signs_in(
    factory: &Factory,
    sign_in: &Result<Option<claude_code::SignIn>, String>,
    isolation: &Isolation,
) -> Item {
    const FIX: &str = "run `claude` in a terminal and sign in with `/login`, or give the agents a token of their own: `claude setup-token`, into `~/.config/factory/claude-token`";
    let mut env: Vec<(String, std::ffi::OsString)> = claude_code::SIGN_IN
        .iter()
        .filter_map(|name| Some((name.to_string(), std::env::var_os(name)?)))
        .collect();
    match sign_in
        .clone()
        .and_then(|from| from.map(|from| from.token()).transpose())
    {
        Ok(Some(token)) => env.push(("CLAUDE_CODE_OAUTH_TOKEN".into(), token.into())),
        Ok(None) => {}
        Err(why) => return Item::fail(SIGNS_IN, why, FIX),
    }
    let dir = std::env::temp_dir().join(format!("factory-sign-in-{}", std::process::id()));
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return Item::fail(
            SIGNS_IN,
            format!("cannot make {}: {error}", dir.display()),
            FIX,
        );
    }
    let commands = ConfinedCommands(Confinement {
        isolation: isolation.clone(),
        // A closed network has Claude's own hosts besides, as for a worker.
        network: factory_network(factory).map(|mut hosts| {
            hosts.extend(claude_code::provider_hosts(
                std::env::var("ANTHROPIC_BASE_URL").ok().as_deref(),
            ));
            hosts
        }),
        ..Confinement::default()
    });
    let asked = commands.run(&CommandRequest {
        command: "claude -p 'Answer with the word ready only.' --model haiku --tools '' --setting-sources project --strict-mcp-config --no-session-persistence".into(),
        timeout: Some(120),
        worktree: dir.clone(),
        env,
        ..CommandRequest::default()
    });
    let _ = std::fs::remove_dir_all(&dir);
    match asked {
        Ok(result) if result.passed => Item::ok(SIGNS_IN),
        Ok(result) => Item::fail(SIGNS_IN, "Claude Code did not answer a confined agent", FIX)
            .with_output(&result.output),
        Err(error) => Item::fail(SIGNS_IN, format!("cannot start Claude Code: {error}"), FIX),
    }
}

fn factory_on_path() -> Item {
    const NAME: &str = "factory on PATH";
    match on_path("factory") {
        Some(path) => Item::note(NAME, path.display().to_string()),
        None => Item::fail(
            NAME,
            "no `factory` program on the PATH; workers and the control room's hooks call it by name",
            "put the directory holding `factory` on the PATH (`cargo install --path crates/cli` installs it into ~/.cargo/bin)",
        ),
    }
}

fn on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| executable(candidate))
}

fn executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Every distinct `run` command of the blueprint, in the order first written, with the longest
/// time limit any of its uses has, in seconds.
fn run_checks(factory: &Factory) -> Vec<(String, u64)> {
    fn on_edges<'a>(to: &'a Edges, all: &mut Vec<&'a Check>) {
        if let Edges::When(list) = to {
            for edge in list {
                if let Some(profile::When::Check(check)) = &edge.x_when {
                    all.push(check);
                }
            }
        }
    }
    let mut all: Vec<&Check> = Vec::new();
    on_edges(&factory.blueprint.start, &mut all);
    for stage in &factory.blueprint.stages {
        if let Some(check) = &stage.check {
            all.extend(&check.checks);
        }
        if let Some(analyse) = &stage.analyse {
            all.extend(&analyse.require);
        }
        on_edges(&stage.to, &mut all);
    }
    // A use without a timeout gets the runtime's default, so that counts as its length.
    let seconds = |timeout: &Option<u64>| timeout.unwrap_or(runtime::CHECK_TIMEOUT.as_secs());
    let mut found: Vec<(String, u64)> = Vec::new();
    for check in all {
        if let Check::Run { command, timeout } = check {
            match found.iter_mut().find(|(c, _)| c == command) {
                Some((_, known)) => *known = (*known).max(seconds(timeout)),
                None => found.push((command.clone(), seconds(timeout))),
            }
        }
    }
    found
}

/// The program a shell command starts first: its first word after the shell's own grammar and any
/// `NAME=value` assignments.
fn program_of(command: &str) -> Option<&str> {
    const GRAMMAR: [&str; 7] = ["", "{", "!", "if", "while", "until", "time"];
    command
        .split_whitespace()
        .map(|word| word.trim_start_matches('('))
        .find(|word| {
            let assigns = word
                .split_once('=')
                .is_some_and(|(name, _)| !name.is_empty() && !name.contains('/'));
            !assigns && !GRAMMAR.contains(word)
        })
}

/// Whether `sh` can start it: a program on the PATH or one of the shell's own, such as `cd`.
fn shell_has(program: &str) -> bool {
    Command::new("sh")
        .args(["-c", "command -v -- \"$1\"", "sh", program])
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Whether the program that `command` starts is there, for a run's worktree as for `repo`.
fn program_item(repo: &Path, what: &str, command: &str) -> Item {
    let name = format!("{what} program `{command}`");
    let program = program_of(command).unwrap_or(command);
    let own = program.contains('/');
    let found = if own {
        executable(&repo.join(program))
    } else {
        shell_has(program)
    };
    if found {
        return Item::ok(name);
    }
    let fix = if own {
        format!("add `{program}` to the repository and make it executable (`chmod +x`)")
    } else {
        format!("install `{program}` and put it on the PATH")
    };
    Item::fail(name, format!("`{program}` was not found"), fix)
}

/// A check's program must be there, and under `options.isolation` the check must pass on `HEAD`:
/// run through the runtime's own check runner, as a run's check would be.
fn run_check(
    factory: &Factory,
    repo: &Path,
    clean: &mut Clean,
    command: &str,
    timeout: u64,
    options: &Options,
) -> (Item, Item) {
    let program = program_item(repo, "check", command);
    let passes_item = format!("check passes `{command}`");
    if program.failed() {
        return (program, Item::skip(passes_item, "no program"));
    }
    if options.no_run {
        return (program, Item::skip(passes_item, "--no-run"));
    }
    let worktree = match clean.head() {
        Ok(path) => path.to_path_buf(),
        Err(error) => return (program, clean::cannot(passes_item, &error)),
    };
    let request = CommandRequest {
        command: command.to_string(),
        timeout: Some(timeout),
        worktree,
        ..CommandRequest::default()
    };
    let commands = ConfinedCommands(Confinement {
        isolation: options.isolation.clone(),
        repo: Some(repo.to_path_buf()),
        run_dir: None,
        network: factory_network(factory),
    });
    let passes = match commands.run(&request) {
        Ok(result) if result.passed => Item::ok(passes_item),
        Ok(result) => Item::fail(
            passes_item,
            if result.output.trim().is_empty() {
                "it did not pass and printed nothing"
            } else {
                "it did not pass; the last lines of its output"
            },
            match options.isolation.kind {
                IsolationKind::Bwrap | IsolationKind::Seatbelt => format!(
                    "make it pass on the default branch: every run's checks start from there; it ran in a clean copy of HEAD as a run's check would, in {}, so a folder it writes outside the repository needs `--writable` and a variable it reads `--env`, here and at `run start`",
                    options.isolation.describe()
                ),
                IsolationKind::None => {
                    "make it pass on the default branch: every run's checks start from there; it ran in a clean copy of HEAD"
                        .to_string()
                }
            },
        )
        .with_output(&result.output),
        Err(error) => Item::fail(
            passes_item,
            format!("cannot run it: {error}"),
            "check that `sh` is installed",
        ),
    };
    (program, passes)
}

fn write_folders(factory: &Factory, repo: &Path) -> Item {
    const NAME: &str = "write folders";
    let paths = write_paths(factory);
    if paths.is_empty() {
        return Item::note(NAME, "no worker's write rule names a path");
    }
    // What git ignores is made by whoever writes there: no clone and no run's worktree has it.
    let missing: Vec<&String> = paths
        .iter()
        .filter(|p| !repo.join(p).exists() && git(repo, &["check-ignore", "-q", "--", p]).is_err())
        .collect();
    if missing.is_empty() {
        return Item::note(NAME, paths.join(", "));
    }
    let shown: Vec<String> = missing.iter().map(|p| format!("`{p}`")).collect();
    Item::fail(
        NAME,
        format!("missing: {}", shown.join(", ")),
        "create them, since a worker's write rules name them; commit an empty folder with a `.gitkeep` in it",
    )
}

/// Profile §9: the add-on folder by the rules `run start` applies, read from the working tree,
/// so a break shows before a run refuses to start.
fn addons(factory: &Factory, repo: &Path) -> Item {
    const NAME: &str = "add-ons";
    let Some(root) = factory.addons.as_deref() else {
        return Item::note(NAME, "none: the factory has no x-addons");
    };
    if !repo.join(root).is_dir() {
        return Item::fail(
            NAME,
            format!(
                "no folder `{root}/`, which the factory's x-addons names and its write rule for proposing a lesson needs"
            ),
            format!("run `factory init` for `{root}/README.md`, and commit it"),
        );
    }
    let mut paths = vec![root];
    paths.extend(profile::CODEOWNERS);
    let mut args = vec![
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
        "--",
    ];
    args.extend(paths);
    let listed = match git(repo, &args) {
        Ok(listed) => listed,
        Err(error) => {
            return Item::fail(
                NAME,
                error,
                "check that `git ls-files` works in the repository",
            );
        }
    };
    let mut files = Vec::new();
    for path in listed.split('\0').filter(|p| !p.is_empty()) {
        // Listed by git but deleted in the working tree: not there.
        if let Ok(bytes) = fs::read(repo.join(path)) {
            files.push((path.to_string(), bytes));
        }
    }
    match runtime::accepted_addons(factory, &files) {
        Ok(accepted) => Item::note(NAME, format!("`{root}/`, {} accepted", accepted.len())),
        Err(breaks) => Item::fail(
            NAME,
            format!(
                "`{root}/` breaks the rules of profile §9 {} times; a run doesn't start until each is fixed",
                breaks.len()
            ),
            "fix each file or folder named below, and commit; a review place needs an owner in CODEOWNERS",
        )
        .with_lines(breaks.iter().map(ToString::to_string).collect()),
    }
}

/// Profile §15: the documents the factory gives its workers, read from the commit a run would
/// start from: `run start` refuses without one that is always given.
fn documents(factory: &Factory, repo: &Path) -> Item {
    const NAME: &str = "documents";
    let tracked = match runtime::tracked_at(repo, "HEAD") {
        Ok(tracked) => tracked,
        Err(error) => {
            return Item::fail(
                NAME,
                format!(
                    "cannot list the files of HEAD: {}",
                    one_line(&error.to_string())
                ),
                "commit the repository's files: a run starts from HEAD",
            );
        }
    };
    let quoted = |files: Vec<&str>| {
        let files: Vec<String> = files.iter().map(|file| format!("`{file}`")).collect();
        files.join(", ")
    };
    let missing = runtime::missing_documents(factory, &tracked);
    if !missing.is_empty() {
        return Item::fail(
            NAME,
            format!(
                "not in HEAD: {}, which the factory gives its workers at every start (x-documents); a run doesn't start without",
                quoted(missing)
            ),
            "write each and commit it; `factory init` has a template for `GLOSSARY.md`, `docs/product-brief.md` and `AGENTS.md`",
        );
    }
    match runtime::always_left_out(repo, "HEAD", factory) {
        Ok(left_out) if left_out.is_empty() => {}
        Ok(left_out) => {
            let files: Vec<String> = left_out
                .iter()
                .map(|(worker, file)| format!("`{file}` to {worker}"))
                .collect();
            return Item::fail(
                NAME,
                format!(
                    "too long to give, or not text: {} (at most {} characters each, {} for one start)",
                    files.join(", "),
                    runtime::DOCUMENT_CHARS,
                    runtime::DOCUMENTS_CHARS
                ),
                "split it, or give it only when it is linked: a link can name one section",
            );
        }
        Err(error) => {
            return Item::fail(
                NAME,
                format!(
                    "cannot read them from HEAD: {}",
                    one_line(&error.to_string())
                ),
                "see the message",
            );
        }
    }
    let of: Vec<String> = factory
        .documents
        .iter()
        .map(|document| {
            let files = tracked
                .iter()
                .filter(|f| profile::matches(&document.file, f));
            let given = match document.given {
                Given::Always => "always",
                Given::Linked => "when linked",
            };
            format!("`{}` {given} ({})", document.file, files.count())
        })
        .collect();
    Item::note(
        NAME,
        format!("given, with the files in HEAD: {}", of.join(", ")),
    )
}

const SETTINGS: &str = ".claude/settings.json";

fn denied(factory: &Factory, repo: &Path, protected: &[String]) -> Item {
    const NAME: &str = "protected paths denied";
    if protected.is_empty() {
        return Item::note(NAME, "the factory denies no path to every worker");
    }
    let rules: Vec<String> = match fs::read_to_string(repo.join(SETTINGS)) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(settings) => settings["permissions"]["deny"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            Err(error) => {
                return Item::fail(
                    NAME,
                    format!("{SETTINGS} is not valid JSON: {error}"),
                    format!("fix {SETTINGS}; Claude Code ignores an invalid settings file"),
                );
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Item::fail(NAME, format!("{SETTINGS}: {error}"), "make it readable"),
    };
    // `sync` writes these, as `Edit(…)`: that rule covers every file-writing tool.
    let missing: Vec<String> = protected
        .iter()
        .map(|p| format!("Edit({p})"))
        .filter(|rule| !rules.contains(rule))
        .collect();
    if missing.is_empty() {
        return Item::note(NAME, format!("{} in {SETTINGS}", protected.len()));
    }
    Item::fail(
        NAME,
        format!("{SETTINGS} doesn't deny {}", missing.join(", ")),
        format!(
            "run `factory sync {}` again and commit `{SETTINGS}`",
            factory.root.display()
        ),
    )
}

fn owned(repo: &Path, protected: &[String]) -> Item {
    const NAME: &str = "protected paths owned";
    if protected.is_empty() {
        return Item::note(NAME, "the factory denies no path to every worker");
    }
    let Some((location, text)) = profile::CODEOWNERS
        .iter()
        .find_map(|l| fs::read_to_string(repo.join(l)).ok().map(|t| (*l, t)))
    else {
        return Item::fail(
            NAME,
            "no CODEOWNERS in .github/, the root or docs/",
            "run `factory init` for .github/CODEOWNERS, then give each protected path an owner",
        );
    };
    let missing: Vec<&String> = protected
        .iter()
        .filter(|pattern| {
            let is_dir = profile::literal_path(pattern)
                .is_some_and(|base| pattern.contains(['*', '?', '[']) || repo.join(base).is_dir());
            !profile::owns(&text, pattern, is_dir)
        })
        .collect();
    if missing.is_empty() {
        return Item::note(NAME, location);
    }
    let shown: Vec<String> = missing.iter().map(|p| format!("`{p}`")).collect();
    Item::fail(
        NAME,
        format!("{location} gives no owner to {}", shown.join(", ")),
        format!("add a line with an owner for each to {location}"),
    )
}

const BRANCH_PROTECTION: &str = "branch protection";

fn branch_protection(repo: &Path) -> Item {
    let Ok(url) = git(repo, &["remote", "get-url", "origin"]) else {
        return Item::fail(
            BRANCH_PROTECTION,
            "no `origin` remote",
            "add the GitHub repository as `origin` (`git remote add origin <url>`)",
        );
    };
    let Some((owner, name)) = repository(&url) else {
        return Item::fail(
            BRANCH_PROTECTION,
            format!("`origin` ({}) is not on GitHub", url.trim()),
            "point `origin` at the GitHub repository; runs publish pull requests there",
        );
    };
    let gh_failed = |code: Option<i32>, text: String| {
        if github::plan_lacks_protection(&text) {
            return Item::fail(
                BRANCH_PROTECTION,
                "GitHub does not offer branch protection for this repository: it is private on a plan without it",
                "make the repository public or change the plan; until then nothing stops a push to the default branch",
            );
        }
        let code = code.map_or("no exit code".to_string(), |c| format!("exit {c}"));
        Item::fail(
            BRANCH_PROTECTION,
            format!("`gh api` failed ({code}): {}", one_line(&text)),
            "check `gh auth status`; reading branch protection needs admin rights on the repository",
        )
    };
    let missing_gh = || {
        Item::fail(
            BRANCH_PROTECTION,
            "`gh` is not installed",
            "install the GitHub CLI (https://cli.github.com) and run `gh auth login`",
        )
    };
    let branch = match github::api(repo, &format!("repos/{owner}/{name}")) {
        github::Gh::Ok(info) => match info["default_branch"].as_str() {
            Some(branch) => branch.to_string(),
            None => return gh_failed(Some(0), "no `default_branch` in the answer".into()),
        },
        github::Gh::Missing => return missing_gh(),
        github::Gh::Failed(code, text) => return gh_failed(code, text),
    };
    let settings = format!("https://github.com/{owner}/{name}/settings/branches");
    // Classic protection and rulesets both protect a branch; each need may come from either.
    let path = format!("repos/{owner}/{name}/branches/{branch}/protection");
    let (classic, classic_error) = match github::api(repo, &path) {
        github::Gh::Ok(protection) => {
            if github::classic(&protection).both() {
                return Item::note(BRANCH_PROTECTION, format!("{owner}/{name} {branch}"));
            }
            (Some(protection), None)
        }
        github::Gh::Missing => return missing_gh(),
        github::Gh::Failed(_, text) if text.contains("Branch not protected") => (None, None),
        // Reading classic protection needs admin rights, the active rules don't.
        github::Gh::Failed(code, text) => (None, Some((code, text))),
    };
    let rules = match github::api(
        repo,
        &format!("repos/{owner}/{name}/rules/branches/{branch}"),
    ) {
        github::Gh::Ok(rules) => rules,
        github::Gh::Missing => return missing_gh(),
        github::Gh::Failed(code, text) => {
            let (code, text) = classic_error.unwrap_or((code, text));
            return gh_failed(code, text);
        }
    };
    let gaps = github::gaps(classic.as_ref(), Some(&rules));
    if gaps.is_empty() {
        return Item::note(
            BRANCH_PROTECTION,
            format!("{owner}/{name} {branch}, with rulesets"),
        );
    }
    if let Some((code, text)) = classic_error {
        return gh_failed(code, text);
    }
    if classic.is_none() && gaps.len() == 2 {
        return Item::fail(
            BRANCH_PROTECTION,
            format!("`{branch}` is not protected"),
            format!(
                "in {settings}, protect `{branch}` (a ruleset or classic protection): require a status check and dismiss stale approvals"
            ),
        );
    }
    Item::fail(
        BRANCH_PROTECTION,
        format!("`{branch}`: {}", gaps.join("; ")),
        format!(
            "in {settings}, require a status check and dismiss stale approvals for `{branch}`, in a ruleset or classic protection"
        ),
    )
}

fn docs(repo: &Path) -> Item {
    const NAME: &str = "project docs";
    let missing: Vec<&str> = DOCS
        .iter()
        .copied()
        .filter(|doc| match doc.strip_suffix('/') {
            Some(dir) => !repo.join(dir).is_dir(),
            None => !repo.join(doc).is_file(),
        })
        .collect();
    // Only a whole line of the template counts: angle brackets of the product's own, such as
    // `List<Price>`, are no placeholder.
    let unfilled: Vec<String> = templates(None, None)
        .into_iter()
        .filter_map(|(path, template)| {
            let text = fs::read_to_string(repo.join(&path)).ok()?;
            let lines = init::placeholders(&template);
            text.lines()
                .any(|line| lines.contains(&line.trim()))
                .then_some(path)
        })
        .collect();
    let mut problems = Vec::new();
    if !missing.is_empty() {
        problems.push(format!("missing: {}", missing.join(", ")));
    }
    if !unfilled.is_empty() {
        problems.push(format!(
            "a line of `init`'s template still to fill in: {}",
            unfilled.join(", ")
        ));
    }
    if problems.is_empty() {
        return Item::ok(NAME);
    }
    let fix = if missing.is_empty() {
        "replace every line in angle brackets with what it asks for, or remove it"
    } else {
        "run `factory init`, then fill in what its templates ask"
    };
    Item::fail(NAME, problems.join("; "), fix)
}

fn lock_files(repo: &Path) -> Item {
    const NAME: &str = "lock files";
    let listed = match git(repo, &["ls-files", "-z"]) {
        Ok(listed) => listed,
        Err(error) => return Item::fail(NAME, error, "check that `git ls-files` works"),
    };
    let files: Vec<String> = listed
        .split('\0')
        .filter(|f| !f.is_empty())
        .map(str::to_string)
        .collect();
    let read = |path: &str| fs::read_to_string(repo.join(path)).ok();
    let problems = locks::missing(&files, &read);
    if problems.is_empty() {
        return Item::ok(NAME);
    }
    Item::fail(
        NAME,
        problems.join("; "),
        "generate the lock file with the build tool and commit it: a run must build what was reviewed",
    )
}

fn secrets(repo: &Path) -> Item {
    const NAME: &str = "no secrets";
    // `git` scans the history, which is what a pushed branch carries; `detect` is deprecated.
    // `--verbose` prints one block per finding, which is the only place it names file and rule.
    let output = Command::new("gitleaks")
        .args(["git", "--no-banner", "--no-color", "--redact", "--verbose"])
        .arg(repo)
        .current_dir(repo)
        .stdin(Stdio::null())
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Item::fail(
                NAME,
                "`gitleaks` is not installed",
                "install gitleaks (`brew install gitleaks`, or a release from https://github.com/gitleaks/gitleaks/releases) and put it on the PATH",
            );
        }
        Err(error) => {
            return Item::fail(
                NAME,
                format!("cannot run `gitleaks`: {error}"),
                "reinstall gitleaks",
            );
        }
    };
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    match output.status.code() {
        Some(0) => Item::ok(NAME),
        Some(1) => {
            let fix = "see every finding with `gitleaks git --redact --verbose`; revoke each secret, remove it from the history, and run doctor again; a false positive goes into `.gitleaksignore`";
            let found = gitleaks::findings(&text);
            if found.is_empty() {
                Item::fail(
                    NAME,
                    "gitleaks found secrets; the last lines of its output",
                    fix,
                )
                .with_output(&text)
            } else {
                let count = match found.len() {
                    1 => "1 secret".to_string(),
                    n => format!("{n} secrets"),
                };
                Item::fail(NAME, format!("gitleaks found {count}"), fix)
                    .with_lines(gitleaks::summary(&found))
            }
        }
        code => Item::fail(
            NAME,
            format!(
                "gitleaks failed ({})",
                code.map_or("killed".to_string(), |c| format!("exit {c}"))
            ),
            "run `gitleaks git` in the repository to see why",
        )
        .with_output(&text),
    }
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run `git`: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_of_a_command() {
        assert_eq!(program_of("./gradlew check"), Some("./gradlew"));
        assert_eq!(program_of("CI=1 JAVA_OPTS=-X npm test"), Some("npm"));
        assert_eq!(program_of("  make  "), Some("make"));
        assert_eq!(program_of("./a=b/run"), Some("./a=b/run"));
        assert_eq!(program_of(""), None);
        let shell = "{ test -f report.xml || ./gradlew report; } && factory analyse";
        assert_eq!(program_of(shell), Some("test"));
        assert_eq!(program_of("(cd web && npm test)"), Some("cd"));
        assert_eq!(program_of("! A=1 grep x y"), Some("grep"));
    }

    #[test]
    fn an_item_line() {
        assert_eq!(Item::ok("x").to_string(), "ok   x");
        assert_eq!(Item::note("x", "y").to_string(), "ok   x: y");
        assert_eq!(
            Item::skip("x", "--offline").to_string(),
            "skip x (--offline)"
        );
        let item = Item::fail("x", "broken", "mend it").with_output("a\nb\n");
        assert_eq!(
            item.to_string(),
            "FAIL x: broken\n     fix: mend it\n     | a\n     | b"
        );
    }

    #[test]
    fn a_failed_command_shows_its_last_lines() {
        let text: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        let item = Item::fail("x", "p", "f").with_output(&text);
        let Outcome::Fail { output, .. } = item.outcome else {
            unreachable!()
        };
        assert_eq!(output.len(), OUTPUT_LINES);
        assert_eq!(output.last().unwrap(), "line 30");
    }
}
