//! The seams that run programs: `run` checks through `sh`, and workers through a launcher
//! program (DESIGN §3, stepping rule 1).

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::confine::{Confinement, Outbox, Process, Worker, spawn_confined};
use crate::machine::INTERRUPTED;
use crate::process::{Interrupt, exit_code, finish};
use crate::seam::{
    CommandRequest, CommandResult, Commands, Denial, LaunchRequest, LaunchResult, Launcher,
    Processes, PsProcesses, SeamResult,
};

/// A worker's time limit until the profile has a key for it.
pub const WORKER_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// A `run` check's time limit when it sets none.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// How much a worker and what it starts give way to the rest of the machine.
const BEHIND: i32 = 10;

/// A check has time limits of its own tests, which a build that a worker runs beside it must not
/// break. An extra: without it the worker still works.
fn behind_checks(pid: u32) {
    let pid = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw);
    if let Some(pid) = pid {
        let _ = rustix::process::setpriority_process(Some(pid), BEHIND);
    }
}

/// How long a worker past its time limit gets, after SIGINT, to print its result.
pub const INTERRUPT_GRACE: Duration = Duration::from_secs(5);

/// What a [`Denial`] of a host names as its tool.
pub const NETWORK: &str = "network";

/// Exit code for a worker program that could not be started, as a shell reports it.
const NOT_STARTED: i32 = 127;

/// What is kept of a program's output: its first and its last bytes. All of it is read, so the
/// program never blocks, but one that prints without end can't fill the memory or the disk.
#[derive(Clone, Copy)]
struct Keep {
    first: usize,
    last: usize,
}

/// A check's log, for people: how it began and, above all, how it ended.
const LOG: Keep = Keep {
    first: 64 * 1024,
    last: 1024 * 1024,
};
/// A result read as one JSON document. Past this it is cut, and then refused as no JSON: never
/// taken in part.
const RESULT: Keep = Keep {
    first: 32 * 1024 * 1024,
    last: 0,
};

fn read_all(mut reader: impl Read + Send + 'static, keep: Keep) -> JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        reader
            .by_ref()
            .take(keep.first as u64)
            .read_to_end(&mut kept)?;
        let mut end: VecDeque<u8> = VecDeque::new();
        let mut dropped = 0;
        let mut block = vec![0; 64 * 1024];
        loop {
            let read = match reader.read(&mut block) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            end.extend(&block[..read]);
            let over = end.len().saturating_sub(keep.last);
            end.drain(..over);
            dropped += over;
        }
        if dropped > 0 {
            kept.extend(format!("\n[factory: {dropped} bytes of output left out]\n").bytes());
        }
        kept.extend(end);
        Ok(kept)
    })
}

/// Looks at each line a worker prints, while it works; `true` stops the worker.
pub type Watch = Box<dyn FnMut(&[u8]) -> bool + Send>;

/// Reads to the end, showing `watch` every line; keeps the last one that says something.
fn read_lines(
    reader: impl Read + Send + 'static,
    mut watch: Watch,
    stop: Arc<AtomicBool>,
) -> JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let (mut line, mut last) = (Vec::new(), Vec::new());
        // A line past the limit comes in pieces, none of them a result.
        let limit = RESULT.first as u64;
        while reader.by_ref().take(limit).read_until(b'\n', &mut line)? > 0 {
            if !line.trim_ascii().is_empty() {
                if watch(&line) {
                    stop.store(true, Ordering::SeqCst);
                }
                std::mem::swap(&mut last, &mut line);
            }
            line.clear();
        }
        Ok(last)
    })
}

fn joined(reading: JoinHandle<io::Result<Vec<u8>>>) -> io::Result<Vec<u8>> {
    reading
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("the output reader panicked")))
}

/// `run` checks and analysers: `sh -c <command>` in the worktree, unconfined: the doctor's, and
/// a run's from before runs had a confinement.
pub struct ShellCommands;

impl Commands for ShellCommands {
    fn run(&self, request: &CommandRequest) -> SeamResult<CommandResult> {
        run_check(request, &Confinement::default())
    }
}

/// `run` checks and analysers in a run's confinement (DESIGN §8).
pub struct ConfinedCommands(pub Confinement);

impl Commands for ConfinedCommands {
    fn run(&self, request: &CommandRequest) -> SeamResult<CommandResult> {
        run_check(request, &self.0)
    }
}

/// Runs one `run` check or analyser to its end or its timeout, in `confinement`. A check's
/// stdout and stderr come together, in the order printed.
pub fn run_check(request: &CommandRequest, confinement: &Confinement) -> SeamResult<CommandResult> {
    let limit = request.timeout.map_or(CHECK_TIMEOUT, Duration::from_secs);
    let (reader, writer) = io::pipe()?;
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(&request.command)
        .envs(request.env.iter().map(|(name, value)| (name, value)))
        .current_dir(&request.worktree);
    let process = Process {
        worktree: &request.worktree,
        worker: None,
    };
    let stdio = match &request.input {
        Some(_) => (Stdio::piped(), Stdio::piped(), writer.into()),
        None => (Stdio::null(), writer.try_clone()?.into(), writer.into()),
    };
    let mut started = spawn_confined(command, stdio, confinement, &process)?;
    let child = &mut started.child;
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), request.input.clone()) {
        // A writer of its own: a program that never reads stdin must still time out.
        thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
    }
    let reading = read_all(reader, LOG);
    let printed = child.stdout.take().map(|out| read_all(out, RESULT));
    let (status, timed_out) = finish(child, limit, None, None)?;
    let stdout = match printed {
        Some(printed) => String::from_utf8_lossy(&joined(printed)?).into_owned(),
        None => String::new(),
    };
    let mut output = String::from_utf8_lossy(&joined(reading)?).into_owned();
    let mut add = |line: String| {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&line);
    };
    let refused = started.refused();
    if !refused.is_empty() {
        add(format!(
            "[factory: the networkPolicy refused {}]\n",
            refused.join(", ")
        ));
    }
    if timed_out {
        add(format!(
            "timed out after {} s; its process group was ended\n",
            limit.as_secs()
        ));
    }
    Ok(CommandResult {
        passed: !timed_out && status.success(),
        interrupted: !timed_out && exit_code(status) == INTERRUPTED,
        output,
        stdout,
    })
}

/// How a worker process ended, for a launcher to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerRun {
    /// The exit code, a signal `n` as `128 + n`.
    pub exit_code: i32,
    /// It ran past its time limit and was stopped.
    pub timed_out: bool,
    /// Its [`Watch`] stopped it.
    pub stopped: bool,
    /// Everything it printed on stdout; only the last line of it when a [`Watch`] looked on.
    pub stdout: Vec<u8>,
    /// What it printed on stderr in this launch; all of it is also in `stderr.log`.
    pub stderr: String,
    /// The hosts its factory's `networkPolicy` refused it, one denial each.
    pub refused: Vec<Denial>,
}

/// Runs one worker process for `request` to its end: in the worktree, in a process group of
/// its own, with `input` on stdin and its stderr appended to `stderr.log` in the worker's
/// directory. While it runs, the request's `pid` file names it. Past `limit` it gets SIGINT,
/// [`INTERRUPT_GRACE`] to print a result, and then its tree is ended. Every launcher that
/// starts a process goes through here, so `resume` and Ctrl-C find every worker the same way,
/// and every worker is in its run's `confinement`, with the names in `pass` from the driver's
/// environment besides the base, and may reach `network`'s hosts only. A `watch` sees each line
/// it prints and may stop it, as at its limit.
#[allow(clippy::too_many_arguments)]
pub fn run_worker(
    mut command: Command,
    request: &LaunchRequest,
    input: Vec<u8>,
    limit: Duration,
    confinement: &Confinement,
    pass: &[String],
    network: Option<&[String]>,
    watch: Option<Watch>,
) -> io::Result<WorkerRun> {
    fs::create_dir_all(&request.dir)?;
    let log = request.dir.join("stderr.log");
    let stderr = OpenOptions::new().append(true).create(true).open(&log)?;
    let before = stderr.metadata()?.len();
    command.current_dir(&request.worktree);
    let outbox = request.outbox.as_deref().map(|dir| Outbox {
        dir,
        stage: request.stage.as_deref().unwrap_or_default(),
        round: request.round,
    });
    let process = Process {
        worktree: &request.worktree,
        worker: Some(Worker {
            pass,
            outbox,
            network,
        }),
    };
    let stdio = (Stdio::piped(), Stdio::piped(), stderr.into());
    let mut started = spawn_confined(command, stdio, confinement, &process)?;
    let child = &mut started.child;
    behind_checks(child.id());
    let pid_file = request.pid_file();
    // At once, so a worker's first `factory review append` finds it; `ps` comes after.
    let _ = write_whole(&pid_file, &json!({ "pid": child.id() }).to_string());
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("no stdout"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A writer of its own: a program that never reads stdin must still time out.
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let stop = Arc::new(AtomicBool::new(false));
    let reading = match watch {
        Some(watch) => read_lines(stdout, watch, stop.clone()),
        None => read_all(stdout, RESULT),
    };
    // Without a start time the pid can't be told from a later process with the same id.
    if let Ok(Some(started)) = PsProcesses.start_time(child.id()) {
        let _ = write_whole(
            &pid_file,
            &json!({ "pid": child.id(), "started": started }).to_string(),
        );
    }
    let interrupt = Interrupt {
        grace: INTERRUPT_GRACE,
        wrappers: confinement.isolation.kind.wrappers(),
    };
    let ended = finish(child, limit, Some(interrupt), Some(&stop));
    let _ = fs::remove_file(&pid_file);
    let (status, timed_out) = ended?;
    let stdout = joined(reading).unwrap_or_default();
    let stderr = fs::read(&log)
        .map(|bytes| {
            let from = usize::try_from(before).unwrap_or(0).min(bytes.len());
            String::from_utf8_lossy(&bytes[from..]).into_owned()
        })
        .unwrap_or_default();
    Ok(WorkerRun {
        exit_code: exit_code(status),
        timed_out,
        stopped: stop.load(Ordering::SeqCst),
        stdout,
        stderr,
        refused: started
            .refused()
            .iter()
            .map(|host| Denial::new(NETWORK, &json!({ "host": host })))
            .collect(),
    })
}

/// Records in `stderr.log` why a worker didn't start, and reports it as a shell would.
pub fn not_started(request: &LaunchRequest, command_line: &str, error: &str) -> LaunchResult {
    let _ = append_line(
        &request.dir.join("stderr.log"),
        &format!("factory: cannot start {command_line}: {error}"),
    );
    LaunchResult {
        exit_code: NOT_STARTED,
        is_error: true,
        command_line: Some(command_line.to_string()),
        error: Some(error.to_string()),
        ..LaunchResult::default()
    }
}

/// Starts each worker as a program, in the worktree and in a process group of its own.
///
/// The program gets the [`LaunchRequest`] as JSON on stdin and prints one JSON object on
/// stdout with any of `is_error`, `structured_output`, `session_id`, `cost_usd` and `turns`;
/// its exit code is the worker's. Its stderr is appended to `stderr.log` in the worker's
/// directory.
pub struct ProgramLauncher {
    program: PathBuf,
    limit: Duration,
    confinement: Confinement,
}

impl ProgramLauncher {
    /// A launcher for `program`, whose workers get `limit` each.
    pub fn new(program: impl Into<PathBuf>, limit: Duration) -> ProgramLauncher {
        ProgramLauncher {
            program: program.into(),
            limit,
            confinement: Confinement::default(),
        }
    }

    /// Its workers start in `confinement`, the run's.
    pub fn with_confinement(mut self, confinement: Confinement) -> ProgramLauncher {
        self.confinement = confinement;
        self
    }

    fn command_line(&self) -> String {
        self.program.display().to_string()
    }
}

impl Launcher for ProgramLauncher {
    fn launch(&self, request: &LaunchRequest) -> LaunchResult {
        let input = match serde_json::to_vec(request) {
            Ok(input) => input,
            Err(error) => return not_started(request, &self.command_line(), &error.to_string()),
        };
        let ran = match run_worker(
            Command::new(&self.program),
            request,
            input,
            self.limit,
            &self.confinement,
            &[],
            self.confinement.network.as_deref(),
            None,
        ) {
            Ok(ran) => ran,
            Err(error) => return not_started(request, &self.command_line(), &error.to_string()),
        };
        let fields = serde_json::from_slice::<Value>(&ran.stdout)
            .ok()
            .and_then(|value| match value {
                Value::Object(fields) => Some(fields),
                _ => None,
            })
            .unwrap_or_default();
        let mut result = result(ran.exit_code, ran.timed_out, &fields, self.command_line());
        result.denials.extend(ran.refused);
        result
    }
}

/// Reads the program's fields leniently: one of the wrong type counts as not given.
fn result(
    exit_code: i32,
    timed_out: bool,
    fields: &Map<String, Value>,
    line: String,
) -> LaunchResult {
    LaunchResult {
        exit_code,
        is_error: fields
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        structured_output: fields
            .get("structured_output")
            .filter(|output| !output.is_null())
            .cloned(),
        session_id: fields
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        cost_usd: fields.get("cost_usd").and_then(Value::as_f64),
        turns: fields.get("turns").and_then(Value::as_u64),
        timed_out,
        command_line: Some(line),
        ..LaunchResult::default()
    }
}

/// Writes a file whole or not at all, so `resume` never reads half a pid.
fn write_whole(path: &Path, text: &str) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    fs::write(&temp, text)?;
    fs::rename(&temp, path)
}

fn append_line(path: &Path, line: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file: File = OpenOptions::new().append(true).create(true).open(path)?;
    writeln!(file, "{line}")
}

#[cfg(test)]
mod output_tests {
    use super::*;

    fn check(command: &str) -> CommandResult {
        let request = CommandRequest {
            command: command.to_string(),
            worktree: std::env::temp_dir(),
            ..CommandRequest::default()
        };
        run_check(&request, &Confinement::default()).unwrap()
    }

    #[test]
    fn a_check_that_prints_without_measure_keeps_its_start_and_its_end() {
        let result = check("echo the start; yes noise | head -c 60000000; echo the cause; exit 1");
        assert!(!result.passed);
        assert!(result.output.starts_with("the start\nnoise\n"));
        assert!(result.output.ends_with("the cause\n"));
        assert!(result.output.len() < 1_200_000, "{}", result.output.len());
        assert!(result.output.contains("bytes of output left out]\n"));
    }

    #[test]
    fn an_ordinary_output_is_kept_whole() {
        let result = check("seq 1 30000");
        let whole: String = (1..=30000).map(|n| format!("{n}\n")).collect();
        assert_eq!(result.output, whole);
    }

    #[test]
    fn a_check_ended_by_a_signal_is_interrupted_and_one_out_of_time_is_not() {
        let ended = check("kill -TERM $$; sleep 5");
        assert!(ended.interrupted && !ended.passed);
        assert!(!check("exit 1").interrupted);
        let request = CommandRequest {
            command: "sleep 30".to_string(),
            timeout: Some(1),
            worktree: std::env::temp_dir(),
            ..CommandRequest::default()
        };
        let late = run_check(&request, &Confinement::default()).unwrap();
        assert!(!late.interrupted && !late.passed);
    }
}
