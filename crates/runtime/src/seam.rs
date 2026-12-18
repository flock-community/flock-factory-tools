//! The seams: every effect the driver has on the world outside the run directory.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

/// Why a seam could not do its work. The driver stops and returns it; nothing is retried.
pub type SeamError = Box<dyn std::error::Error + Send + Sync>;

/// What a seam returns.
pub type SeamResult<T> = Result<T, SeamError>;

/// Runs one worker to its end. Parallel stages call it from several threads at once.
pub trait Launcher: Send + Sync {
    /// Blocks until the worker has exited. A worker that can't be started is reported as a
    /// non-zero exit code; one killed by SIGTERM as 143.
    fn launch(&self, request: &LaunchRequest) -> LaunchResult;
}

/// What a launch is for.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Purpose {
    /// A stage's worker; it ends with `{ "status": … }`.
    Stage,
    /// The foreman chooses an edge; it ends with `{ "choice": "<stage>" }`.
    Choice {
        /// The only targets the runtime accepts.
        eligible: Vec<String>,
        /// 1 to 3.
        attempt: u32,
    },
}

/// One worker to run.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    /// A stage's worker, or the foreman's choice.
    pub purpose: Purpose,
    /// The stage; for a choice, the stage whose edges are chosen among, `None` at the run's
    /// start.
    pub stage: Option<String>,
    /// The worker's name in the factory.
    pub worker: String,
    /// The stage's round.
    pub round: u64,
    /// The input the runtime assembled, for the worker's stdin.
    pub input: String,
    /// `workers/<stage>-<n>/`: holds the input, gets the result, and is the launcher's for its
    /// own files.
    pub dir: PathBuf,
    /// The run's worktree, where the worker runs.
    pub worktree: PathBuf,
    /// The session id to run under. With `resume`, the session to go on with.
    pub session: String,
    /// After a question gate: go on with that session and these answers.
    pub resume: Option<Resume>,
}

impl LaunchRequest {
    /// Where the launcher records the worker's process as soon as it has started it:
    /// `{"pid": …, "started": …}`, the form of the run's `lock`, with the start time as
    /// [`Processes::start_time`] reads it. The driver may be gone before the worker is; this
    /// file is how `resume` can find a worker that was left behind. One worker runs per
    /// directory at a time, so a later launch overwrites it.
    pub fn pid_file(&self) -> PathBuf {
        self.dir.join("pid")
    }
}

/// A session to continue after its questions were answered.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Resume {
    /// The session that asked.
    pub session: String,
    /// Its questions with their answers, in the order asked.
    pub answers: Vec<Answered>,
}

/// A worker's question with the human's answer.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    /// The question.
    pub question: String,
    /// The answer.
    pub answer: String,
    /// Notes given with it.
    pub notes: Option<String>,
}

/// How a worker ended.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct LaunchResult {
    /// The process's exit code; 143 means interrupted, unless `timed_out`.
    pub exit_code: i32,
    /// The harness's own verdict on the session.
    #[serde(default)]
    pub is_error: bool,
    /// The worker's JSON result.
    #[serde(default)]
    pub structured_output: Option<Value>,
    /// The session the worker ran under, when it reports one.
    #[serde(default)]
    pub session_id: Option<String>,
    /// What the session cost.
    #[serde(default)]
    pub cost_usd: Option<f64>,
    /// How many turns it took.
    #[serde(default)]
    pub turns: Option<u64>,
    /// The launcher stopped the worker for running past its time limit.
    #[serde(default)]
    pub timed_out: bool,
    /// The command line, for the audit trail.
    #[serde(default)]
    pub command_line: Option<String>,
}

/// The run's worktree and branch.
pub trait Workspace {
    /// The branch head.
    fn head(&self) -> SeamResult<String>;
    /// Commit everything in the worktree. Returns the new head, or the same head when nothing
    /// changed.
    fn commit(&self, message: &str) -> SeamResult<String>;
    /// Put the worktree back at the last commit.
    fn restore(&self) -> SeamResult<()>;
    /// Every path that differs from the last commit: modified, added, deleted, untracked, and
    /// both sides of a rename. Relative to the worktree's root; ignored files are not listed.
    fn changes(&self) -> SeamResult<Vec<String>>;
    /// Put the run's branch, checked out in the worktree, and the worktree back at `head`.
    fn reset(&self, head: &str) -> SeamResult<()>;
}

/// The write rules of the factory's workers, for the quiet point's check (DESIGN §4).
pub trait WriteRules: Sync {
    /// Whether a write rule of `worker` covers `path`, relative to the worktree's root.
    fn covers(&self, worker: &str, path: &str) -> bool;
}

/// Every path is covered: the rules of a launcher that has none, such as a plain program.
pub struct AnyPath;

impl WriteRules for AnyPath {
    fn covers(&self, _worker: &str, _path: &str) -> bool {
        true
    }
}

/// The run's ORF log.
pub trait Review {
    /// The log as JSON lines.
    fn read(&self) -> SeamResult<String>;
    /// Append one event, under ORF's writer rules.
    fn append(&self, event: &Value) -> SeamResult<()>;
}

/// Runs `run` checks.
pub trait Commands {
    /// Run the command in the worktree to its end or its timeout.
    fn run(&self, request: &CommandRequest) -> SeamResult<CommandResult>;
}

/// One `run` check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRequest {
    /// The shell command.
    pub command: String,
    /// Seconds, when the check sets one.
    pub timeout: Option<u64>,
    /// Where to run it.
    pub worktree: PathBuf,
}

/// How a `run` check ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    /// Exit code 0, within the timeout.
    pub passed: bool,
    /// Everything it printed.
    pub output: String,
}

/// Called once when the run is done, and again by a later `drive` when it failed.
pub trait Publisher {
    /// Push the branch and the review, open the pull request. An error leaves the run
    /// unpublished; what was deliberately not done is a [`Publication`].
    fn publish(&self, request: &PublishRequest) -> SeamResult<Publication>;
}

/// What to publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishRequest {
    /// The run id.
    pub run: String,
    /// The run's branch.
    pub branch: String,
    /// The commit the run started from.
    pub base: String,
    /// The branch head.
    pub head: String,
    /// The ticket key.
    pub ticket: Option<String>,
    /// The pull request's title.
    pub title: String,
    /// The pull request's body, also written to `body_file`.
    pub body: String,
    /// `pull-request.md` in the run directory.
    pub body_file: PathBuf,
}

/// What the publisher did.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Publication {
    /// The branch and the review ref were pushed.
    pub pushed: bool,
    /// The pull request, as `gh` printed it.
    pub pull_request: Option<String>,
    /// What was done or left undone, and why, for a human.
    pub note: String,
}

/// Time for events.
pub trait Clock {
    /// Now, RFC 3339.
    fn now(&self) -> String;
}

/// Ids the runtime hands out.
pub trait Ids {
    /// A new worker session id.
    fn session_id(&self) -> String;
}

/// The process table, for the lock.
pub trait Processes {
    /// This process.
    fn own_pid(&self) -> u32;
    /// When the process started, in any stable form; `None` when no such process exists.
    fn start_time(&self, pid: u32) -> SeamResult<Option<String>>;
    /// Ends the process group that `pid` leads: a worker left behind by a driver that is gone.
    fn end_group(&self, pid: u32) -> SeamResult<()>;
    /// The parent of a process; `None` when no such process exists.
    fn parent(&self, pid: u32) -> SeamResult<Option<u32>>;
}

/// The system's clock, in UTC.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> String {
        let now = OffsetDateTime::now_utc();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            now.year(),
            u8::from(now.month()),
            now.day(),
            now.hour(),
            now.minute(),
            now.second()
        )
    }
}

/// Random session ids in UUID v4 form, which Claude Code's `--session-id` asks for.
pub struct RandomIds;

impl Ids for RandomIds {
    fn session_id(&self) -> String {
        // std has no random numbers, but every `RandomState` is seeded from the system's.
        let word = |salt: u64| {
            let mut hasher = RandomState::new().build_hasher();
            hasher.write_u64(salt);
            hasher.finish()
        };
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos() as u64);
        let (high, low) = (word(nanos), word(u64::from(std::process::id())));
        format!(
            "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
            high >> 32,
            (high >> 16) & 0xffff,
            high & 0x0fff,
            0x8000 | ((low >> 48) & 0x3fff),
            low & 0xffff_ffff_ffff
        )
    }
}

/// The process table as `ps` shows it.
pub struct PsProcesses;

impl Processes for PsProcesses {
    fn own_pid(&self) -> u32 {
        std::process::id()
    }

    fn start_time(&self, pid: u32) -> SeamResult<Option<String>> {
        let output = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "lstart="])
            // The lock compares the text, so it must not change with the caller's locale.
            .env("LC_ALL", "C")
            .output()?;
        let started = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok((output.status.success() && !started.is_empty()).then_some(started))
    }

    fn end_group(&self, pid: u32) -> SeamResult<()> {
        Ok(crate::process::end_group(pid, None)?)
    }

    fn parent(&self, pid: u32) -> SeamResult<Option<u32>> {
        let output = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "ppid="])
            .output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(output
            .status
            .success()
            .then(|| text.trim().parse().ok())
            .flatten())
    }
}
