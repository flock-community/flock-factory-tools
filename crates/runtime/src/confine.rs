//! Confinement (DESIGN §8): every worker process and every `run` check starts through
//! [`spawn_confined`], in the kind of confinement its run was started with.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::process::spawn_group;

/// What keeps a run's processes from the rest of the machine.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum IsolationKind {
    /// As the user who drives, with that user's environment and home. Also every run from
    /// before the kind was recorded.
    #[default]
    None,
    /// Bubblewrap: the machine read-only, the environment a list.
    Bwrap,
}

impl IsolationKind {
    /// The word `--isolation` takes and `result.md` shows.
    pub fn word(self) -> &'static str {
        match self {
            IsolationKind::None => "none",
            IsolationKind::Bwrap => "bwrap",
        }
    }
}

impl FromStr for IsolationKind {
    type Err = String;

    fn from_str(word: &str) -> Result<IsolationKind, String> {
        match word {
            "none" => Ok(IsolationKind::None),
            "bwrap" => Ok(IsolationKind::Bwrap),
            other => Err(format!("no isolation kind `{other}`; use bwrap or none")),
        }
    }
}

/// A run's confinement as `run start` fixed it, kept in its state.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Isolation {
    /// The kind.
    pub kind: IsolationKind,
    /// Folders a worker and a check may write besides the worktree, canonical.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writable: Vec<PathBuf>,
    /// Folders each confined process has empty and to itself, canonical. A writable folder is
    /// shared with the machine, and with it whatever a process outside registers there, such
    /// as a daemon's address: work handed to that daemon is done outside the confinement.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub private: Vec<PathBuf>,
    /// Names of the driver's environment variables passed in besides the base.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
}

impl Isolation {
    /// One line for `result.md` and the doctor.
    pub fn describe(&self) -> String {
        let mut text = self.kind.word().to_string();
        if self.kind == IsolationKind::None {
            return text;
        }
        for (name, paths) in [("writable", &self.writable), ("private", &self.private)] {
            if !paths.is_empty() {
                let folders: Vec<String> = paths
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect();
                text.push_str(&format!(", {name}: {}", folders.join(", ")));
            }
        }
        text
    }
}

/// Set in every confined process: `run answer`, `close`, `drive` and `resume` refuse there,
/// where the walk up the parent processes no longer reaches the driver.
pub const CONFINED: &str = "FACTORY_CONFINED";
/// A stage start's outbox: `factory review append` hands its event to the driver there.
pub const OUTBOX: &str = "FACTORY_OUTBOX";
/// The run's directory, for `factory work rm` in a confined worker.
pub const RUN_DIR: &str = "FACTORY_RUN_DIR";
/// The stage whose worker this is.
pub const STAGE: &str = "FACTORY_STAGE";
/// The stage's round.
pub const ROUND: &str = "FACTORY_ROUND";

/// Passed to every confined process when the driver has them: what a shell, a proxy, a
/// certificate store and a JVM build need, and nothing that names a credential.
pub const BASE_ENV: [&str; 25] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "TERM",
    "TZ",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "JAVA_HOME",
    "JAVA_TOOL_OPTIONS",
    "GRADLE_USER_HOME",
    "GRADLE_OPTS",
];

/// Locale variables, passed by prefix.
const BASE_PREFIX: &str = "LC_";

/// Credential folders and files under the home folder, empty inside wherever they exist.
pub const HIDDEN: [&str; 11] = [
    ".ssh",
    ".aws",
    ".config/gh",
    ".config/gcloud",
    ".azure",
    ".gnupg",
    ".docker",
    ".kube",
    ".netrc",
    ".git-credentials",
    ".npmrc",
];

/// The harness's sign-in, which a check never needs.
pub const HARNESS_SIGN_IN: [&str; 2] = [".claude", ".claude.json"];

/// Claude Code's session folder: a session is written there and `--resume` reads it.
const SESSIONS: &str = ".claude/projects";

/// A run's confinement, as its launchers and check runner hold it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Confinement {
    /// What `run start` fixed.
    pub isolation: Isolation,
    /// The product repository: read-only inside, also when it lies under the private `/tmp`.
    pub repo: Option<PathBuf>,
    /// The run's directory, named to a worker's tree for `factory work rm`.
    pub run_dir: Option<PathBuf>,
}

/// One process to confine.
#[derive(Debug, Clone, Copy)]
pub struct Process<'a> {
    /// Where it runs, and what it may write.
    pub worktree: &'a Path,
    /// A worker's harness and identity; `None` for a check.
    pub worker: Option<Worker<'a>>,
}

/// What a worker gets that a check does not.
#[derive(Debug, Clone, Copy)]
pub struct Worker<'a> {
    /// Names the launcher passes from the driver's environment: the harness's sign-in and the
    /// secrets the factory names for this worker.
    pub pass: &'a [String],
    /// A stage start's outbox; the foreman choosing an edge has none.
    pub outbox: Option<Outbox<'a>>,
}

/// A stage start's outbox and whose it is.
#[derive(Debug, Clone, Copy)]
pub struct Outbox<'a> {
    /// The folder, outside the worktree.
    pub dir: &'a Path,
    /// The stage.
    pub stage: &'a str,
    /// Its round.
    pub round: u64,
}

/// What the machine looks like to [`plan`]: injected so the argument list can be tested.
pub struct Host<'a> {
    /// The driver's environment.
    pub vars: &'a [(OsString, OsString)],
    /// `Some(true)` for a folder, `Some(false)` for a file, `None` when nothing is there.
    pub kind: &'a dyn Fn(&Path) -> Option<bool>,
    /// An empty regular file, bound read-only over each hidden file. Not `/dev/null`:
    /// bubblewrap's binds are `nodev`, so opening a device node there is refused, and a build
    /// that reads `~/.npmrc` fails where it should find nothing.
    pub empty: &'a Path,
}

/// A confined command: `bwrap` with its arguments, the command after `--`, and the whole
/// environment it starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Bubblewrap's arguments up to and including `--`.
    pub args: Vec<OsString>,
    /// The environment, in the order it was decided; a later entry of a name wins.
    pub env: Vec<(OsString, OsString)>,
}

impl Plan {
    /// The value the process will see for `name`.
    pub fn var(&self, name: &str) -> Option<&OsStr> {
        self.env
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_os_str())
    }
}

/// The bubblewrap arguments and the environment for `process`. `explicit` is what the caller
/// set or removed on its command, which wins over anything passed from the driver.
pub fn plan(
    confinement: &Confinement,
    process: &Process<'_>,
    explicit: &[(OsString, Option<OsString>)],
    host: &Host<'_>,
) -> Plan {
    let mut args: Vec<OsString> = Vec::new();
    let mut push = |items: &[&OsStr]| args.extend(items.iter().map(|s| s.to_os_string()));
    let get = |name: &str| {
        host.vars
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    };
    let home = get("HOME").map(PathBuf::from);

    push(&bind("--ro-bind", Path::new("/")));
    push(&[
        OsStr::new("--dev"),
        OsStr::new("/dev"),
        OsStr::new("--proc"),
        OsStr::new("/proc"),
        // A temporary folder of its own; what the run needs under the machine's `/tmp` is
        // bound again below, since a later argument wins.
        OsStr::new("--tmpfs"),
        OsStr::new("/tmp"),
    ]);
    // The kernel's settings are the machine's, and root may write them without any capability.
    push(&bind("--ro-bind", Path::new("/proc/sys")));
    if let Some(home) = &home {
        let hidden = HIDDEN.iter().chain(
            process
                .worker
                .is_none()
                .then_some(&HARNESS_SIGN_IN)
                .into_iter()
                .flatten(),
        );
        for name in hidden {
            let path = home.join(name);
            match (host.kind)(&path) {
                Some(true) => push(&[OsStr::new("--tmpfs"), path.as_os_str()]),
                Some(false) => push(&[
                    OsStr::new("--ro-bind"),
                    host.empty.as_os_str(),
                    path.as_os_str(),
                ]),
                None => {}
            }
        }
    }
    if let Some(repo) = &confinement.repo {
        push(&bind("--ro-bind", repo));
    }
    let worktree = process.worktree;
    push(&bind("--bind", worktree));
    // A worker must not commit, and must not plant a repository whose hooks or settings the
    // driver's own git would run; nor change the settings a later worker starts with.
    for protected in [".git", ".claude"] {
        let path = worktree.join(protected);
        if (host.kind)(&path).is_some() {
            push(&bind("--ro-bind", &path));
        }
    }
    if let Some(worker) = &process.worker {
        if let Some(home) = &home {
            push(&bind("--bind", &home.join(SESSIONS)));
        }
        if let Some(outbox) = &worker.outbox {
            push(&bind("--bind", outbox.dir));
        }
    }
    for path in &confinement.isolation.writable {
        push(&bind("--bind", path));
    }
    // Last: a writable folder bound over it would share it again.
    for path in &confinement.isolation.private {
        push(&[OsStr::new("--tmpfs"), path.as_os_str()]);
    }
    push(&[
        OsStr::new("--chdir"),
        worktree.as_os_str(),
        // Ends the process tree with its start: a build daemon does not outlive a stage.
        OsStr::new("--die-with-parent"),
        OsStr::new("--unshare-pid"),
        // Started by root, bubblewrap leaves root's capabilities, and with those a process can
        // unmount or remount everything above.
        OsStr::new("--cap-drop"),
        OsStr::new("ALL"),
        OsStr::new("--"),
    ]);

    let mut env: Vec<(OsString, OsString)> = Vec::new();
    let mut pass = |name: &str| {
        if let Some(value) = get(name) {
            env.push((name.into(), value));
        }
    };
    for name in BASE_ENV {
        pass(name);
    }
    for (name, _) in host.vars {
        if name.to_string_lossy().starts_with(BASE_PREFIX) {
            pass(&name.to_string_lossy());
        }
    }
    if let Some(worker) = &process.worker {
        for name in worker.pass {
            pass(name);
        }
    }
    for name in &confinement.isolation.env {
        pass(name);
    }
    for (name, value) in explicit {
        env.retain(|(n, _)| n != name);
        if let Some(value) = value {
            env.push((name.clone(), value.clone()));
        }
    }
    let mut set = |name: &str, value: OsString| {
        env.retain(|(n, _)| n != name);
        env.push((name.into(), value));
    };
    set("TMPDIR", "/tmp".into());
    set(CONFINED, "1".into());
    if let Some(Worker {
        outbox: Some(outbox),
        ..
    }) = &process.worker
    {
        set(OUTBOX, outbox.dir.into());
        set(STAGE, outbox.stage.into());
        set(ROUND, outbox.round.to_string().into());
        if let Some(run_dir) = &confinement.run_dir {
            set(RUN_DIR, run_dir.into());
        }
    }
    Plan { args, env }
}

/// `flag path path`: bubblewrap's binds mount a path at the same place.
fn bind<'a>(flag: &'a str, path: &'a Path) -> [&'a OsStr; 3] {
    [OsStr::new(flag), path.as_os_str(), path.as_os_str()]
}

/// `bwrap` as found on the driver's `PATH`.
pub fn find_bwrap() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("bwrap"))
        .find(|candidate| candidate.is_file())
}

impl IsolationKind {
    /// How many processes stand between a started child and its program: bubblewrap with its
    /// own process ids runs itself twice, outside and as the init inside.
    pub(crate) fn wrappers(self) -> usize {
        match self {
            IsolationKind::None => 0,
            IsolationKind::Bwrap => 2,
        }
    }
}

/// What to say when bubblewrap is needed and not there.
pub const NO_BWRAP: &str = "bubblewrap (`bwrap`) is not on the PATH: install it (`apt install bubblewrap`, `dnf install bubblewrap`), or pass `--isolation none` to run workers and checks unconfined, as you, with your environment and home";

/// Starts `command` with `stdio` (stdin, stdout, stderr) as the leader of a process group of
/// its own, in `process`'s confinement. The one way a worker or a `run` check starts (DESIGN
/// §8). Under `none` the command starts as it is.
pub fn spawn_confined(
    command: Command,
    stdio: (Stdio, Stdio, Stdio),
    confinement: &Confinement,
    process: &Process<'_>,
) -> io::Result<Child> {
    let mut command = match confinement.isolation.kind {
        IsolationKind::None => command,
        IsolationKind::Bwrap => confined(&command, confinement, process)?,
    };
    let (stdin, stdout, stderr) = stdio;
    command.stdin(stdin).stdout(stdout).stderr(stderr);
    // Dropped on return: a pipe's write end it holds must not outlive the spawn.
    spawn_group(&mut command)
}

/// `command` inside bubblewrap. Its environment is bwrap's own, so no value is on a command
/// line anyone can list; bwrap passes it on.
fn confined(
    command: &Command,
    confinement: &Confinement,
    process: &Process<'_>,
) -> io::Result<Command> {
    let vars: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    confined_with(command, confinement, process, &vars)
}

/// [`confined`] with the driver's environment given, so a test can give it a home of its own.
fn confined_with(
    command: &Command,
    confinement: &Confinement,
    process: &Process<'_>,
    vars: &[(OsString, OsString)],
) -> io::Result<Command> {
    let bwrap = find_bwrap().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, NO_BWRAP))?;
    let explicit: Vec<(OsString, Option<OsString>)> = command
        .get_envs()
        .map(|(name, value)| (name.to_os_string(), value.map(OsStr::to_os_string)))
        .collect();
    let kind = |path: &Path| std::fs::metadata(path).ok().map(|m| m.is_dir());
    let empty = empty_file(confinement.run_dir.as_deref())?;
    let host = Host {
        vars,
        kind: &kind,
        empty: &empty,
    };
    let home = vars.iter().rev().find(|(n, _)| n == "HOME");
    if process.worker.is_some()
        && let Some((_, home)) = home
    {
        // Bound writable, so it must be there.
        std::fs::create_dir_all(Path::new(&home).join(SESSIONS))?;
    }
    let plan = plan(confinement, process, &explicit, &host);
    let mut wrapped = Command::new(bwrap);
    wrapped
        .args(&plan.args)
        .arg(command.get_program())
        .args(command.get_args())
        .env_clear()
        .envs(plan.env.iter().map(|(n, v)| (n, v)))
        .current_dir(process.worktree);
    Ok(wrapped)
}

/// The empty file hidden files are bound to: the run's own, in its directory, which nothing
/// confined can write; without a run (the eval's checks, the doctor's) one per user in the
/// system's temp folder, reused only while it is this user's, read-only and still empty.
fn empty_file(run_dir: Option<&Path>) -> io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    // Owned by the effective user, as every file this process creates.
    let uid = std::fs::metadata("/proc/self")?.uid();
    let path = match run_dir {
        Some(run_dir) => run_dir.join("empty"),
        None => std::env::temp_dir().join(format!("factory-empty-{uid}")),
    };
    let usable = |path: &Path| {
        std::fs::symlink_metadata(path).is_ok_and(|found| {
            found.is_file() && found.len() == 0 && found.uid() == uid && found.mode() & 0o222 == 0
        })
    };
    if usable(&path) {
        return Ok(path);
    }
    match write_empty(&path) {
        Ok(()) => Ok(path),
        // The run's own folder: whatever is there is the runtime's, and is made again.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && run_dir.is_some() => {
            std::fs::remove_file(&path)?;
            write_empty(&path).map(|()| path)
        }
        // Made by a process of this user's in between.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && usable(&path) => Ok(path),
        // Someone else's under the shared temp folder: never taken, never removed.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(io::Error::other(format!(
            "{} is there and is not an empty read-only file of this user's; remove it, it stands in for hidden credential files",
            path.display()
        ))),
        Err(e) => Err(e),
    }
}

/// Creates `path` empty and read-only from its first moment, so another process that finds it
/// never finds it writable; refuses one that is already there.
fn write_empty(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o444)
        .open(path)
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(list: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        list.iter()
            .map(|(n, v)| ((*n).into(), (*v).into()))
            .collect()
    }

    fn words(plan: &Plan) -> Vec<String> {
        plan.args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    /// Whether `flag a b` is in the arguments, in that order.
    fn has(plan: &Plan, triple: &[&str]) -> bool {
        words(plan).windows(triple.len()).any(|w| w == triple)
    }

    fn position(plan: &Plan, triple: &[&str]) -> usize {
        words(plan)
            .windows(triple.len())
            .position(|w| w == triple)
            .unwrap_or_else(|| panic!("{triple:?} not in {:?}", words(plan)))
    }

    const HOME: &str = "/home/ann";
    const EMPTY: &str = "/tmp/product/.factory/runs/r1/empty";

    fn machine(present: &'static [(&'static str, bool)]) -> impl Fn(&Path) -> Option<bool> {
        move |path: &Path| {
            present
                .iter()
                .find(|(p, _)| Path::new(p) == path)
                .map(|(_, dir)| *dir)
        }
    }

    fn confinement(writable: &[&str], env: &[&str]) -> Confinement {
        Confinement {
            isolation: Isolation {
                kind: IsolationKind::Bwrap,
                writable: writable.iter().map(PathBuf::from).collect(),
                env: env.iter().map(|s| s.to_string()).collect(),
                ..Isolation::default()
            },
            repo: Some("/tmp/product".into()),
            run_dir: Some("/tmp/product/.factory/runs/r1".into()),
        }
    }

    const WORKTREE: &str = "/tmp/product/.factory/runs/r1/worktree";

    fn worker<'a>(pass: &'a [String], outbox: Option<&'a Path>) -> Process<'a> {
        Process {
            worktree: Path::new(WORKTREE),
            worker: Some(Worker {
                pass,
                outbox: outbox.map(|dir| Outbox {
                    dir,
                    stage: "build",
                    round: 2,
                }),
            }),
        }
    }

    fn check() -> Process<'static> {
        Process {
            worktree: Path::new(WORKTREE),
            worker: None,
        }
    }

    const PRESENT: &[(&str, bool)] = &[
        ("/home/ann/.ssh", true),
        ("/home/ann/.netrc", false),
        ("/home/ann/.claude", true),
        ("/home/ann/.claude.json", false),
        ("/tmp/product/.factory/runs/r1/worktree/.git", false),
        ("/tmp/product/.factory/runs/r1/worktree/.claude", true),
    ];

    #[test]
    fn the_machine_is_read_only_and_the_worktree_writable_after_a_private_tmp() {
        let kind = machine(PRESENT);
        let env = vars(&[("HOME", HOME)]);
        let host = Host {
            vars: &env,
            kind: &kind,
            empty: Path::new(EMPTY),
        };
        let plan = plan(&confinement(&[], &[]), &check(), &[], &host);
        let tmp = position(&plan, &["--tmpfs", "/tmp"]);
        assert_eq!(&words(&plan)[..3], ["--ro-bind", "/", "/"]);
        let repo = position(&plan, &["--ro-bind", "/tmp/product", "/tmp/product"]);
        let worktree = position(&plan, &["--bind", WORKTREE, WORKTREE]);
        let git = format!("{WORKTREE}/.git");
        let claude = format!("{WORKTREE}/.claude");
        let dot_git = position(&plan, &["--ro-bind", &git, &git]);
        let dot_claude = position(&plan, &["--ro-bind", &claude, &claude]);
        assert!(tmp < repo && repo < worktree && worktree < dot_git && worktree < dot_claude);
        assert!(has(&plan, &["--dev", "/dev", "--proc", "/proc"]));
        assert!(has(
            &plan,
            &[
                "--chdir",
                WORKTREE,
                "--die-with-parent",
                "--unshare-pid",
                "--cap-drop",
                "ALL",
                "--"
            ]
        ));
        let proc = position(&plan, &["--proc", "/proc"]);
        assert!(position(&plan, &["--ro-bind", "/proc/sys", "/proc/sys"]) > proc);
        assert_eq!(words(&plan).last().map(String::as_str), Some("--"));
    }

    #[test]
    fn only_present_credential_folders_are_hidden_and_a_check_loses_the_harness_sign_in() {
        let kind = machine(PRESENT);
        let env = vars(&[("HOME", HOME)]);
        let host = Host {
            vars: &env,
            kind: &kind,
            empty: Path::new(EMPTY),
        };
        let check = plan(&confinement(&[], &[]), &check(), &[], &host);
        assert!(has(&check, &["--tmpfs", "/home/ann/.ssh"]));
        assert!(has(&check, &["--ro-bind", EMPTY, "/home/ann/.netrc"]));
        assert!(!words(&check).iter().any(|w| w.ends_with("/.aws")));
        assert!(has(&check, &["--tmpfs", "/home/ann/.claude"]));
        assert!(has(&check, &["--ro-bind", EMPTY, "/home/ann/.claude.json"]));
        assert!(
            !words(&check)
                .iter()
                .any(|w| w.ends_with(".claude/projects"))
        );

        let pass = Vec::new();
        let worker = plan(&confinement(&[], &[]), &worker(&pass, None), &[], &host);
        assert!(has(&worker, &["--tmpfs", "/home/ann/.ssh"]));
        assert!(!has(&worker, &["--tmpfs", "/home/ann/.claude"]));
        assert!(!words(&worker).iter().any(|w| w == "/home/ann/.claude.json"));
        let sessions = "/home/ann/.claude/projects";
        assert!(has(&worker, &["--bind", sessions, sessions]));
    }

    #[test]
    fn writable_folders_and_the_outbox_are_bound_after_the_repository() {
        let kind = machine(PRESENT);
        let env = vars(&[("HOME", HOME)]);
        let host = Host {
            vars: &env,
            kind: &kind,
            empty: Path::new(EMPTY),
        };
        let pass = Vec::new();
        let outbox = Path::new("/tmp/product/.factory/runs/r1/outbox/build-2-1");
        let plan = plan(
            &confinement(&["/home/ann/.gradle", "/tmp/cache"], &[]),
            &worker(&pass, Some(outbox)),
            &[],
            &host,
        );
        let repo = position(&plan, &["--ro-bind", "/tmp/product", "/tmp/product"]);
        for path in [
            "/home/ann/.gradle",
            "/tmp/cache",
            "/tmp/product/.factory/runs/r1/outbox/build-2-1",
        ] {
            assert!(position(&plan, &["--bind", path, path]) > repo, "{path}");
        }
        assert_eq!(
            plan.var(OUTBOX),
            Some(OsStr::new("/tmp/product/.factory/runs/r1/outbox/build-2-1"))
        );
        assert_eq!(plan.var(STAGE), Some(OsStr::new("build")));
        assert_eq!(plan.var(ROUND), Some(OsStr::new("2")));
        assert_eq!(
            plan.var(RUN_DIR),
            Some(OsStr::new("/tmp/product/.factory/runs/r1"))
        );
    }

    #[test]
    fn private_folders_are_mounted_after_the_writable_ones() {
        let kind = machine(PRESENT);
        let env = vars(&[("HOME", HOME)]);
        let host = Host {
            vars: &env,
            kind: &kind,
            empty: Path::new(EMPTY),
        };
        let mut confinement = confinement(&["/home/ann/.gradle", "/tmp/cache"], &[]);
        confinement.isolation.private =
            vec!["/home/ann/.gradle/daemon".into(), "/srv/registry".into()];
        let pass = Vec::new();
        for process in [check(), worker(&pass, None)] {
            let plan = plan(&confinement, &process, &[], &host);
            let last = position(&plan, &["--bind", "/tmp/cache", "/tmp/cache"]);
            for path in ["/home/ann/.gradle/daemon", "/srv/registry"] {
                assert!(position(&plan, &["--tmpfs", path]) > last, "{path}");
            }
        }
    }

    /// With real bubblewrap, and only telling when the tests run as root: what root could undo
    /// or change from inside is refused.
    #[test]
    fn a_confined_process_has_no_capabilities_and_cannot_undo_its_confinement() {
        if find_bwrap().is_none() {
            eprintln!(
                "skipped a_confined_process_has_no_capabilities_and_cannot_undo_its_confinement: `bwrap` is not on the PATH"
            );
            return;
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/confine-tests")
            .join(format!("caps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["worktree", "run"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let root = root.canonicalize().unwrap();
        let confinement = Confinement {
            isolation: Isolation {
                kind: IsolationKind::Bwrap,
                ..Isolation::default()
            },
            repo: None,
            run_dir: Some(root.join("run")),
        };
        let vars = vars(&[("HOME", root.to_str().unwrap()), ("PATH", "/usr/bin:/bin")]);
        let worktree = root.join("worktree");
        // `test -w` asks the kernel and changes nothing, so a failure leaves the machine as it was.
        let script = r#"grep CapEff /proc/self/status | tr -d '\t'
mount -o remount,rw,bind / 2>/dev/null; touch ../escaped 2>/dev/null
umount /tmp 2>/dev/null && echo unmounted
test -w /proc/sys/kernel/core_pattern && echo "kernel settings are writable"
echo done
"#;
        let mut command = Command::new("sh");
        command.arg("-c").arg(script);
        let process = Process {
            worktree: &worktree,
            worker: None,
        };
        let output = confined_with(&command, &confinement, &process, &vars)
            .unwrap()
            .output()
            .unwrap();
        let seen = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            seen.lines().collect::<Vec<_>>(),
            ["CapEff:0000000000000000", "done"],
            "{seen}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!root.join("escaped").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// With real bubblewrap: neither side sees what the other puts in a private folder, and
    /// the rest of the writable folder around it stays shared.
    #[test]
    fn a_private_folder_is_empty_for_every_process_and_nothing_in_it_gets_out() {
        if find_bwrap().is_none() {
            eprintln!(
                "skipped a_private_folder_is_empty_for_every_process_and_nothing_in_it_gets_out: `bwrap` is not on the PATH"
            );
            return;
        }
        // Outside `/tmp`, which is a fresh one inside whatever the flags say.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/confine-tests")
            .join(format!("private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["worktree", "run", "cache/registry", "alone"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let root = root.canonicalize().unwrap();
        let cache = root.join("cache");
        let registry = cache.join("registry");
        // In no writable folder: private is enough to write there.
        let alone = root.join("alone");
        for file in [
            cache.join("jar"),
            registry.join("outside"),
            alone.join("outside"),
        ] {
            std::fs::write(file, "outside").unwrap();
        }
        let confinement = Confinement {
            isolation: Isolation {
                kind: IsolationKind::Bwrap,
                writable: vec![cache.clone()],
                private: vec![registry.clone(), alone.clone()],
                ..Isolation::default()
            },
            repo: None,
            run_dir: Some(root.join("run")),
        };
        let vars = vars(&[("HOME", root.to_str().unwrap()), ("PATH", "/usr/bin:/bin")]);
        let worktree = root.join("worktree");
        let script = r#"for dir in ../cache/registry ../alone; do
  echo "found $(ls -A $dir | wc -l)"
  echo inside > $dir/inside && cat $dir/inside
done
cat ../cache/jar && echo && echo built >> ../cache/built
"#;
        // The second process is the next check: it finds nothing of the first one's.
        for _ in 0..2 {
            let mut command = Command::new("sh");
            command.arg("-c").arg(script);
            let process = Process {
                worktree: &worktree,
                worker: None,
            };
            let output = confined_with(&command, &confinement, &process, &vars)
                .unwrap()
                .output()
                .unwrap();
            let seen = String::from_utf8_lossy(&output.stdout);
            assert_eq!(
                seen.lines().collect::<Vec<_>>(),
                ["found 0", "inside", "found 0", "inside", "outside"],
                "{seen}{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        for dir in [&registry, &alone] {
            assert!(!dir.join("inside").exists(), "{}", dir.display());
            assert_eq!(
                std::fs::read_to_string(dir.join("outside")).unwrap(),
                "outside"
            );
        }
        assert_eq!(
            std::fs::read_to_string(cache.join("built")).unwrap(),
            "built\nbuilt\n",
            "the folder around it is still shared"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_environment_is_a_list() {
        let kind = machine(&[]);
        let env = vars(&[
            ("HOME", HOME),
            ("PATH", "/usr/bin"),
            ("LC_TIME", "nl_NL.UTF-8"),
            ("https_proxy", "http://proxy:3128"),
            ("JAVA_TOOL_OPTIONS", "-Xmx1g"),
            ("GH_TOKEN", "dummy"),
            ("GITHUB_TOKEN", "dummy"),
            ("AWS_SECRET_ACCESS_KEY", "dummy"),
            ("ANTHROPIC_API_KEY", "dummy"),
            ("JIRA_TOKEN", "dummy"),
            ("TMPDIR", "/var/tmp"),
            ("EXTRA", "given"),
            ("CLAUDECODE", "1"),
        ]);
        let host = Host {
            vars: &env,
            kind: &kind,
            empty: Path::new(EMPTY),
        };
        let names = |plan: &Plan| -> Vec<String> {
            plan.env
                .iter()
                .map(|(n, _)| n.to_string_lossy().into_owned())
                .collect()
        };
        let check = plan(&confinement(&[], &["EXTRA"]), &check(), &[], &host);
        assert_eq!(
            names(&check),
            [
                "PATH",
                "HOME",
                "https_proxy",
                "JAVA_TOOL_OPTIONS",
                "LC_TIME",
                "EXTRA",
                "TMPDIR",
                CONFINED
            ]
        );
        assert_eq!(check.var("TMPDIR"), Some(OsStr::new("/tmp")));

        let pass = vec!["ANTHROPIC_API_KEY".to_string(), "JIRA_TOKEN".to_string()];
        let explicit = vec![
            (
                OsString::from("PATH"),
                Some(OsString::from("/factory:/usr/bin")),
            ),
            (
                OsString::from("CLAUDE_CODE_DISABLE_AUTO_MEMORY"),
                Some("1".into()),
            ),
            (OsString::from("CLAUDECODE"), None),
        ];
        let worker = plan(
            &confinement(&[], &[]),
            &worker(&pass, None),
            &explicit,
            &host,
        );
        let got = names(&worker);
        for gone in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "EXTRA",
            "CLAUDECODE",
        ] {
            assert!(!got.iter().any(|n| n == gone), "{gone} in {got:?}");
        }
        for kept in [
            "ANTHROPIC_API_KEY",
            "JIRA_TOKEN",
            "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
        ] {
            assert!(got.iter().any(|n| n == kept), "{kept} not in {got:?}");
        }
        assert_eq!(worker.var("PATH"), Some(OsStr::new("/factory:/usr/bin")));
        assert_eq!(worker.var(CONFINED), Some(OsStr::new("1")));
        assert_eq!(worker.var(OUTBOX), None, "a foreman has no outbox");
    }

    /// With real bubblewrap: a hidden file reads as empty, as a build such as yarn expects of a
    /// missing `~/.npmrc`, and a hidden folder is empty; with a run and without one.
    #[test]
    fn a_hidden_file_reads_empty_and_a_hidden_folder_is_empty_inside_bwrap() {
        if find_bwrap().is_none() {
            eprintln!(
                "skipped a_hidden_file_reads_empty_and_a_hidden_folder_is_empty_inside_bwrap: `bwrap` is not on the PATH"
            );
            return;
        }
        // Outside `/tmp`, which is a fresh one inside: the hidden paths must exist there.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/confine-tests")
            .join(format!("hidden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let worktree = root.join("worktree");
        let run_dir = root.join("run");
        for dir in [&home.join(".ssh"), &worktree, &run_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let root = root.canonicalize().unwrap();
        let home = root.join("home");
        std::fs::write(home.join(".npmrc"), "//registry/:_authToken=secret\n").unwrap();
        std::fs::write(home.join(".claude.json"), "{\"token\":\"secret\"}").unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "secret").unwrap();
        let vars = vars(&[("HOME", home.to_str().unwrap()), ("PATH", "/usr/bin:/bin")]);
        let script = r#"cat "$HOME/.npmrc" && echo "npmrc read $(wc -c < "$HOME/.npmrc")"
cat "$HOME/.claude.json" && echo "claude.json read $(wc -c < "$HOME/.claude.json")"
echo "ssh $(ls -A "$HOME/.ssh" | wc -l)"
if (: > "$HOME/.npmrc") 2>/dev/null; then echo "npmrc written"; else echo "npmrc refused"; fi
"#;
        for run in [Some(root.join("run")), None] {
            let confinement = Confinement {
                isolation: Isolation {
                    kind: IsolationKind::Bwrap,
                    ..Isolation::default()
                },
                repo: None,
                run_dir: run.clone(),
            };
            let process = Process {
                worktree: &root.join("worktree"),
                worker: None,
            };
            let mut command = Command::new("sh");
            command.arg("-c").arg(script);
            let output = confined_with(&command, &confinement, &process, &vars)
                .unwrap()
                .output()
                .unwrap();
            let seen = String::from_utf8_lossy(&output.stdout);
            let errors = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                seen.lines().collect::<Vec<_>>(),
                [
                    "npmrc read 0",
                    "claude.json read 0",
                    "ssh 0",
                    "npmrc refused"
                ],
                "run dir {run:?}:\n{seen}{errors}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(home.join(".npmrc")).unwrap(),
            "//registry/:_authToken=secret\n"
        );
        assert_eq!(std::fs::metadata(root.join("run/empty")).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_empty_file_is_made_again_in_a_run_and_reused_without_one() {
        use std::os::unix::fs::PermissionsExt;
        let run = std::env::temp_dir().join(format!("confine-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&run);
        std::fs::create_dir_all(&run).unwrap();
        let made = empty_file(Some(&run)).unwrap();
        assert_eq!(made, run.join("empty"));
        let mode = std::fs::metadata(&made).unwrap().permissions().mode();
        assert_eq!(mode & 0o222, 0, "read-only: {mode:o}");
        // Something wrote it: it no longer stands in for an empty file, so it is made again.
        std::fs::set_permissions(&made, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&made, "token").unwrap();
        assert_eq!(empty_file(Some(&run)).unwrap(), made);
        assert_eq!(std::fs::metadata(&made).unwrap().len(), 0);
        std::fs::remove_dir_all(&run).unwrap();

        let shared = empty_file(None).unwrap();
        assert_eq!(empty_file(None).unwrap(), shared, "one per user, reused");
        assert_eq!(std::fs::metadata(&shared).unwrap().len(), 0);
    }

    #[test]
    fn kinds_read_and_describe() {
        assert_eq!("bwrap".parse(), Ok(IsolationKind::Bwrap));
        assert_eq!("none".parse(), Ok(IsolationKind::None));
        assert!("docker".parse::<IsolationKind>().is_err());
        let old: Isolation = serde_json::from_str("{\"kind\":\"none\"}").unwrap();
        assert_eq!(old, Isolation::default());
        let isolation = Isolation {
            kind: IsolationKind::Bwrap,
            writable: vec!["/home/ann/.gradle".into()],
            ..Isolation::default()
        };
        assert_eq!(isolation.describe(), "bwrap, writable: /home/ann/.gradle");
        let private = Isolation {
            private: vec!["/home/ann/.gradle/daemon".into(), "/srv/registry".into()],
            ..isolation
        };
        assert_eq!(
            private.describe(),
            "bwrap, writable: /home/ann/.gradle, private: /home/ann/.gradle/daemon, /srv/registry"
        );
        let kept = serde_json::to_string(&private).unwrap();
        assert_eq!(serde_json::from_str::<Isolation>(&kept).unwrap(), private);
        // Neither does anything without a confinement, so neither is named.
        let unconfined = Isolation {
            kind: IsolationKind::None,
            ..private
        };
        assert_eq!(unconfined.describe(), "none");
        assert_eq!(Isolation::default().describe(), "none");
    }

    #[test]
    fn a_run_from_before_isolation_was_recorded_reads_as_none() {
        let line = r#"{"type":"run-created","id":"r","factory":{"ref":"f","name":"f","version":"1.0.0"},"ticket":null,"branch":"factory/r","input":"An idea."}"#;
        let created: crate::Event = serde_json::from_str(line).unwrap();
        let state = crate::rebuild([&created]).unwrap();
        assert_eq!(state.isolation, Isolation::default());
        assert_eq!(state.isolation.kind, IsolationKind::None);
    }

    #[test]
    fn a_run_from_before_private_folders_reads_as_having_none() {
        let line = r#"{"type":"run-created","id":"r","factory":{"ref":"f","name":"f","version":"1.0.0"},"ticket":null,"branch":"factory/r","input":"An idea.","isolation":{"kind":"bwrap","writable":["/home/ann/.gradle"]}}"#;
        let created: crate::Event = serde_json::from_str(line).unwrap();
        let state = crate::rebuild([&created]).unwrap();
        assert_eq!(state.isolation.writable, [Path::new("/home/ann/.gradle")]);
        assert!(state.isolation.private.is_empty());
    }
}
