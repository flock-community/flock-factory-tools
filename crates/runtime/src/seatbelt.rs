//! Confinement on a Mac (DESIGN §8), with the sandbox macOS has: `sandbox-exec` and a profile. It
//! mounts nothing, so what bubblewrap puts in a path's place is refused here, and a cache is a
//! copy elsewhere that the build is pointed at.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use crate::confine::{Confinement, HARNESS_SIGN_IN, HIDDEN, Process, SESSIONS};
use crate::process::exit_code;

/// The program, part of macOS.
pub const SANDBOX: &str = "/usr/bin/sandbox-exec";
/// The hidden command of `factory` that [`supervise`]s.
pub const SUPERVISE: &str = "supervise-sandbox";

/// Whether this machine has it.
pub fn available() -> bool {
    cfg!(target_os = "macos") && Path::new(SANDBOX).is_file()
}

/// Besides [`HIDDEN`], under the home folder: where macOS and its browsers keep sign-ins.
const HIDDEN_HERE: [&str; 8] = [
    "Library/Keychains",
    "Library/Cookies",
    "Library/Containers",
    "Library/Group Containers",
    "Library/Application Support/Google",
    "Library/Application Support/Firefox",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Arc",
];

/// The system services a build and Claude Code need. Any other could be asked to do something
/// outside: the Keychain's would give every sign-in, launchd's would start a program.
const SERVICES: [&str; 16] = [
    "com.apple.PowerManagement.control",
    "com.apple.FontObjectsServer",
    "com.apple.SystemConfiguration.configd",
    "com.apple.bsd.dirhelper",
    "com.apple.cfprefsd.agent",
    "com.apple.cfprefsd.daemon",
    "com.apple.diagnosticd",
    "com.apple.dnssd.service",
    "com.apple.fonts",
    "com.apple.logd",
    "com.apple.system.logger",
    "com.apple.system.notification_center",
    "com.apple.system.opendirectoryd.libinfo",
    "com.apple.system.opendirectoryd.membership",
    "com.apple.trustd",
    "com.apple.trustd.agent",
];

/// The caches that a build can be told to look for elsewhere.
const CACHES: [(&str, &str); 4] = [
    (".gradle", "GRADLE_USER_HOME"),
    (".m2/repository", "MAVEN_OPTS"),
    (".npm", "npm_config_cache"),
    (".cargo", "CARGO_HOME"),
];

/// The variable that points a build at a copy of `cache`, if there is one.
pub fn cache_variable(cache: &Path) -> Option<&'static str> {
    let of = |(name, variable): &(&str, &'static str)| cache.ends_with(name).then_some(*variable);
    CACHES.iter().find_map(of)
}

/// What one confined process is lent: a temporary folder and copies of the caches.
#[derive(Debug)]
pub struct Lent {
    /// Its temporary folder, canonical.
    pub tmp: PathBuf,
    /// Each cache with its copy, canonical.
    pub caches: Vec<(PathBuf, PathBuf)>,
}

impl Lent {
    /// Makes them; the copies in `layers`. On a Mac's disk a copy shares its blocks with what it is
    /// a copy of until one of them is changed.
    pub(crate) fn make(confinement: &Confinement, layers: &Path) -> io::Result<Lent> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Not in the run's directory: a socket's path has at most 103 bytes.
        let tmp = std::env::temp_dir().join(format!(
            "factory-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
            .create(&tmp)?;
        let mut lent = Lent {
            tmp: tmp.canonicalize()?,
            caches: Vec::new(),
        };
        for (i, cache) in confinement.isolation.caches.iter().enumerate() {
            let copy = layers.join(i.to_string());
            std::fs::create_dir_all(layers)?;
            if clone_whole(cache, &copy).is_err() {
                crate::confine::remove_layers(&copy);
                copy_each(cache, &copy)?;
            }
            for private in &confinement.isolation.private {
                if let Ok(inner) = private.strip_prefix(cache) {
                    let _ = std::fs::remove_dir_all(copy.join(inner));
                    std::fs::create_dir_all(copy.join(inner))?;
                }
            }
            lent.caches.push((cache.clone(), copy.canonicalize()?));
        }
        Ok(lent)
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        crate::confine::remove_layers(&self.tmp);
    }
}

/// Copies `cache` in one step, which takes a second for a hundred thousand files where one file
/// after the other takes a minute. Only within one disk, and only on a Mac's own file system.
#[cfg(target_os = "macos")]
fn clone_whole(cache: &Path, copy: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, CloneFlags, fclonefileat};
    let from = std::fs::File::open(cache)?;
    Ok(fclonefileat(&from, CWD, copy, CloneFlags::empty())?)
}

#[cfg(not(target_os = "macos"))]
fn clone_whole(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn copy_each(cache: &Path, copy: &Path) -> io::Result<()> {
    std::fs::create_dir_all(copy)?;
    let copied = Command::new("/bin/cp")
        .arg("-cR")
        .arg(cache.join("."))
        .arg(copy)
        .stdin(Stdio::null())
        .output()?;
    // A socket can't be copied, and what a build beside this one removes meanwhile is gone.
    let errors = String::from_utf8_lossy(&copied.stderr).into_owned();
    let harmless =
        |line: &str| line.contains("socket") || line.ends_with("No such file or directory");
    if !copied.status.success() && !errors.lines().all(harmless) {
        return Err(io::Error::other(format!(
            "cannot copy the cache {}: {}",
            cache.display(),
            errors.trim()
        )));
    }
    Ok(())
}

fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Removes the copies of the caches without waiting for it: that takes half a minute, and the
/// next stage needs none of them. What a stop leaves here, the run's next driver removes.
pub(crate) fn remove_copies(dir: &Path) {
    let removed = Command::new("/usr/bin/nice")
        .args(["/bin/sh", "-c"])
        .arg(r#"rm -rf "$1" 2>/dev/null || { chmod -R u+rwx "$1"; rm -rf "$1"; }"#)
        .arg("sh")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    match removed {
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(_) => crate::confine::remove_layers(dir),
    }
}

/// The profile for `process`. In it the last rule that fits decides.
pub(crate) fn profile(
    confinement: &Confinement,
    process: &Process<'_>,
    lent: &Lent,
    socket: Option<&Path>,
    home: Option<&Path>,
) -> String {
    // The rules are about where a file is, whatever link led there.
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let below = |paths: &[PathBuf]| -> String {
        let all = paths
            .iter()
            .map(|path| format!(" (subpath {})", quoted(&real(path))));
        all.collect()
    };
    let mut rules = vec!["(version 1)".to_string(), "(allow default)".into()];
    let mut rule = |text: String| rules.push(text);
    rule("(deny file-write*)".into());
    rule("(allow file-write* (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/tty\") (literal \"/dev/ptmx\") (literal \"/dev/dtracehelper\") (subpath \"/dev/fd\"))".into());
    // Nothing outside may be asked to do the work, and nothing outside may be stopped.
    let services: String = SERVICES
        .iter()
        .map(|name| format!(" (global-name \"{name}\")"))
        .collect();
    rule("(deny mach-lookup)".into());
    rule(format!("(allow mach-lookup{services})"));
    rule("(deny appleevent-send) (deny lsopen) (deny job-creation)".into());
    rule("(deny signal) (allow signal (target same-sandbox))".into());

    let home = home.map(real);
    let home = home.as_deref();
    if let Some(home) = home {
        let mut hidden: Vec<PathBuf> = HIDDEN.iter().map(|name| home.join(name)).collect();
        hidden.extend(HIDDEN_HERE.iter().map(|name| home.join(name)));
        if process.worker.is_none() {
            hidden.extend(HARNESS_SIGN_IN.iter().map(|name| home.join(name)));
        }
        rule(format!("(deny file-read* file-write*{})", below(&hidden)));
    }
    let mut writable = vec![process.worktree.to_path_buf(), lent.tmp.clone()];
    writable.extend(lent.caches.iter().map(|(_, copy)| copy.clone()));
    writable.extend(confinement.isolation.writable.iter().cloned());
    if let Some(worker) = &process.worker {
        writable.extend(home.map(|home| home.join(SESSIONS)));
        writable.extend(worker.outbox.map(|outbox| outbox.dir.to_path_buf()));
    }
    rule(format!(
        "(allow file-read* file-write*{})",
        below(&writable)
    ));
    // As under bubblewrap: a worker neither commits nor plants a hook or a setting.
    let worktree = real(process.worktree);
    let protected = [worktree.join(".git"), worktree.join(".claude")];
    rule(format!("(deny file-write*{})", below(&protected)));
    if !confinement.isolation.private.is_empty() {
        // Nothing can be mounted over it, so it is refused; in a cache's copy it is empty.
        rule(format!(
            "(deny file-read* file-write*{})",
            below(&confinement.isolation.private)
        ));
    }

    // Sockets of the machine's services, Docker's and tmux's, are files: refused in any case.
    rule("(deny network*)".into());
    let mut own = vec![lent.tmp.clone(), process.worktree.to_path_buf()];
    if let Some(socket) = socket {
        own.extend(socket.parent().map(Path::to_path_buf));
        // A server that listens on every address is one a build starts for itself.
        rule("(allow network-bind network-inbound (local ip \"*:*\"))".into());
        rule("(allow network-outbound (remote ip \"localhost:*\"))".into());
    } else {
        rule("(allow network-bind network-inbound (local ip \"*:*\"))".into());
        rule("(allow network-outbound (remote ip \"*:*\") (literal \"/private/var/run/mDNSResponder\"))".into());
    }
    rule(format!("(allow network*{})", below(&own)));
    rules.join("\n") + "\n"
}

/// The variables that make a build use what it was lent.
pub(crate) fn variables(
    lent: &Lent,
    closed: bool,
    before: &dyn Fn(&str) -> Option<OsString>,
) -> Vec<(OsString, OsString)> {
    let after = |name: &str, more: String| {
        let mut value = before(name).unwrap_or_default();
        if !value.is_empty() {
            value.push(" ");
        }
        value.push(more);
        (OsString::from(name), value)
    };
    // A JVM on a Mac takes its temporary folder from the system and not from `TMPDIR`, and calls
    // localhost by an address the profile's `localhost` doesn't cover.
    let mut jvm = format!("-Djava.io.tmpdir={}", lent.tmp.display());
    if closed {
        jvm.push_str(" -Djava.net.preferIPv4Stack=true");
    }
    let mut all = vec![
        ("TMPDIR".into(), lent.tmp.clone().into()),
        ("CLAUDE_CODE_TMPDIR".into(), lent.tmp.clone().into()),
        after("JAVA_TOOL_OPTIONS", jvm),
        // The Kotlin compiler's daemon registers in the home folder, where nothing can be written.
        after(
            "GRADLE_OPTS",
            "-Dorg.gradle.project.kotlin.compiler.execution.strategy=in-process".into(),
        ),
    ];
    for (cache, copy) in &lent.caches {
        match cache_variable(cache) {
            Some("MAVEN_OPTS") => {
                all.push(after(
                    "MAVEN_OPTS",
                    format!("-Dmaven.repo.local={}", copy.display()),
                ));
            }
            Some(name) => all.push((name.into(), copy.clone().into())),
            None => {}
        }
    }
    all
}

/// `program` and what follows in the sandbox of `profile`, below [`supervise`].
pub(crate) fn command(profile: &str) -> io::Result<Command> {
    let mut command = Command::new(SANDBOX);
    command
        .arg("-p")
        .arg(profile)
        .arg(crate::this_program()?)
        .arg(SUPERVISE)
        .arg("--");
    Ok(command)
}

/// How long the command gets to end by itself when it is told to: less than the driver waits.
const GRACE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(20);
/// Above the highest process id macOS gives.
const PIDS: i32 = 100_000;

/// Inside the sandbox: runs `command` and, when it ends, everything it left running, also what
/// went out of its process group, such as a build daemon. macOS has no process ids of its own for
/// a sandbox; what ends the right processes and no other is the profile, which lets a signal
/// through to this sandbox only. Where it would not, nothing is run.
pub fn supervise(command: &[OsString]) -> io::Result<u8> {
    let driver = std::os::unix::process::parent_id();
    let stop = Arc::new(AtomicBool::new(false));
    let told = stop.clone();
    ctrlc::set_handler(move || told.store(true, Ordering::SeqCst)).map_err(io::Error::other)?;
    let parent = i32::try_from(driver).map_err(io::Error::other)?;
    if !fenced(1) || !fenced(parent) {
        return Err(io::Error::other(
            "this is not a sandbox that keeps signals in, so nothing is started",
        ));
    }
    let (program, args) = command
        .split_first()
        .ok_or_else(|| io::Error::other("no command given"))?;
    let mut started = Command::new(program);
    let home = std::env::var_os("HOME").unwrap_or_default();
    if let Some(options) = node_options(Path::new(&home), &std::env::temp_dir())? {
        started.env(NODE_OPTIONS, options);
    }
    let mut child = started.args(args).spawn()?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        // The driver is gone: as with bubblewrap, what it started goes too.
        let orphan = std::os::unix::process::parent_id() != driver;
        if orphan || stop.load(Ordering::SeqCst) {
            break last_moments(&mut child)?;
        }
        sleep(POLL);
    };
    if fenced(1) {
        sweep();
    }
    let status = match status {
        Some(status) => status,
        None => child.wait()?,
    };
    Ok(u8::try_from(exit_code(status)).unwrap_or(1))
}

const NODE_OPTIONS: &str = "NODE_OPTIONS";

/// `NODE_OPTIONS` that make every Node program find a refused `~/.npmrc` empty, as it is under
/// bubblewrap. `NPM_CONFIG_USERCONFIG` is not enough: Yarn also looks in each folder above the
/// project, which a run's worktree has the home folder among, and fails on a file it sees and may
/// not open. The file itself stays closed.
fn node_options(home: &Path, tmp: &Path) -> io::Result<Option<OsString>> {
    let npmrc = home.join(".npmrc");
    let refused = std::fs::File::open(&npmrc)
        .is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied);
    if !refused {
        return Ok(None);
    }
    let file = tmp.join("empty-npmrc.cjs");
    let path = serde_json::to_string(&npmrc.to_string_lossy()).map_err(io::Error::other)?;
    std::fs::write(&file, EMPTY_NPMRC.replace("NPMRC", &path))?;
    let mut options = std::env::var_os(NODE_OPTIONS).unwrap_or_default();
    if !options.is_empty() {
        options.push(" ");
    }
    options.push(format!("--require {}", quoted(&file)));
    Ok(Some(options))
}

/// Loaded before a Node program's own code.
const EMPTY_NPMRC: &str = r#"'use strict';
const fs = require('fs');
const path = require('path');
const hidden = NPMRC;
const isHidden = (file) => typeof file === 'string' && path.resolve(file) === hidden;
const empty = (options) =>
  (typeof options === 'string' ? options : options && options.encoding) ? '' : Buffer.alloc(0);
const { readFile, readFileSync } = fs;
const later = fs.promises.readFile;
fs.readFile = function (file, ...rest) {
  if (!isHidden(file)) return readFile.call(this, file, ...rest);
  const done = rest.pop();
  process.nextTick(done, null, empty(rest[0]));
};
fs.readFileSync = function (file, options) {
  return isHidden(file) ? empty(options) : readFileSync.call(this, file, options);
};
fs.promises.readFile = async function (file, options) {
  return isHidden(file) ? empty(options) : later.call(this, file, options);
};
require('module').syncBuiltinESMExports();
"#;

fn last_moments(child: &mut Child) -> io::Result<Option<std::process::ExitStatus>> {
    let _ = kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM);
    let since = Instant::now();
    while since.elapsed() < GRACE {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        sleep(POLL);
    }
    Ok(None)
}

/// Whether a signal to `pid`, which is outside, is refused.
fn fenced(pid: i32) -> bool {
    kill(Pid::from_raw(pid), None) == Err(Errno::EPERM)
}

/// Ends every process of this sandbox but this one. The system can't list them from inside, so
/// each id is tried; again until a round finds no new one, since one may start another meanwhile.
/// One that is dead and not yet waited for, anywhere on the machine, takes a signal too: it does
/// nothing, and is no reason to go on.
fn sweep() {
    let me = std::process::id() as i32;
    let mut ended = BTreeSet::new();
    for _ in 0..50 {
        let mut any = false;
        for pid in (2..PIDS).filter(|pid| *pid != me) {
            if kill(Pid::from_raw(pid), Signal::SIGKILL).is_ok() {
                any |= ended.insert(pid);
            }
        }
        if !any {
            return;
        }
    }
}

/// The value `name` has in `env`.
pub(crate) fn value(env: &[(OsString, OsString)], name: &str) -> Option<OsString> {
    let found = env.iter().rev().find(|(n, _)| n == OsStr::new(name));
    found.map(|(_, value)| value.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confine::{Isolation, IsolationKind};

    /// With the real sandbox: what a check may read, write and reach.
    #[test]
    fn a_check_writes_its_own_folders_and_sees_no_sign_in() {
        if !available() {
            eprintln!("skipped a_check_writes_its_own_folders_and_sees_no_sign_in: no macOS");
            return;
        }
        let root =
            std::env::temp_dir().join(format!("factory seat \"belt\" {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in [
            "home/.ssh",
            "home/.claude",
            "home/.gradle/daemon",
            "home/Library/Keychains",
            "wt/.git",
            "shared",
            "layers",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let root = root.canonicalize().unwrap();
        for file in [
            "home/.ssh/id",
            "home/.claude/token",
            "home/Library/Keychains/k",
            "home/.gradle/jar",
            "home/.gradle/daemon/registry",
            "home/notes",
        ] {
            std::fs::write(root.join(file), "found\n").unwrap();
        }
        let gradle = root.join("home/.gradle");
        let confinement = Confinement {
            isolation: Isolation {
                kind: IsolationKind::Seatbelt,
                writable: vec![root.join("shared")],
                caches: vec![gradle.clone()],
                private: vec![gradle.join("daemon")],
                ..Isolation::default()
            },
            ..Confinement::default()
        };
        let lent = Lent::make(&confinement, &root.join("layers")).unwrap();
        let worktree = root.join("wt");
        let process = Process {
            worktree: &worktree,
            worker: None,
        };
        let home = root.join("home");
        let rules = profile(&confinement, &process, &lent, None, Some(&home));
        let script = r#"r() { cat "$1" >/dev/null 2>&1 && echo "read $1" || echo "no read $1"; }
w() { (: >> "$1") 2>/dev/null && echo "write $1" || echo "no write $1"; }
cd "$1"; r home/.ssh/id; r home/.claude/token; r home/Library/Keychains/k; r home/notes; r home/.gradle/jar
r home/.gradle/daemon/registry; r layers/0/jar; r layers/0/daemon/registry
w home/notes; w home/.gradle/jar; w wt/a; w wt/.git/config; w wt/.claude/x; w shared/a; w layers/0/jar; w "$TMPDIR/a"
ln home/notes wt/link 2>/dev/null && echo linked
kill -0 1 2>/dev/null && echo signalled
kill -0 "$2" 2>/dev/null && echo signalled
/bin/launchctl list >/dev/null 2>&1 && echo launchd
echo done
"#;
        let seen = Command::new(SANDBOX)
            .arg("-p")
            .arg(&rules)
            .args(["/bin/sh", "-c", script, "sh"])
            .arg(&root)
            .arg(std::process::id().to_string())
            .env("TMPDIR", &lent.tmp)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&seen.stdout).replace(lent.tmp.to_str().unwrap(), "TMP");
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            [
                "no read home/.ssh/id",
                "no read home/.claude/token",
                "no read home/Library/Keychains/k",
                "read home/notes",
                "read home/.gradle/jar",
                "no read home/.gradle/daemon/registry",
                "read layers/0/jar",
                "no read layers/0/daemon/registry",
                "no write home/notes",
                "no write home/.gradle/jar",
                "write wt/a",
                "no write wt/.git/config",
                "no write wt/.claude/x",
                "write shared/a",
                "write layers/0/jar",
                "write TMP/a",
                "done",
            ],
            "{}",
            String::from_utf8_lossy(&seen.stderr)
        );
        let tmp = lent.tmp.clone();
        drop(lent);
        assert!(!tmp.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_closed_network_leaves_localhost_and_the_way_out() {
        let lent = Lent {
            tmp: "/t/none".into(),
            caches: vec![("/h/.gradle".into(), "/l/0".into())],
        };
        let process = Process {
            worktree: Path::new("/w"),
            worker: None,
        };
        let of = |socket| profile(&Confinement::default(), &process, &lent, socket, None);
        let closed = of(Some(Path::new("/n/s")));
        assert!(
            closed.contains("(remote ip \"localhost:*\")") && closed.contains("(subpath \"/n\")")
        );
        assert!(!closed.contains("(remote ip \"*:*\")") && !closed.contains("mDNSResponder"));
        assert!(of(None).contains("(remote ip \"*:*\")"));

        let given = |name: &str| (name == "JAVA_TOOL_OPTIONS").then(|| "-Xmx1g".into());
        let env = variables(&lent, true, &given);
        assert_eq!(value(&env, "GRADLE_USER_HOME"), Some("/l/0".into()));
        assert_eq!(
            value(&env, "JAVA_TOOL_OPTIONS"),
            Some("-Xmx1g -Djava.io.tmpdir=/t/none -Djava.net.preferIPv4Stack=true".into())
        );
    }

    #[test]
    fn a_cache_no_build_can_be_pointed_at_is_known() {
        assert_eq!(
            cache_variable(Path::new("/h/.gradle")),
            Some("GRADLE_USER_HOME")
        );
        assert_eq!(
            cache_variable(Path::new("/h/.m2/repository")),
            Some("MAVEN_OPTS")
        );
        assert_eq!(cache_variable(Path::new("/h/cache")), None);
    }

    #[test]
    fn a_node_program_finds_a_closed_npmrc_empty() {
        use std::os::unix::fs::PermissionsExt;
        let home = std::env::temp_dir().join(format!("factory npmrc {}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let home = home.canonicalize().unwrap();
        assert_eq!(node_options(&home, &home).unwrap(), None, "no such file");
        let npmrc = home.join(".npmrc");
        std::fs::write(&npmrc, "secret").unwrap();
        assert_eq!(node_options(&home, &home).unwrap(), None, "not closed");
        std::fs::write(home.join("other"), "other").unwrap();
        std::fs::set_permissions(&npmrc, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&npmrc).is_ok() {
            eprintln!("skipped a_node_program_finds_a_closed_npmrc_empty: root reads everything");
            return;
        }
        let options = node_options(&home, &home).unwrap().unwrap();
        // Yarn's way, npm's way, and a file that is not hidden.
        let script = "const fs = require('fs'); fs.readFile('.npmrc', 'utf8', (e, a) => console.log(`${e}|${a}|${fs.readFileSync('.npmrc', 'utf8')}|${fs.readFileSync('other', 'utf8')}`))";
        let node = Command::new("node")
            .args(["-e", script])
            .current_dir(&home)
            .env(NODE_OPTIONS, &options)
            .output();
        match node {
            Ok(said) => assert_eq!(
                String::from_utf8_lossy(&said.stdout),
                "null|||other\n",
                "{}",
                String::from_utf8_lossy(&said.stderr)
            ),
            Err(_) => eprintln!("skipped a_node_program_finds_a_closed_npmrc_empty: no node"),
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
}
