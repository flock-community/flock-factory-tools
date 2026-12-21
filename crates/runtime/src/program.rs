//! The seams that run programs: `run` checks through `sh`, and workers through a launcher
//! program (DESIGN §3, stepping rule 1).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::confine::{Confinement, Outbox, Process, Worker, spawn_confined};
use crate::process::{Interrupt, exit_code, finish};
use crate::seam::{
    CommandRequest, CommandResult, Commands, LaunchRequest, LaunchResult, Launcher, Processes,
    PsProcesses, SeamResult,
};

/// A worker's time limit until the profile has a key for it.
pub const WORKER_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// A `run` check's time limit when it sets none.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// How long a worker past its time limit gets, after SIGINT, to print its result.
pub const INTERRUPT_GRACE: Duration = Duration::from_secs(5);

/// Exit code for a worker program that could not be started, as a shell reports it.
const NOT_STARTED: i32 = 127;

fn read_all(mut reader: impl Read + Send + 'static) -> JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).map(|_| bytes)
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
    let mut child = spawn_confined(command, stdio, confinement, &process)?;
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), request.input.clone()) {
        // A writer of its own: a program that never reads stdin must still time out.
        thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
    }
    let reading = read_all(reader);
    let printed = child.stdout.take().map(read_all);
    let (status, timed_out) = finish(&mut child, limit, None)?;
    let stdout = match printed {
        Some(printed) => String::from_utf8_lossy(&joined(printed)?).into_owned(),
        None => String::new(),
    };
    let mut output = String::from_utf8_lossy(&joined(reading)?).into_owned();
    if timed_out {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&format!(
            "timed out after {} s; its process group was ended\n",
            limit.as_secs()
        ));
    }
    Ok(CommandResult {
        passed: !timed_out && status.success(),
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
    /// Everything it printed on stdout.
    pub stdout: Vec<u8>,
    /// What it printed on stderr in this launch; all of it is also in `stderr.log`.
    pub stderr: String,
}

/// Runs one worker process for `request` to its end: in the worktree, in a process group of
/// its own, with `input` on stdin and its stderr appended to `stderr.log` in the worker's
/// directory. While it runs, the request's `pid` file names it. Past `limit` it gets SIGINT,
/// [`INTERRUPT_GRACE`] to print a result, and then its tree is ended. Every launcher that
/// starts a process goes through here, so `resume` and Ctrl-C find every worker the same way,
/// and every worker is in its run's `confinement`, with the names in `pass` from the driver's
/// environment besides the base.
pub fn run_worker(
    mut command: Command,
    request: &LaunchRequest,
    input: Vec<u8>,
    limit: Duration,
    confinement: &Confinement,
    pass: &[String],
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
        worker: Some(Worker { pass, outbox }),
    };
    let stdio = (Stdio::piped(), Stdio::piped(), stderr.into());
    let mut child = spawn_confined(command, stdio, confinement, &process)?;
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
    let reading = read_all(stdout);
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
    let ended = finish(&mut child, limit, Some(interrupt));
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
        stdout,
        stderr,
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
        result(ran.exit_code, ran.timed_out, &fields, self.command_line())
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
