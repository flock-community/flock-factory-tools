//! Process groups. Every worker and `run` check runs in a group of its own, so ending the group
//! ends whatever it started, and a terminal's Ctrl-C reaches the driver only.

use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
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
pub(crate) fn spawn_group(command: &mut Command) -> io::Result<Child> {
    unlocated(command).process_group(0).spawn()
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
/// was reached.
pub(crate) fn finish(
    child: &mut Child,
    limit: Duration,
    interrupt: Option<Duration>,
) -> io::Result<(ExitStatus, bool)> {
    let mut status = wait(child, limit)?;
    let timed_out = status.is_none();
    if let Some(grace) = interrupt.filter(|_| timed_out) {
        signal(child.id(), "INT", false)?;
        status = wait(child, grace)?;
    }
    end_group(child.id(), Some(child))?;
    let status = match status {
        Some(status) => status,
        None => child.wait()?,
    };
    Ok((status, timed_out))
}

fn wait(child: &mut Child, limit: Duration) -> io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let left = limit.saturating_sub(started.elapsed());
        if left.is_zero() {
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
