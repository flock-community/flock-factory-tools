//! The seams: every effect the driver has on the world outside the run directory.

use std::ffi::OsString;
use std::fs::File;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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

    /// The program the workers run under and its version, recorded once per drive; `None`
    /// when the launcher can't tell.
    fn program(&self) -> Option<WorkerProgram> {
        None
    }

    /// Whether `worker` has a shell, so its input may tell it to run commands. A plain
    /// program can do anything.
    fn shell(&self, _worker: &str) -> bool {
        true
    }
}

/// A launcher's program and the version it reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerProgram {
    /// The program, as found on the `PATH`.
    pub program: String,
    /// The version it reported.
    pub version: String,
    /// The version the tools were checked against.
    pub checked_against: String,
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
    /// The stage has `x-questions`: its worker is offered `status: questions`.
    #[serde(default)]
    pub questions: bool,
    /// The files of a conflict that this start solves: it may change them in this round, also
    /// where the worker's own rules say otherwise (DESIGN §3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub solves: Vec<String>,
    /// A confined stage start's outbox: its worker's `factory review append` hands events to
    /// the driver there (DESIGN §8). `None` unconfined and for the foreman's choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbox: Option<PathBuf>,
}

impl LaunchRequest {
    /// The JSON Schema of the result the runtime reads (DESIGN §3, "Worker result"). Only a
    /// stage with `x-questions` is offered `questions`. Claude Code refuses `anyOf` at a
    /// schema's top level, so that stage gets one object with both shapes' fields; the runtime
    /// checks which fields a status needs, and refuses `questions` in any other stage whatever
    /// a schema let through.
    pub fn result_schema(&self) -> Value {
        match &self.purpose {
            Purpose::Stage if self.questions => json!({
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["done", "questions"] },
                    "summary": {
                        "type": "string",
                        "description": "With `done`: what you did, and anything you could not do.",
                    },
                    "questions": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": { "type": "string", "minLength": 1 },
                                "suggested": {
                                    "type": "string",
                                    "description": "The answer you would take yourself. Leave it out when you have no ground for one.",
                                },
                            },
                            "required": ["question"],
                            "additionalProperties": false,
                        },
                        "minItems": 1,
                        "description": "With `questions`: what you need a person to answer.",
                    },
                    "skills": skills_schema(),
                },
                "required": ["status"],
                "additionalProperties": false,
            }),
            Purpose::Stage => json!({
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["done"] },
                    "summary": {
                        "type": "string",
                        "description": "What you did, and anything you could not do.",
                    },
                    "skills": skills_schema(),
                },
                "required": ["status", "summary"],
                "additionalProperties": false,
            }),
            Purpose::Choice { eligible, .. } => json!({
                "type": "object",
                "properties": { "choice": { "type": "string", "enum": eligible } },
                "required": ["choice"],
                "additionalProperties": false,
            }),
        }
    }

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

/// The tokens a session used, as the provider bills them.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Tokens {
    /// Read, and in no cache.
    pub input: u64,
    /// Read for the first time and put in the cache.
    pub cache_write: u64,
    /// Read again from the cache.
    pub cache_read: u64,
    /// Written.
    pub output: u64,
}

impl std::ops::Add for Tokens {
    type Output = Tokens;

    fn add(self, other: Tokens) -> Tokens {
        Tokens {
            input: self.input + other.input,
            cache_write: self.cache_write + other.cache_write,
            cache_read: self.cache_read + other.cache_read,
            output: self.output + other.output,
        }
    }
}

/// How a worker ended.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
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
    /// The tokens it used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
    /// How long the session ran, in milliseconds, as the worker reported it.
    #[serde(default)]
    pub millis: Option<u64>,
    /// The launcher stopped the worker for running past its time limit.
    #[serde(default)]
    pub timed_out: bool,
    /// The command line, for the audit trail.
    #[serde(default)]
    pub command_line: Option<String>,
    /// What went wrong, in the launcher's words, when it knows more than the exit code says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Why the model's provider ended the session, such as a usage limit or a lost sign-in. It
    /// says nothing about the work, so the start counts as interrupted and not as failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unserved: Option<String>,
    /// Tool calls the harness denied; the worker carried on without them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub denials: Vec<Denial>,
    /// The worker's last message as the harness reports it (Claude Code's `result`), for the
    /// next start's input when the worker failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// How a worker asks for knowledge the factory did not give it.
fn skills_schema() -> Value {
    json!({
        "type": "array",
        "items": { "type": "string", "minLength": 1 },
        "description": "Only when you had to guess how a library, a tool or a convention works, because neither your instructions nor the repository says: one line each, naming what a skill should teach and what you guessed. Leave it out otherwise.",
    })
}

/// A tool call the harness denied, or a host the factory's `networkPolicy` refused.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Denial {
    /// The tool, as in `Bash` or `Write`.
    pub tool: String,
    /// Its input as JSON, cut to [`Denial::INPUT_CHARS`] characters.
    pub input: String,
}

impl Denial {
    /// Enough to see what was tried; the events are an audit trail, not a transcript.
    pub const INPUT_CHARS: usize = 300;

    /// A denial with its input cut short.
    pub fn new(tool: &str, input: &Value) -> Denial {
        let text = match input {
            Value::Null => String::new(),
            other => other.to_string(),
        };
        let mut input: String = text.chars().take(Denial::INPUT_CHARS).collect();
        if input.len() < text.len() {
            input.push('…');
        }
        Denial {
            tool: tool.to_string(),
            input,
        }
    }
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
    /// The run is done: remove the worktree, and the branch too when `delete_branch`.
    fn finish(&self, delete_branch: bool) -> SeamResult<()>;
    /// `git diff <base>..<head>` as a unified diff with git's default context and `a/`, `b/`
    /// prefixes, whatever the user's settings: what `everyHunk` and the hunk list read.
    fn diff(&self, base: &str, head: &str) -> SeamResult<String>;
    /// The files that differ between two commits, with their added and deleted lines.
    fn changed_files(&self, from: &str, to: &str) -> SeamResult<Vec<ChangedFile>>;
    /// Every file at or under `path` in the worktree as it is now, tracked or not, but not
    /// ignored: its path from the worktree's root and its bytes.
    fn files(&self, path: &str) -> SeamResult<Vec<(String, Vec<u8>)>>;
    /// Whether `commit` has a file at `path`.
    fn in_commit(&self, commit: &str, path: &str) -> SeamResult<bool>;
}

/// One file of `git diff --numstat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// The path; for a rename, as git writes it (`old => new`).
    pub path: String,
    /// Lines added and deleted; `None` for a binary file.
    pub lines: Option<(u64, u64)>,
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
    /// [`Review::append`], with a refusal by ORF's writer rules told apart, one line per
    /// diagnostic, so a worker sees why.
    fn append_checked(&self, event: &Value) -> SeamResult<Result<(), Vec<String>>> {
        self.append(event).map(Ok)
    }
    /// [`Review::append_checked`] for events that belong together: all of them or none.
    fn append_all(&self, events: &[Value]) -> SeamResult<Result<(), Vec<String>>>;
    /// Remove the log: the run ended with nothing beyond its base, so its branch goes too.
    fn discard(&self) -> SeamResult<()> {
        Ok(())
    }
}

/// Runs `run` checks and analysers.
pub trait Commands {
    /// Run the command in the worktree to its end or its timeout.
    fn run(&self, request: &CommandRequest) -> SeamResult<CommandResult>;
}

/// One `run` check or analyser.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandRequest {
    /// The shell command.
    pub command: String,
    /// Seconds, when the check sets one.
    pub timeout: Option<u64>,
    /// Where to run it.
    pub worktree: PathBuf,
    /// Set for this command alone. Under confinement too: a variable the caller sets wins
    /// over the lists passed from the driver's environment.
    pub env: Vec<(String, OsString)>,
    /// What it reads on stdin. With it the command prints a result on stdout, so stdout is
    /// kept apart; without it stdin is empty.
    pub input: Option<String>,
}

/// How a `run` check or analyser ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandResult {
    /// Exit code 0, within the timeout.
    pub passed: bool,
    /// Something else ended it with a SIGTERM, exit code 143: it says nothing about the code.
    pub interrupted: bool,
    /// Everything it printed; for a request with an input, on stderr only.
    pub output: String,
    /// What a request with an input printed on stdout.
    pub stdout: String,
}

/// Called once when the run is done, and again by every `run publish`.
pub trait Publisher {
    /// Push the branch and the review and open the pull request, each only when the remote
    /// lacks it. A push or a pull request that fails is not an error: the [`Publication`] lists
    /// it as missing, so the run stays done and `run publish` can do it again. An error is for
    /// what keeps the publisher from finding out anything.
    fn publish(&self, request: &PublishRequest) -> SeamResult<Publication>;
}

/// What to publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishRequest {
    /// The run id.
    pub run: String,
    /// The run's branch.
    pub branch: String,
    /// The branch checked out when the run started, if any.
    pub started_from: Option<String>,
    /// The commit the run started from.
    pub base: String,
    /// The branch head.
    pub head: String,
    /// The ticket key.
    pub ticket: Option<String>,
    /// The pull request's title.
    pub title: String,
    /// The pull request's text: what `body_file` holds, harmless on GitHub.
    pub body: String,
    /// `result.md` in the run directory: the run's result.
    pub body_file: PathBuf,
}

/// What the publisher did.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Publication {
    /// The branch and the review ref are on the remote.
    pub pushed: bool,
    /// The pull request's address.
    pub pull_request: Option<String>,
    /// What the remote still lacks, each with why. Empty when all is there, and when there was
    /// nothing to publish.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<Missing>,
    /// What was done or left undone, and why, for a human.
    pub note: String,
    /// This call pushed or opened something. Not kept: it says whether a `run publish` has
    /// anything to record.
    #[serde(skip)]
    pub changed: bool,
    /// Where the run's `result.md` is; set by the driver, whatever the publisher did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<PathBuf>,
}

/// A part of a publication that is not on the remote.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    /// `branch`, `review` or `pull request`.
    pub what: String,
    /// Why, as the failing command said it.
    pub why: String,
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
    /// Ends the worker `pid` with its whole process tree: its descendants, collected first,
    /// whatever group they are in, and the group it leads. A worker left behind by a driver
    /// that is gone, or one the driver was asked to stop.
    fn end_tree(&self, pid: u32) -> SeamResult<()>;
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
        let mut bytes = [0u8; 16];
        if File::open("/dev/urandom")
            .and_then(|mut random| random.read_exact(&mut bytes))
            .is_err()
        {
            bytes = hashed_bytes();
        }
        // RFC 9562: version 4 in the high nibble of byte 6, variant `10` in byte 8.
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        )
    }
}

/// Where there is no `/dev/urandom`: std has no random numbers, but every `RandomState` is
/// seeded from the system's.
fn hashed_bytes() -> [u8; 16] {
    let word = |salt: u64| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.finish()
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as u64);
    let (high, low) = (word(nanos), word(u64::from(std::process::id())));
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&high.to_be_bytes());
    bytes[8..].copy_from_slice(&low.to_be_bytes());
    bytes
}

/// The process table as `ps` shows it.
pub struct PsProcesses;

impl Processes for PsProcesses {
    fn own_pid(&self) -> u32 {
        std::process::id()
    }

    fn start_time(&self, pid: u32) -> SeamResult<Option<String>> {
        let output = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "stat=", "-o", "lstart="])
            // The lock compares the text, so it must not change with the caller's locale.
            .env("LC_ALL", "C")
            .output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        // One that ended and whose parent did not ask how is only a line in the table.
        let started = text
            .trim()
            .split_once(char::is_whitespace)
            .filter(|(stat, _)| !stat.starts_with('Z'))
            .map(|(_, started)| started.trim().to_string());
        Ok(started.filter(|_| output.status.success()))
    }

    fn end_tree(&self, pid: u32) -> SeamResult<()> {
        Ok(crate::process::end_tree(pid)?)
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
