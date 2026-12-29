//! Process groups and trees. Every worker and `run` check runs in a group of its own, so a
//! terminal's Ctrl-C reaches the driver only. Ending a worker ends its whole tree: Claude Code
//! runs shell commands in process groups of their own, which ending the worker's group misses.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// How long a group gets between TERM and KILL.
const GRACE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(20);

/// Repository-locating variables an outer git (a hook, say) may have set. Git, workers and
/// checks must find the repository from their own directory.
const LOCATING: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_NAMESPACE",
];

pub(crate) fn unlocated(command: &mut Command) -> &mut Command {
    for variable in LOCATING {
        command.env_remove(variable);
    }
    command
}

/// Starts the command as the leader of a new process group: the group id is its pid.
pub fn spawn_group(command: &mut Command) -> io::Result<Child> {
    unlocated(command).process_group(0).spawn()
}

/// The program this process runs, to start it again. A queue runs for days, and an update moves a new
/// program over the one it was started from: Linux then names the old one, which is gone. What is
/// in its place is the one to start.
pub fn this_program() -> io::Result<PathBuf> {
    let program = std::env::current_exe()?;
    if !program.exists()
        && let Some(path) = program.as_os_str().as_bytes().strip_suffix(b" (deleted)")
    {
        return Ok(PathBuf::from(OsStr::from_bytes(path)));
    }
    Ok(program)
}

/// The exit code, with a signal `n` as `128 + n`, as a shell reports it: SIGTERM is 143.
pub(crate) fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(-1)
}

/// Waits for the child until `limit` has passed, then ends its group. With `interrupt`, the
/// child first gets SIGINT and that long to exit by itself: Claude Code then still prints its
/// result. A child that exits in time has its group ended too: what it left running would
/// outlive the stage, and hold its output pipe open. Returns the status and whether the limit
/// was reached. Once `stop` is set the child is ended as at its limit.
pub(crate) fn finish(
    child: &mut Child,
    limit: Duration,
    interrupt: Option<Interrupt>,
    stop: Option<&AtomicBool>,
) -> io::Result<(ExitStatus, bool)> {
    let mut status = wait(child, limit, stop)?;
    let ended_early = status.is_none();
    let timed_out = ended_early && !stop.is_some_and(|stop| stop.load(Ordering::SeqCst));
    // While the child lives: once it is gone, what it started belongs to init.
    let tree = if ended_early {
        descendants(child.id())?
    } else {
        Vec::new()
    };
    if let Some(interrupt) = interrupt.filter(|_| ended_early) {
        for pid in at_depth(child.id(), interrupt.wrappers)? {
            signal(pid, "INT", false)?;
        }
        status = wait(child, interrupt.grace, None)?;
    }
    end_group(child.id(), Some(child))?;
    end_processes(&tree)?;
    let status = match status {
        Some(status) => status,
        None => child.wait()?,
    };
    Ok((status, timed_out))
}

fn wait(
    child: &mut Child,
    limit: Duration,
    stop: Option<&AtomicBool>,
) -> io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let left = limit.saturating_sub(started.elapsed());
        if left.is_zero() || stop.is_some_and(|stop| stop.load(Ordering::SeqCst)) {
            return Ok(None);
        }
        sleep(POLL.min(left));
    }
}

/// Ends a process group: TERM, and KILL for what is still alive after a grace period. The
/// group's leader, when it is our child, is reaped meanwhile.
pub(crate) fn end_group(group: u32, mut leader: Option<&mut Child>) -> io::Result<()> {
    if !signal(group, "TERM", true)? {
        return Ok(());
    }
    let deadline = Instant::now() + GRACE;
    loop {
        if let Some(child) = leader.as_deref_mut() {
            child.try_wait()?;
        }
        if !group_alive(group)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
        sleep(POLL);
    }
    signal(group, "KILL", true)?;
    if let Some(child) = leader {
        child.wait()?;
    }
    Ok(())
}

/// Ends a worker the runtime didn't start in this process, or no longer waits for: its
/// descendants are collected first, then its group is ended, then every descendant that is
/// still alive, with the group it leads.
pub(crate) fn end_tree(root: u32) -> io::Result<()> {
    let tree = descendants(root)?;
    end_group(root, None)?;
    end_processes(&tree)
}

/// Every process below `root`, as `ps` shows their parents now, with whether each leads its
/// own process group.
/// Who gets SIGINT at a time limit, and how long it then has to print its result.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Interrupt {
    pub grace: Duration,
    /// Processes between the child and the program: bubblewrap does not pass a signal on
    /// and dies of it, which would take the program with it before it prints a result.
    pub wrappers: usize,
}

/// Every process as pid, parent pid and group id.
fn process_table() -> io::Result<Vec<(u32, u32, u32)>> {
    let output = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,pgid="])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().map(|f| f.parse::<u32>().ok());
            Some((fields.next()??, fields.next()??, fields.next()??))
        })
        .collect())
}

/// The processes `depth` generations below `root`; `root` itself at 0.
fn at_depth(root: u32, depth: usize) -> io::Result<Vec<u32>> {
    let mut level = vec![root];
    if depth == 0 {
        return Ok(level);
    }
    let table = process_table()?;
    for _ in 0..depth {
        level = table
            .iter()
            .filter(|(_, ppid, _)| level.contains(ppid))
            .map(|(pid, _, _)| *pid)
            .collect();
    }
    Ok(level)
}

fn descendants(root: u32) -> io::Result<Vec<(u32, bool)>> {
    let table = process_table()?;
    let mut found: Vec<(u32, bool)> = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for &(pid, ppid, pgid) in &table {
            if ppid == parent && pid != root && !found.iter().any(|(seen, _)| *seen == pid) {
                found.push((pid, pgid == pid));
                parents.push(pid);
            }
        }
    }
    Ok(found)
}

/// TERM to each process and to the group of each that leads one, KILL to what is still alive
/// after the grace period.
fn end_processes(tree: &[(u32, bool)]) -> io::Result<()> {
    if tree.is_empty() {
        return Ok(());
    }
    for &(pid, leads) in tree {
        if leads {
            signal(pid, "TERM", true)?;
        }
        signal(pid, "TERM", false)?;
    }
    let deadline = Instant::now() + GRACE;
    loop {
        let mut alive = false;
        for &(pid, _) in tree {
            alive |= process_alive(pid)?;
        }
        if !alive {
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
        sleep(POLL);
    }
    for &(pid, leads) in tree {
        if leads {
            signal(pid, "KILL", true)?;
        }
        signal(pid, "KILL", false)?;
    }
    Ok(())
}

fn process_alive(pid: u32) -> io::Result<bool> {
    let output = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()?;
    let stat = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(!stat.is_empty() && !stat.starts_with('Z'))
}

/// Ctrl-C for one process. False when it is gone.
pub fn interrupt(pid: u32) -> io::Result<bool> {
    signal(pid, "INT", false)
}

/// Signals a whole group, or one process, with the `kill` program: std signals only its own
/// children, and only with KILL. False when no such process is there.
fn signal(pid: u32, signal: &str, group: bool) -> io::Result<bool> {
    let target = if group {
        format!("-{pid}")
    } else {
        pid.to_string()
    };
    let status = Command::new("kill")
        .args(["-s", signal, "--", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    Ok(status.success())
}

/// Whether a process of the group still runs. A zombie doesn't: its parent may be gone, and
/// not every init reaps.
pub(crate) fn group_alive(group: u32) -> io::Result<bool> {
    let output = Command::new("ps")
        .args(["-A", "-o", "pgid=,stat="])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()?;
    Ok(String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.next().and_then(|pgid| pgid.parse::<u32>().ok()) == Some(group)
            && fields.next().is_some_and(|stat| !stat.starts_with('Z'))
    }))
}
