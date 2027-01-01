//! The Claude Code launcher (DESIGN §4, "Starting a worker"): one headless `claude -p` per
//! launch, with every flag given explicitly and the result read without a model.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use runtime::{
    Denial, LaunchRequest, LaunchResult, Launcher, Tokens, WorkerProgram, WorkerRun, WriteRules,
};
use serde_json::{Map, Value, json};

use crate::error::{Error, io};
use crate::lock::verify_worker;
use crate::pattern::{WritePolicy, matches, write_pattern};
use crate::sign_in::SignIn;
use crate::{CLAUDE_CODE_VERSION, worker_dir};

/// What a worker's Claude Code is told by its environment (DESIGN §4).
pub const WORKER_ENV: [(&str, &str); 5] = [
    // Profile §9: nothing but the product's add-ons carries text from one run to the next.
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    // A worker that ends its turn to wait for a background command has to hand in its result
    // there and then: a headless session has no later turn.
    ("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1"),
    // So a command is waited for. Half an hour, as long as a factory gives a project's whole check:
    // Claude Code's own ten minutes cut that check off just before its end. A command that hangs is
    // still stopped by the time limit of the worker.
    ("BASH_DEFAULT_TIMEOUT_MS", "1800000"),
    // The default alone does not lift what a worker may ask for itself.
    ("BASH_MAX_TIMEOUT_MS", "1800000"),
    // Its usage reports and update checks. A closed network refuses them, and a refusal on every
    // worker would hide the one that means something.
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
];

/// Passed from the driver's environment to a confined worker where set (DESIGN §8): Claude
/// Code's own ways to sign in. Where it signs in from `~/.claude.json`, as on the machine these
/// tools were checked on, none of them is needed.
pub const SIGN_IN: [&str; 4] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

const BASE_URL: &str = "ANTHROPIC_BASE_URL";

/// What Claude Code cannot do without, which OFS calls platform egress: the model, at
/// `base_url` (`ANTHROPIC_BASE_URL`) where one is set, and its sign-in.
pub fn provider_hosts(base_url: Option<&str>) -> Vec<String> {
    let host = base_url
        .filter(|url| !url.is_empty())
        .map(|url| {
            let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
            let host = rest.split(['/', '?']).next().unwrap_or(rest);
            host.split(':').next().unwrap_or(host).to_lowercase()
        })
        .unwrap_or_else(|| "api.anthropic.com".to_string());
    vec![host, "platform.claude.com".to_string()]
}

/// What one launch may spend: nothing is limited unless a person asked for it. A limit ends a
/// worker in the middle of its work, past the hook that would have kept it until its checks
/// pass. The time limit is the runtime's: Claude Code has none.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Limits {
    /// `--max-turns`.
    pub max_turns: Option<u32>,
    /// `--max-budget-usd`.
    pub max_budget_usd: Option<f64>,
    /// Tokens read for the first time or written. Claude Code has no option for it: it is made
    /// to print what it does, and [`Tokens`] counts.
    pub max_tokens: Option<u64>,
}

/// How much of Claude Code's own error text a launch result keeps.
const ERROR_CHARS: usize = 500;

/// Runs each worker as `claude -p` in the run's worktree, from the files `sync` wrote for it.
pub struct ClaudeLauncher {
    program: PathBuf,
    product_repo: PathBuf,
    limits: Limits,
    timeout: Duration,
    path: Option<OsString>,
    installed: Option<Installed>,
    /// The files are the run's own copy, so a mismatch means the copy was changed.
    kept_copy: bool,
    confinement: runtime::Confinement,
    /// The secrets the factory names for each worker.
    secrets: BTreeMap<String, Vec<String>>,
    /// The hosts each worker with a `networkPolicy` may reach besides Claude's own.
    networks: BTreeMap<String, Vec<String>>,
    /// The token workers sign in with, when the driver's environment has none.
    sign_in: Option<SignIn>,
}

impl ClaudeLauncher {
    /// A launcher that starts `program` (normally `claude`) for the workers synced into
    /// `product_repo`, or into a run's copy of those files, laid out the same; each launch gets
    /// `limits` and `timeout`.
    pub fn new(
        program: impl Into<PathBuf>,
        product_repo: impl Into<PathBuf>,
        limits: Limits,
        timeout: Duration,
    ) -> ClaudeLauncher {
        ClaudeLauncher {
            program: program.into(),
            product_repo: product_repo.into(),
            limits,
            timeout,
            path: None,
            installed: None,
            kept_copy: false,
            confinement: runtime::Confinement::default(),
            secrets: BTreeMap::new(),
            networks: BTreeMap::new(),
            sign_in: None,
        }
    }

    /// What workers sign in with.
    pub fn with_sign_in(mut self, sign_in: Option<SignIn>) -> ClaudeLauncher {
        self.sign_in = sign_in;
        self
    }

    /// Workers start in `confinement`, the run's, each with the `secrets` the factory names for
    /// it besides Claude Code's sign-in. A worker in `networks` reaches the hosts named there and
    /// [`provider_hosts`]; any other has the machine's network.
    pub fn with_confinement(
        mut self,
        confinement: runtime::Confinement,
        secrets: BTreeMap<String, Vec<String>>,
        networks: BTreeMap<String, Vec<String>>,
    ) -> ClaudeLauncher {
        self.confinement = confinement;
        self.secrets = secrets;
        self.networks = networks;
        self
    }

    /// Puts `dir` first on the workers' `PATH`, so `factory review append` in a worker is the
    /// `factory` that drives the run, whatever else the `PATH` holds.
    pub fn with_tools_first(mut self, dir: &Path) -> ClaudeLauncher {
        let mut dirs = vec![dir.to_path_buf()];
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        self.path = std::env::join_paths(dirs).ok();
        self
    }

    /// The files are a run's own copy (`.factory/runs/<id>/synced/`): syncing again can't
    /// repair them, so a mismatch says the run's files were changed.
    pub fn with_kept_copy(mut self) -> ClaudeLauncher {
        self.kept_copy = true;
        self
    }

    /// The version `check_version` found, recorded in the run's events once per drive.
    pub fn with_installed(mut self, installed: Installed) -> ClaudeLauncher {
        self.installed = Some(installed);
        self
    }

    /// The arguments after `claude` for this launch, in DESIGN §4's order.
    pub fn arguments(&self, request: &LaunchRequest) -> Result<Vec<String>, Error> {
        let dir = worker_dir(&self.product_repo, &request.worker);
        let file = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let launch = read_json(&dir.join("worker.json"))?;
        let list = |key: &str| -> Vec<String> {
            launch[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        };
        let mut args: Vec<String> = vec![
            "-p".into(),
            "--settings".into(),
            match request.solves.is_empty() {
                true => file("settings.json"),
                false => solver_settings(&dir, request)?,
            },
            "--setting-sources".into(),
            "project,local".into(),
            // Both lists hold bare tool names, so a comma never splits a rule.
            "--tools".into(),
            list("tools").join(","),
            "--disallowedTools".into(),
            list("disallowedTools").join(","),
            "--permission-mode".into(),
            "dontAsk".into(),
            "--permission-prompts".into(),
            "none".into(),
        ];
        if let Some(model) = launch["model"].as_str().filter(|m| !m.is_empty()) {
            args.extend(["--model".into(), model.to_string()]);
        }
        args.extend([
            "--append-system-prompt-file".into(),
            file("prompt.md"),
            "--strict-mcp-config".into(),
            "--mcp-config".into(),
            file("mcp.json"),
            "--json-schema".into(),
            request.result_schema().to_string(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
        ]);
        if self.limits.max_tokens.is_some() {
            args.push("--include-partial-messages".into());
        }
        if let Some(turns) = self.limits.max_turns {
            args.extend(["--max-turns".into(), turns.to_string()]);
        }
        if let Some(usd) = self.limits.max_budget_usd {
            args.extend(["--max-budget-usd".into(), usd.to_string()]);
        }
        match &request.resume {
            Some(resume) => args.extend(["--resume".into(), resume.session.clone()]),
            None => args.extend(["--session-id".into(), request.session.clone()]),
        }
        Ok(args)
    }

    fn command_line(&self, args: &[String]) -> String {
        let mut line = shell_word(&self.program.to_string_lossy());
        for arg in args {
            line.push(' ');
            line.push_str(&shell_word(arg));
        }
        line
    }
}

/// The worker's settings for the round in which it solves a conflict: it may edit the files that
/// conflict. A deny rule can't have an exception, so one that covers such a file is left out; what
/// else it covers is still refused at the quiet point.
fn solver_settings(worker_dir: &Path, request: &LaunchRequest) -> Result<String, Error> {
    let mut settings = read_json(&worker_dir.join("settings.json"))?;
    let permissions = &mut settings["permissions"];
    if let Some(deny) = permissions["deny"].as_array_mut() {
        deny.retain(|rule| {
            let pattern = rule.as_str().and_then(write_pattern);
            !pattern.is_some_and(|p| request.solves.iter().any(|path| matches(p, path)))
        });
    }
    let edits = request
        .solves
        .iter()
        .map(|path| json!(format!("Edit({path})")));
    match permissions["allow"].as_array_mut() {
        Some(allow) => allow.extend(edits),
        None => permissions["allow"] = edits.collect(),
    }
    let file = request.dir.join("settings.json");
    fs::write(&file, format!("{settings:#}\n")).map_err(|e| io(&file, e))?;
    Ok(file.to_string_lossy().into_owned())
}

impl Launcher for ClaudeLauncher {
    /// DESIGN §4: only a worker whose tools include `Bash` has a shell. A worker whose files
    /// can't be read is not launched at all, so the answer then matters little.
    fn shell(&self, worker: &str) -> bool {
        read_json(&worker_dir(&self.product_repo, worker).join("worker.json")).is_ok_and(|launch| {
            launch["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|tool| tool == "Bash"))
        })
    }

    fn program(&self) -> Option<WorkerProgram> {
        self.installed.as_ref().map(|installed| WorkerProgram {
            program: self.program.to_string_lossy().into_owned(),
            version: installed.version.clone(),
            checked_against: CLAUDE_CODE_VERSION.to_string(),
        })
    }

    fn launch(&self, request: &LaunchRequest) -> LaunchResult {
        let program = self.program.to_string_lossy().into_owned();
        let args = match verify_worker(&self.product_repo, &request.worker)
            .and_then(|()| self.arguments(request))
        {
            Ok(args) => args,
            Err(Error::Stale(differences)) => {
                let message = if self.kept_copy {
                    format!(
                        "the files of this run were changed after it started ({}); start a new run",
                        differences.join(", ")
                    )
                } else {
                    format!(
                        "the worker's synced files don't match .factory/sync.lock ({}); run `factory sync <factory> <product-repo>`",
                        differences.join(", ")
                    )
                };
                return runtime::not_started(request, &program, &message);
            }
            Err(error) => {
                let message = error.to_string().trim_end().replace('\n', "; ");
                return runtime::not_started(request, &program, &message);
            }
        };
        let began = Instant::now();
        let result = self.attempt(request, &args, &request.input, self.timeout);
        let Some(session) = self.lost_login(&result) else {
            return result;
        };
        // The login lasts some hours and a worker may be busy when it ends. Its session goes on
        // with a new one: `resume` would throw away what it did since the last commit.
        let left = self.timeout.saturating_sub(began.elapsed());
        let again = self.attempt(request, &resumed(&args, &session), GO_ON, left);
        both(result, again)
    }
}

/// What a worker is told whose session goes on after its login ended.
const GO_ON: &str = "Your sign-in ended while you were working and has been renewed. Nothing you did is lost. Go on where you were, and end with the result you were asked for.";

/// `args`, for going on with `session`.
fn resumed(args: &[String], session: &str) -> Vec<String> {
    let mut args = args.to_vec();
    if let Some(at) = args
        .iter()
        .rposition(|arg| arg == "--session-id" || arg == "--resume")
    {
        args.truncate(at);
    }
    args.extend(["--resume".into(), session.to_string()]);
    args
}

/// How a worker ended whose session went on once: as `last` says, with what both used.
fn both(first: LaunchResult, last: LaunchResult) -> LaunchResult {
    fn sum<T: std::ops::Add<Output = T>>(a: Option<T>, b: Option<T>) -> Option<T> {
        match (a, b) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        }
    }
    let mut denials = first.denials;
    denials.extend(last.denials);
    LaunchResult {
        cost_usd: sum(first.cost_usd, last.cost_usd),
        turns: sum(first.turns, last.turns),
        tokens: sum(first.tokens, last.tokens),
        millis: sum(first.millis, last.millis),
        session_id: last.session_id.or(first.session_id),
        denials,
        ..last
    }
}

impl ClaudeLauncher {
    /// The session of a worker that this machine's login ended for, while it was working.
    fn lost_login(&self, result: &LaunchResult) -> Option<String> {
        let said = result.unserved.as_deref()?;
        let ended = said.contains("401") || said.contains("token has expired");
        match self.sign_in {
            Some(SignIn::Keychain(_)) if ended => result.session_id.clone(),
            _ => None,
        }
    }

    /// One run of Claude Code, with `input` on its stdin and `limit` as its time.
    fn attempt(
        &self,
        request: &LaunchRequest,
        args: &[String],
        input: &str,
        limit: Duration,
    ) -> LaunchResult {
        let line = self.command_line(args);
        let mut command = Command::new(&self.program);
        command.args(args).env_remove("CLAUDECODE").envs(WORKER_ENV);
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        match self.sign_in.as_ref().map(SignIn::token) {
            Some(Ok(token)) => {
                command.env("CLAUDE_CODE_OAUTH_TOKEN", token);
            }
            // As when the provider refuses: it says nothing about the work, so it costs no round.
            Some(Err(message)) => {
                let mut result = runtime::not_started(request, &line, &message);
                result.unserved = Some(message);
                return result;
            }
            None => {}
        }
        let mut pass: Vec<String> = SIGN_IN.iter().map(|name| name.to_string()).collect();
        pass.extend(
            self.secrets
                .get(&request.worker)
                .into_iter()
                .flatten()
                .cloned(),
        );
        let network = self.networks.get(&request.worker).map(|hosts| {
            let mut hosts = hosts.clone();
            hosts.extend(provider_hosts(std::env::var(BASE_URL).ok().as_deref()));
            hosts
        });
        match runtime::run_worker(
            command,
            request,
            input.as_bytes().to_vec(),
            limit,
            &self.confinement,
            &pass,
            network.as_deref(),
            Some(watch(request, self.limits.max_tokens)),
        ) {
            Ok(ran) => {
                let mut result = read_result(&ran, line);
                if let (true, Some(max)) = (ran.stopped, self.limits.max_tokens) {
                    // Not a signal's exit code: that says interrupted, and would start it again.
                    result.exit_code = 1;
                    result.is_error = true;
                    result.error = Some(format!(
                        "it used more than {max} tokens, `maxTokens` in the factory's x-limits, and was stopped"
                    ));
                }
                result
            }
            Err(error) => runtime::not_started(request, &line, &error.to_string()),
        }
    }
}

/// Keeps every line the worker prints in its `output.jsonl`, and stops it past `max` tokens.
fn watch(request: &LaunchRequest, max: Option<u64>) -> runtime::Watch {
    // A log is an extra: without one the worker still works.
    let mut log = runtime::output_log(&request.dir).ok();
    let mut tokens = Counted::default();
    Box::new(move |line| {
        let part = max.and_then(|_| serde_json::from_slice::<Value>(line).ok());
        let part = part.filter(|value| value["type"] == "stream_event");
        // The whole message follows its parts.
        if let (None, Some(file)) = (&part, &mut log) {
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            let _ = file.write_all(&[line, b"\n"].concat());
        }
        match (part, max) {
            (Some(part), Some(max)) => tokens.add(&part) > max,
            _ => false,
        }
    })
}

/// Counts a worker's tokens from what `--output-format stream-json --include-partial-messages`
/// prints: what each message read for the first time, and what it wrote.
#[derive(Debug, Default)]
struct Counted {
    /// Of the messages before the one being written, with what that one read.
    before: u64,
    /// What the message being written has so far.
    written: u64,
}

impl Counted {
    /// The tokens so far, with this `stream_event`'s.
    fn add(&mut self, part: &Value) -> u64 {
        let event = &part["event"];
        if event["type"] == "message_start" {
            let usage = &event["message"]["usage"];
            self.before += self.written
                + count(usage, "input_tokens")
                + count(usage, "cache_creation_input_tokens");
            self.written = 0;
        } else if event["type"] == "message_delta" {
            // The count of the whole message so far, not of this part.
            self.written = self.written.max(count(&event["usage"], "output_tokens"));
        }
        self.before + self.written
    }
}

fn count(usage: &Value, name: &str) -> u64 {
    usage[name].as_u64().unwrap_or(0)
}

/// DESIGN §4's order: the exit code, whether stdout is one JSON object, `is_error` and
/// `subtype`, then `structured_output`. The runtime's machine draws the conclusion; this only
/// says what was there and, where it can, why something wasn't.
pub fn read_result(ran: &WorkerRun, command_line: String) -> LaunchResult {
    let mut result = LaunchResult {
        exit_code: ran.exit_code,
        timed_out: ran.timed_out,
        denials: ran.refused.clone(),
        command_line: Some(command_line),
        ..LaunchResult::default()
    };
    let text = String::from_utf8_lossy(&ran.stdout);
    let fields = match serde_json::from_str::<Value>(text.trim()) {
        Ok(Value::Object(fields)) if fields.get("type").is_none_or(|t| t == "result") => fields,
        other => {
            // A refused session id or a SIGTERM leaves no result, and perhaps what it did until
            // then; stderr says which.
            let what = if text.trim().is_empty() || other.is_ok_and(|v| v.is_object()) {
                "Claude Code printed no result"
            } else {
                "Claude Code's stdout is not one JSON object"
            };
            result.error = Some(match last_line(&ran.stderr) {
                Some(line) => format!("{what}; stderr: {line}"),
                None => what.to_string(),
            });
            return result;
        }
    };
    let subtype = fields
        .get("subtype")
        .and_then(Value::as_str)
        .unwrap_or("no subtype");
    result.is_error = fields
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    result.structured_output = fields
        .get("structured_output")
        .filter(|output| !output.is_null())
        .cloned();
    result.session_id = fields
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    result.cost_usd = fields.get("total_cost_usd").and_then(Value::as_f64);
    result.turns = fields.get("num_turns").and_then(Value::as_u64);
    result.tokens = fields
        .get("usage")
        .filter(|u| u.is_object())
        .map(|usage| Tokens {
            input: count(usage, "input_tokens"),
            cache_write: count(usage, "cache_creation_input_tokens"),
            cache_read: count(usage, "cache_read_input_tokens"),
            output: count(usage, "output_tokens"),
        });
    result.millis = fields.get("duration_ms").and_then(Value::as_u64);
    result.denials.extend(denials(&fields));
    // With `--json-schema`, `result` repeats the structured output; only other text says more.
    result.message = fields
        .get("result")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .filter(|text| match serde_json::from_str::<Value>(text) {
            Ok(value) => Some(&value) != result.structured_output.as_ref(),
            Err(_) => true,
        })
        .map(str::to_string);
    if fields.get("terminal_reason").and_then(Value::as_str) == Some("api_error") {
        let said = result.message.as_deref().map(str::trim);
        result.unserved = Some(cut(said.unwrap_or("the API refused the request")));
    }
    if result.is_error {
        result.error = Some(cut(&format!(
            "Claude Code ended with `{subtype}`{}",
            errors(&fields)
        )));
    } else if result.structured_output.is_none() {
        result.error = Some(format!(
            "Claude Code ended with `{subtype}` but `structured_output` is null"
        ));
    }
    result
}

fn denials(fields: &Map<String, Value>) -> Vec<Denial> {
    fields
        .get("permission_denials")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|denial| {
            Denial::new(
                denial["tool_name"].as_str().unwrap_or("unknown"),
                &denial["tool_input"],
            )
        })
        .collect()
}

fn errors(fields: &Map<String, Value>) -> String {
    let list: Vec<&str> = fields
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if list.is_empty() {
        String::new()
    } else {
        format!(": {}", list.join("; "))
    }
}

fn last_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(cut)
}

fn cut(text: &str) -> String {
    let mut short: String = text.chars().take(ERROR_CHARS).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

/// Quoted for a POSIX shell only where needed, so the audit trail's line can be run again.
fn shell_word(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./,:=@+%".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

fn read_json(path: &Path) -> Result<Value, Error> {
    let text = fs::read_to_string(path).map_err(|e| crate::error::io(path, e))?;
    serde_json::from_str(&text).map_err(|e| Error::Io(format!("{}: {e}", path.display())))
}

/// The Claude Code that `check_version` accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// What `claude --version` printed, e.g. `2.1.353`.
    pub version: String,
}

impl Installed {
    /// One line for stderr when the installed patch is newer than [`CLAUDE_CODE_VERSION`].
    pub fn warning(&self) -> Option<String> {
        (self.version != CLAUDE_CODE_VERSION).then(|| {
            format!(
                "checked against Claude Code {CLAUDE_CODE_VERSION}, running {}: a newer patch, so going on; install {CLAUDE_CODE_VERSION} if a worker misbehaves",
                self.version
            )
        })
    }
}

fn numbers(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.split('.').map(|part| part.parse::<u64>().ok());
    let found = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(found)
}

/// `claude --version` must be [`CLAUDE_CODE_VERSION`]'s major and minor at its patch or a
/// newer one: every flag and every result field was checked against that version, and a
/// patch release keeps them.
pub fn check_version(program: &Path) -> Result<Installed, String> {
    let shown = program.display();
    let [major, minor, patch] =
        numbers(CLAUDE_CODE_VERSION).expect("CLAUDE_CODE_VERSION is major.minor.patch");
    let needed = format!("{CLAUDE_CODE_VERSION} or a newer {major}.{minor} patch");
    let output = Command::new(program)
        .arg("--version")
        .env_remove("CLAUDECODE")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => format!(
                "`{shown}` was not found; install Claude Code {CLAUDE_CODE_VERSION} and put `claude` on the PATH"
            ),
            _ => format!("cannot run `{shown} --version`: {error}"),
        })?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next().unwrap_or_default().trim();
    let found = line.split_whitespace().next().unwrap_or_default();
    match numbers(found).filter(|_| output.status.success()) {
        Some([a, b, c]) if a == major && b == minor && c >= patch => Ok(Installed {
            version: found.to_string(),
        }),
        Some(_) => Err(format!(
            "Claude Code {found} is installed; these tools need {needed}"
        )),
        None if line.is_empty() => Err(format!(
            "`{shown} --version` printed no version; these tools need Claude Code {needed}"
        )),
        None => Err(format!(
            "`{shown} --version` printed `{line}`, not a version; these tools need Claude Code {needed}"
        )),
    }
}

/// The write rules `sync` fixed for each worker, for the runtime's quiet-point check.
pub struct SyncedWriteRules {
    policies: BTreeMap<String, WritePolicy>,
}

impl SyncedWriteRules {
    /// Loads the policy of each of `workers` from `.factory/workers/<name>/`.
    pub fn load<'a>(
        product_repo: &Path,
        workers: impl IntoIterator<Item = &'a str>,
    ) -> Result<SyncedWriteRules, Error> {
        let mut policies = BTreeMap::new();
        for worker in workers {
            let policy = WritePolicy::load(&worker_dir(product_repo, worker))?;
            policies.insert(worker.to_string(), policy);
        }
        Ok(SyncedWriteRules { policies })
    }
}

impl WriteRules for SyncedWriteRules {
    fn covers(&self, worker: &str, path: &str) -> bool {
        self.policies
            .get(worker)
            .is_some_and(|policy| policy.covers(path))
    }
}
