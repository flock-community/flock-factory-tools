//! What every `factory` command-line test needs to leave nothing behind: its directories under
//! cargo's own temp dir, and no process it started still running, also when it fails.

#![allow(dead_code)]

use std::fs;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// How long a driver gets after Ctrl-C to end its workers before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(10);

/// An empty directory `<prefix>-<name>-…` under cargo's temp dir for this target, canonical.
/// Its git repositories need `GIT_CEILING_DIRECTORIES` set to it: `target/` is inside the
/// tools' own checkout.
pub fn temp_root(prefix: &str, name: &str) -> PathBuf {
    temp_root_in(Path::new(env!("CARGO_TARGET_TMPDIR")), prefix, name)
}

/// As `temp_root`, under the system's temp dir: a confined process gets a private `/tmp`,
/// and a repository under it must still be seen.
pub fn system_temp_root(prefix: &str, name: &str) -> PathBuf {
    temp_root_in(&std::env::temp_dir(), prefix, name)
}

fn temp_root_in(base: &Path, prefix: &str, name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let root = base.join(format!(
        "{prefix}-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root.canonicalize().unwrap()
}

/// Ends what a test under `root` may have left running: every worker a driver recorded in a
/// `pid` file, with its group, and every process a scripted worker recorded in a `*.pid` file
/// at the root. Then removes `root`, unless the test failed: its files are for looking at.
pub fn clean_up(root: &Path) {
    let mut pids = Vec::new();
    if let Ok(runs) = fs::read_dir(root.join("product/.factory/runs")) {
        for run in runs.flatten() {
            let Ok(workers) = fs::read_dir(run.path().join("workers")) else {
                continue;
            };
            for worker in workers.flatten() {
                let pid = fs::read_to_string(worker.path().join("pid"))
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                    .and_then(|held| held["pid"].as_u64());
                pids.extend(pid.map(|pid| (pid as u32, true)));
            }
        }
    }
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "pid") {
                let pid = fs::read_to_string(&path)
                    .ok()
                    .and_then(|t| t.trim().parse().ok());
                pids.extend(pid.map(|pid| (pid, false)));
            }
        }
    }
    for (pid, group) in pids {
        // A pid may have been taken by another process since: only what the tests start.
        if ours(pid) {
            kill("KILL", pid, group);
        }
    }
    if !std::thread::panicking() {
        let _ = fs::remove_dir_all(root);
    }
}

/// A scripted worker, the fake `claude` or a `sleep` one of them started.
fn ours(pid: u32) -> bool {
    let output = Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .output();
    let Ok(output) = output else { return false };
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    name.starts_with("factory-test") || name == "claude" || name == "sleep"
}

fn kill(signal: &str, pid: u32, group: bool) {
    let mut targets = vec![pid.to_string()];
    if group {
        targets.push(format!("-{pid}"));
    }
    for target in targets {
        let _ = Command::new("kill")
            .args(["-s", signal, "--", &target])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// A `factory` process a test started. Dropped while it still runs, it gets Ctrl-C, so a driver
/// ends its workers, and is killed if it hasn't ended after [`STOP_GRACE`].
pub struct Spawned(pub Child);

impl Deref for Spawned {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl DerefMut for Spawned {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for Spawned {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(None)) {
            return;
        }
        kill("INT", self.0.id(), false);
        let since = Instant::now();
        while since.elapsed() < STOP_GRACE {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return;
            }
            sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A directory under cargo's temp dir for this target, removed when dropped unless the test
/// failed: its files are for looking at.
pub struct Scratch(pub PathBuf);

impl Scratch {
    /// `<prefix>-<name>-…`, created empty.
    pub fn new(prefix: &str, name: &str) -> Scratch {
        Scratch(temp_root(prefix, name))
    }
}

impl Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// The suite runs on machines with and without bubblewrap, so a run or eval it starts is
/// unconfined unless the test names a kind itself: `--isolation none` is added to `run start`,
/// `queue run` and `eval`.
pub fn unconfined<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut args = args.to_vec();
    let starts = args.starts_with(&["run", "start"])
        || args.starts_with(&["queue", "run"])
        || args.first() == Some(&"eval");
    if starts && !args.contains(&"--isolation") {
        args.extend(["--isolation", "none"]);
    }
    args
}
