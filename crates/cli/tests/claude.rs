//! The Claude Code launcher and `factory sync`, with `factory-test-worker` playing `claude`
//! through a link of that name: the flags it is given, how its result is read, and a run
//! driven end to end from a synced fixture factory.

mod common;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use claude_code::{ClaudeLauncher, Limits, Options};
use runtime::{Answered, LaunchRequest, LaunchResult, Launcher, Purpose, Resume, WriteRules};
use serde_json::{Value, json};

const DEADLINE: Duration = Duration::from_secs(60);
const SESSION: &str = "0b7e4a52-41c3-4a3e-9d1f-6f0e6b0f4c11";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/mini-factory")
        .canonicalize()
        .unwrap()
}

/// A temp directory with a product repository, the fake `claude` and `gh` first on a `PATH`
/// that has no `factory`, and the fake's script.
struct Env {
    root: PathBuf,
    repo: PathBuf,
    bin: PathBuf,
    script: PathBuf,
    calls: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        common::clean_up(&self.root);
    }
}

impl Env {
    fn new(name: &str) -> Env {
        let root = common::temp_root("factory-claude", name);
        let env = Env {
            repo: root.join("product"),
            bin: root.join("bin"),
            script: root.join("bin/script.json"),
            calls: root.join("calls.jsonl"),
            root,
        };
        fs::create_dir_all(&env.bin).unwrap();
        for name in ["claude", "gh"] {
            std::os::unix::fs::symlink(
                env!("CARGO_BIN_EXE_factory-test-worker"),
                env.bin.join(name),
            )
            .unwrap();
        }
        fs::create_dir_all(&env.repo).unwrap();
        env.git(&["init", "-q", "-b", "main"]);
        env.git(&["config", "user.name", "Product Owner"]);
        env.git(&["config", "user.email", "owner@example.com"]);
        fs::write(env.repo.join("README.md"), "A price service.\n").unwrap();
        env.git(&["add", "."]);
        env.git(&["commit", "-q", "-m", "first"]);
        env.plays(json!({}));
        env
    }

    fn claude(&self) -> PathBuf {
        self.bin.join("claude")
    }

    /// `factory` is a plain name: the launcher must put the driving binary on the `PATH`.
    fn plays(&self, plays: Value) {
        self.script_with(json!({ "plays": plays }));
    }

    fn script_with(&self, mut script: Value) {
        script["factory"] = json!("factory");
        script["calls"] = json!(self.calls);
        fs::write(&self.script, script.to_string()).unwrap();
    }

    fn command(&self, program: &str, dir: &Path) -> Command {
        let mut dirs = vec![self.bin.clone()];
        dirs.extend(
            std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .filter(|dir| !dir.join("factory").exists()),
        );
        let mut command = Command::new(program);
        command
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .env("FACTORY_TEST_WORKER_SCRIPT", &self.script)
            .env("FACTORY_TEST_GH_LOG", self.root.join("gh.jsonl"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("PATH", std::env::join_paths(dirs).unwrap())
            // Never this machine's own login.
            .env("CLAUDE_CODE_OAUTH_TOKEN", "test")
            // Nor its settings for a queue.
            .env("FACTORY_SETTINGS_READ", "1")
            .env_remove("CLAUDECODE")
            .stdin(Stdio::null());
        command
    }

    fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.command("git", dir).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.repo, args)
    }

    fn factory(&self, args: &[&str]) -> (i32, String, String) {
        let output = self
            .command(env!("CARGO_BIN_EXE_factory"), &self.repo)
            .args(common::unconfined(args))
            .output()
            .unwrap();
        (
            output.status.code().expect("exited"),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    fn factory_in(&self, dir: &Path, args: &[&str]) -> (i32, String, String) {
        let output = self
            .command(env!("CARGO_BIN_EXE_factory"), dir)
            .args(common::unconfined(args))
            .output()
            .unwrap();
        (
            output.status.code().expect("exited"),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    /// A `git clone` of the product repository, as on another machine: no `.factory/`.
    fn clone(&self, name: &str) -> PathBuf {
        let clone = self.root.join(name);
        self.git_in(
            &self.root,
            &[
                "clone",
                "-q",
                self.repo.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        self.git_in(&clone, &["config", "user.name", "Product Owner"]);
        self.git_in(&clone, &["config", "user.email", "owner@example.com"]);
        assert!(!clone.join(".factory").exists());
        clone
    }

    fn ok(&self, args: &[&str]) -> String {
        let (code, stdout, stderr) = self.factory(args);
        assert_eq!(code, 0, "{args:?}: {stdout}\n{stderr}");
        stdout
    }

    fn spawn(&self, args: &[&str]) -> (common::Spawned, PathBuf, PathBuf) {
        let (out, err) = (self.root.join("drive.out"), self.root.join("drive.err"));
        let child = self
            .command(env!("CARGO_BIN_EXE_factory"), &self.repo)
            .args(args)
            .stdout(File::create(&out).unwrap())
            .stderr(File::create(&err).unwrap())
            .spawn()
            .unwrap();
        (common::Spawned(child), out, err)
    }

    /// `factory sync` of the fixture into the product repository, committed.
    fn synced(&self) {
        self.ok(&["sync", fixture().to_str().unwrap()]);
        self.git(&["add", ".claude"]);
        self.git(&["commit", "-q", "-m", "factory sync"]);
    }

    fn calls(&self, key: &str) -> Vec<Value> {
        fs::read_to_string(&self.calls)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|call| call["key"] == key)
            .map(|call| call["request"].clone())
            .collect()
    }

    fn run_dir(&self, run: &str) -> PathBuf {
        self.repo.join(".factory/runs").join(run)
    }

    fn of(&self, run: &str, kind: &str) -> Vec<Value> {
        fs::read_to_string(self.run_dir(run).join("events.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|event| event["type"] == kind)
            .collect()
    }

    /// The launcher as `run drive` makes it, with the fake and with `factory` on its `PATH`.
    fn launcher(&self, limits: Limits) -> ClaudeLauncher {
        let factory = Path::new(env!("CARGO_BIN_EXE_factory")).parent().unwrap();
        ClaudeLauncher::new(self.claude(), &self.repo, limits, DEADLINE).with_tools_first(factory)
    }

    /// The fixture synced through the library, as `factory sync` does, without a commit.
    fn synced_in_process(&self) {
        let loaded = profile::load(&fixture());
        let factory = loaded.factory.expect("the fixture loads");
        let options = Options {
            cache_dir: self.root.join("cache"),
            locate: Box::new(|repo: &str| Err(format!("no network in tests: {repo}"))),
            claude_code: None,
        };
        claude_code::sync(&factory, &self.repo, &options).unwrap();
    }

    fn request(&self, worker: &str, purpose: Purpose, resume: Option<Resume>) -> LaunchRequest {
        LaunchRequest {
            purpose,
            stage: Some("build".into()),
            worker: worker.into(),
            round: 1,
            input: "Implement the ticket.\n".into(),
            dir: self.root.join("workers/build-1"),
            worktree: self.repo.clone(),
            session: SESSION.into(),
            resume,
            questions: false,
            solves: Vec::new(),
            outbox: None,
        }
    }

    fn launch(&self, worker: &str, play: Value) -> (LaunchResult, Value) {
        self.plays(json!({ worker: [play] }));
        let result =
            self.launcher(Limits::default())
                .launch(&self.request(worker, Purpose::Stage, None));
        let call = self.calls(worker).pop().unwrap_or(Value::Null);
        let _ = fs::remove_file(&self.calls);
        (result, call)
    }
}

fn worker_file(env: &Env, worker: &str, name: &str) -> String {
    env.repo
        .join(".factory/workers")
        .join(worker)
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// This machine's login lasts some hours, and a worker may be busy when it ends.
#[test]
fn a_worker_whose_login_ends_goes_on_in_its_session_with_a_new_one() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new("login-ends");
    env.synced_in_process();
    let ends = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 3_600_000;
    let entry = json!({ "claudeAiOauth": { "accessToken": "token", "expiresAt": ends as u64 } });
    let security = env.bin.join("security");
    fs::write(&security, format!("#!/bin/sh\necho '{entry}'\n")).unwrap();
    fs::set_permissions(&security, fs::Permissions::from_mode(0o755)).unwrap();
    let ended = json!({ "exit": 1, "result": {
        "is_error": true, "terminal_reason": "api_error", "structured_output": null,
        "session_id": "the-session", "num_turns": 3, "total_cost_usd": 0.5,
        "result": "Failed to authenticate. API Error: 401 OAuth access token has expired.",
    } });
    let done = json!({ "result": {
        "structured_output": { "status": "done", "summary": "built" },
        "session_id": "the-session", "num_turns": 4, "total_cost_usd": 0.25,
    } });
    env.plays(json!({ "builder": [ended, done] }));
    let request = env.request("builder", Purpose::Stage, None);

    let keychain = claude_code::Keychain::new(env.claude()).asking(&security);
    let launcher = env
        .launcher(Limits::default())
        .with_sign_in(Some(claude_code::SignIn::Keychain(keychain)));
    let result = launcher.launch(&request);
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(result.unserved, None);
    assert_eq!(result.structured_output.unwrap()["summary"], "built");
    assert_eq!((result.turns, result.cost_usd), (Some(7), Some(0.75)));
    let calls = env.calls("builder");
    assert_eq!(calls.len(), 2, "{calls:?}");
    let line = result.command_line.unwrap();
    assert!(line.ends_with("--resume the-session"), "{line}");
    assert!(!line.contains("--session-id"), "{line}");

    // A token of one's own can't be renewed, so the run waits as before.
    fs::remove_file(&env.calls).unwrap();
    env.plays(json!({ "builder": [ended, done] }));
    let token = claude_code::SignIn::Token("mine".into());
    let launcher = env.launcher(Limits::default()).with_sign_in(Some(token));
    assert!(launcher.launch(&request).unserved.is_some());
    assert_eq!(env.calls("builder").len(), 1);
}

#[test]
fn who_solves_a_conflict_may_edit_what_conflicts() {
    let env = Env::new("solver");
    env.synced_in_process();
    let file = env.repo.join(".factory/workers/builder/settings.json");
    let mut own: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let deny = own["permissions"]["deny"].as_array_mut().unwrap();
    deny.push(json!("Edit(src/acceptanceTest/**)"));
    fs::write(&file, own.to_string()).unwrap();

    let mut request = env.request("builder", Purpose::Stage, None);
    request.solves = vec!["src/acceptanceTest/PriceTest.kt".into(), "docs/a.md".into()];
    fs::create_dir_all(&request.dir).unwrap();
    let arguments = env.launcher(Limits::default()).arguments(&request).unwrap();
    let given = &arguments[arguments.iter().position(|a| a == "--settings").unwrap() + 1];
    assert_eq!(Path::new(given), request.dir.join("settings.json"));
    let settings: Value = serde_json::from_str(&fs::read_to_string(given).unwrap()).unwrap();
    let rules = |which: &str| -> Vec<String> {
        let rules = settings["permissions"][which].as_array().unwrap().iter();
        rules.map(|r| r.as_str().unwrap().to_string()).collect()
    };
    for path in &request.solves {
        assert!(rules("allow").contains(&format!("Edit({path})")));
    }
    assert!(!rules("deny").contains(&"Edit(src/acceptanceTest/**)".to_string()));
    assert!(rules("deny").contains(&"Edit(.github/**)".to_string()));
    assert_eq!(settings["hooks"], own["hooks"]);
}

#[test]
fn a_person_starts_the_queue_from_the_session_with_two_words() {
    let env = Env::new("typed-start");
    env.synced_in_process();
    let origin = env.root.join("origin.git");
    let origin = origin.to_str().unwrap();
    env.git_in(&env.root, &["init", "-q", "--bare", origin]);
    env.git_in(&env.repo, &["add", "-A"]);
    env.git_in(
        &env.repo,
        &["commit", "-q", "--allow-empty", "-m", "synced"],
    );
    env.git_in(&env.repo, &["remote", "add", "origin", origin]);
    env.git_in(&env.repo, &["push", "-q", "-u", "origin", "HEAD"]);
    let elsewhere = env.root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    env.git_in(&elsewhere, &["init", "-q"]);
    // The machine's settings are in the file, and not in the session.
    let home = env.root.join("home");
    fs::create_dir_all(home.join(".config/factory")).unwrap();
    let settings = "FACTORY_PARALLEL=0\n";
    fs::write(home.join(".config/factory/queue.env"), settings).unwrap();
    let start = || {
        let mut hook = env.command(env!("CARGO_BIN_EXE_factory"), &env.repo);
        hook.args(["hook", "user-prompt"])
            .env("HOME", &home)
            .env_remove("FACTORY_SETTINGS_READ")
            .env("CLAUDECODE", "1")
            .env("CLAUDE_PROJECT_DIR", &env.repo)
            .env("AI_AGENT", "claude-code_2-1-352_harness")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut hook = hook.spawn().unwrap();
        // The session's last command was in another repository.
        let input = json!({ "session_id": "s1", "cwd": elsewhere, "prompt": "Factory start\n" });
        let mut stdin = hook.stdin.take().unwrap();
        std::io::Write::write_all(&mut stdin, input.to_string().as_bytes()).unwrap();
        drop(stdin);
        String::from_utf8(hook.wait_with_output().unwrap().stdout).unwrap()
    };
    let refused = start();
    assert!(refused.contains("ended at once"), "{refused}");
    assert!(
        refused.contains("FACTORY_PARALLEL") || refused.contains("--parallel"),
        "{refused}"
    );

    fs::write(
        home.join(".config/factory/queue.env"),
        "FACTORY_PARALLEL=2\n",
    )
    .unwrap();
    let started = start();
    assert!(
        started.contains("the person started the queue here"),
        "{started}"
    );
    // Whoever works through the queue holds this lock.
    let worked = || {
        let lock = fs::OpenOptions::new()
            .append(true)
            .open(env.repo.join(".factory/queue.lock"));
        lock.unwrap().try_lock().is_err()
    };
    assert!(worked());
    let mut stop = env.command(env!("CARGO_BIN_EXE_factory"), &env.repo);
    assert!(stop.args(["queue", "stop"]).status().unwrap().success());
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while worked() {
        assert!(std::time::Instant::now() < deadline, "it did not stop");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Every flag of DESIGN §4, in its order, for `worker` with this model and schema.
fn flags(env: &Env, worker: &str, tools: &str, model: &str, schema: &Value) -> Vec<String> {
    let mut flags: Vec<String> = [
        "-p",
        "--settings",
        &worker_file(env, worker, "settings.json"),
        "--setting-sources",
        "project,local",
        "--tools",
        tools,
        "--disallowedTools",
        "",
        "--permission-mode",
        "dontAsk",
        "--permission-prompts",
        "none",
        "--model",
        model,
        "--append-system-prompt-file",
        &worker_file(env, worker, "prompt.md"),
        "--strict-mcp-config",
        "--mcp-config",
        &worker_file(env, worker, "mcp.json"),
        "--json-schema",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    flags.push(schema.to_string());
    flags.extend(["--output-format", "stream-json", "--verbose"].map(String::from));
    flags
}

fn argv(call: &Value) -> Vec<String> {
    call["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap().to_string())
        .collect()
}

fn stage_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "status": { "type": "string", "enum": ["done"] },
            "summary": { "type": "string", "description": "What you did, and anything you could not do." },
            "skills": {
                "type": "array",
                "items": { "type": "string", "minLength": 1 },
                "description": "Only when you had to guess how a library, a tool or a convention works, because neither your instructions nor the repository says: one line each, naming what a skill should teach and what you guessed. Leave it out otherwise.",
            },
        },
        "required": ["status", "summary"],
        "additionalProperties": false,
    })
}

// ---- the command line

#[test]
fn a_stage_launch_passes_every_flag_and_the_input_on_stdin() {
    let env = Env::new("flags");
    env.synced_in_process();
    let limits = Limits {
        max_turns: Some(12),
        max_budget_usd: Some(0.5),
        max_tokens: None,
    };
    env.plays(json!({}));
    let result = env
        .launcher(limits)
        .launch(&env.request("builder", Purpose::Stage, None));
    assert_eq!(result.exit_code, 0, "{result:?}");
    let call = &env.calls("builder")[0];
    let mut expected = flags(
        &env,
        "builder",
        "Bash,Edit,Glob,Grep,Read,Skill,Write",
        "claude-haiku-5-5",
        &stage_schema(),
    );
    expected.extend(
        [
            "--max-turns",
            "12",
            "--max-budget-usd",
            "0.5",
            "--session-id",
            SESSION,
        ]
        .map(String::from),
    );
    assert_eq!(argv(call), expected);
    assert!(!argv(call).iter().any(|arg| arg == "--bare"));
    assert_eq!(call["stdin"], "Implement the ticket.\n");
    assert_eq!(call["cwd"], json!(env.repo));
    // `build` has no `x-questions`: its worker is offered only `done`.
    assert_eq!(
        stage_schema()["properties"]["status"]["enum"],
        json!(["done"])
    );
    // The audit trail's command line can be run again in a shell.
    let line = result.command_line.unwrap();
    assert!(line.contains(" -p --settings "), "{line}");
    assert!(line.contains(" --disallowedTools '' "), "{line}");
    assert!(line.contains(&format!("--session-id {SESSION}")), "{line}");
}

/// No memory of other runs (profile §9), and nothing in the background: a worker that ends its
/// turn to wait for a command has no later turn to see it in.
#[test]
fn every_launch_is_without_auto_memory_and_background_commands() {
    let told = [
        ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        ("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1"),
        ("BASH_DEFAULT_TIMEOUT_MS", "1800000"),
        ("BASH_MAX_TIMEOUT_MS", "1800000"),
    ];
    for (name, _) in told {
        assert!(
            std::env::var_os(name).is_none(),
            "the tests' own environment must not set {name}"
        );
    }
    let is_told = |call: &Value| {
        for (name, value) in told {
            assert_eq!(call["env"][name], value, "{name}");
        }
    };
    let env = Env::new("auto-memory");
    env.synced_in_process();
    let (_, call) = env.launch("builder", json!({}));
    is_told(&call);
    let resume = Resume {
        session: "c3d1f1a0-5e1b-4f5e-8a77-0d0f2bd1e5a9".into(),
        answers: Vec::new(),
    };
    let request = env.request("writer", Purpose::Stage, Some(resume));
    env.launcher(Limits::default()).launch(&request);
    is_told(&env.calls("writer")[0]);
}

#[test]
fn nothing_limits_a_worker_unless_a_person_asked_for_it() {
    let env = Env::new("limits");
    env.synced_in_process();
    let (_, call) = env.launch("builder", json!({}));
    let args = argv(&call);
    assert!(!args.iter().any(|a| a.starts_with("--max-")), "{args:?}");
}

#[test]
fn a_worker_past_its_tokens_is_stopped_while_it_works_and_has_failed() {
    let env = Env::new("tokens");
    env.synced_in_process();
    let event = |event: Value| json!({ "type": "stream_event", "event": event });
    let read = |fresh: u64, cached: u64| {
        event(json!({ "type": "message_start", "message": { "usage": {
            "input_tokens": 1,
            "cache_creation_input_tokens": fresh,
            "cache_read_input_tokens": cached,
            "output_tokens": 1,
        } } }))
    };
    let wrote = |n: u64| event(json!({ "type": "message_delta", "usage": { "output_tokens": n } }));
    // 601 and 40, then 101 and 60: what is read again from the cache is not counted.
    let stream = [
        read(600, 0),
        wrote(10),
        wrote(40),
        read(100, 9000),
        wrote(60),
    ];
    env.plays(json!({ "builder": [
        { "stream": stream },
        { "stream": stream, "sleep_ms": 60000 },
    ] }));
    let launch = |max: u64| {
        let limits = Limits {
            max_tokens: Some(max),
            ..Limits::default()
        };
        let request = env.request("builder", Purpose::Stage, None);
        env.launcher(limits).launch(&request)
    };

    let result = launch(802);
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(!result.is_error && result.structured_output.is_some());

    let started = std::time::Instant::now();
    let result = launch(801);
    assert!(
        started.elapsed().as_secs() < 30,
        "it was not left to finish"
    );
    assert!(result.is_error && !result.timed_out, "{result:?}");
    // Not the code of a signal, which would start it again as interrupted.
    assert_eq!(result.exit_code, 1);
    assert!(result.error.unwrap().contains("more than 801 tokens"));
    let args = argv(&env.calls("builder")[0]);
    assert!(args.iter().any(|arg| arg == "stream-json"), "{args:?}");
}

#[test]
fn what_a_worker_prints_is_kept_for_its_owner_and_its_tokens_are_read() {
    let env = Env::new("output");
    env.synced_in_process();
    let said = |text: &str| json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } });
    let usage = json!({
        "input_tokens": 3,
        "cache_creation_input_tokens": 700,
        "cache_read_input_tokens": 9000,
        "output_tokens": 50,
    });
    env.plays(json!({ "builder": [
        { "stream": [said("first")], "result": { "usage": usage } },
        // Killed in the middle: what it said last is no result.
        { "stream": [said("second")], "stdout": "", "exit": 143 },
    ] }));
    let request = env.request("builder", Purpose::Stage, None);
    let launcher = env.launcher(Limits::default());

    let tokens = launcher.launch(&request).tokens.unwrap();
    assert_eq!((tokens.input, tokens.cache_write), (3, 700));
    assert_eq!((tokens.cache_read, tokens.output), (9000, 50));
    let killed = launcher.launch(&request);
    assert_eq!((killed.exit_code, killed.tokens), (143, None));
    let error = killed.error.unwrap();
    assert!(
        error.starts_with("Claude Code printed no result"),
        "{error}"
    );

    let log = request.dir.join(runtime::OUTPUT);
    let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&log).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
    let kinds: Vec<Value> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["type"].clone())
        .collect();
    assert_eq!(kinds, ["assistant", "result", "assistant"]);
}

/// From the events of a run and the output of its agents to what a person reads of them.
#[test]
fn stats_and_logs_show_what_the_agents_of_a_run_did() {
    let env = Env::new("stats");
    env.synced();
    let run = env
        .ok(&["run", "start", fixture().to_str().unwrap(), "--idea", "x"])
        .trim()
        .to_string();
    let none = env.factory(&["stats"]);
    assert_eq!(none.0, 2, "{none:?}");
    let limit = json!({ "exit": 1, "result": {
        "is_error": true, "terminal_reason": "api_error", "structured_output": null,
    } });
    env.script_with(json!({ "plays": {
        "choice:foreman": [{ "result": {
            "structured_output": { "choice": "define" },
            "usage": { "input_tokens": 1500, "output_tokens": 20 },
        } }],
        "writer": [{ "stream": [
            { "type": "assistant", "message": { "content": [
                { "type": "text", "text": "I write \u{1b}[2J the ticket" },
                { "type": "tool_use", "name": "Bash", "input": { "command": "ls" } },
            ] } },
        ], "exit": limit["exit"], "result": limit["result"] }],
    } }));
    assert_eq!(env.factory(&["run", "drive", "--no-wait", &run]).0, 3);

    let shown = env.ok(&["logs", "define"]);
    assert_eq!(
        shown.lines().take(2).collect::<Vec<_>>(),
        ["I write \u{fffd}[2J the ticket", "→ Bash: ls"],
        "{shown}"
    );
    assert_eq!(shown, env.ok(&["logs", &run, "define", "--follow"]));
    let json = env.ok(&["logs", &run, "define", "--json"]);
    assert!(json.starts_with('{') && json.lines().count() == 2, "{json}");
    let (code, _, stderr) = env.factory(&["logs", &run, "build"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("these have: define"), "{stderr}");

    let stats: Value = serde_json::from_str(&env.ok(&["stats", &run, "--json"])).unwrap();
    let agents = stats["agents"].as_array().unwrap();
    let names: Vec<&Value> = agents.iter().map(|agent| &agent["name"]).collect();
    assert_eq!(names, ["foreman", "writer"]);
    assert_eq!(agents[0]["tokens"]["input"], 1500);
    assert_eq!(agents[1]["tokens"], Value::Null);
    assert_eq!(stats["stages"][0]["name"], "(choosing)");
    let tables = env.ok(&["stats", &run]);
    assert!(
        tables.contains("1.5k") && tables.contains("together"),
        "{tables}"
    );
    let csv = env.ok(&["stats", &run, "--csv"]);
    let columns = |line: &str| line.matches(',').count();
    let head = columns(csv.lines().next().unwrap());
    assert!(csv.lines().all(|line| columns(line) == head), "{csv}");

    let output = env.run_dir(&run).join("workers/define-1");
    fs::remove_file(output.join(runtime::OUTPUT)).unwrap();
    let (code, _, stderr) = env.factory(&["logs", &run, "define"]);
    assert_eq!(
        (code, stderr.as_str()),
        (1, "factory logs: no output was recorded\n")
    );
    fs::write(output.join(runtime::OUTPUT_REMOVED), "").unwrap();
    let (_, _, stderr) = env.factory(&["logs", &run, "define"]);
    assert!(stderr.contains("removed to save space"), "{stderr}");

    // A second run: now there is a list of them.
    let other = env
        .ok(&[
            "run",
            "start",
            fixture().to_str().unwrap(),
            "--idea",
            "y",
            "--ticket",
            "SR-2",
        ])
        .trim()
        .to_string();
    assert_ne!(run, other);
    let list = env.ok(&["flow"]);
    assert!(
        list.starts_with("2 runs going on, 0 tickets besides"),
        "{list}"
    );
    assert!(list.contains("SR-2"), "{list}");
    assert!(env.ok(&["flow", &run]).contains("define"));
}

#[test]
fn a_resumed_launch_names_the_session_and_passes_every_other_flag_again() {
    let env = Env::new("resume");
    env.synced_in_process();
    let resume = Resume {
        session: "c3d1f1a0-5e1b-4f5e-8a77-0d0f2bd1e5a9".into(),
        answers: vec![Answered {
            question: "Which currency?".into(),
            answer: "Euros".into(),
            notes: None,
        }],
    };
    let mut request = env.request("writer", Purpose::Stage, Some(resume));
    request.input = "Your questions were answered:\n- Euros\n".into();
    let result = env.launcher(Limits::default()).launch(&request);
    assert_eq!(result.exit_code, 0, "{result:?}");
    let call = &env.calls("writer")[0];
    let mut expected = flags(
        &env,
        "writer",
        "Edit,Glob,Grep,Read,Skill,Write",
        "haiku",
        &stage_schema(),
    );
    expected.extend(["--resume", "c3d1f1a0-5e1b-4f5e-8a77-0d0f2bd1e5a9"].map(String::from));
    assert_eq!(argv(call), expected);
    assert!(!argv(call).iter().any(|arg| arg == "--session-id"));
    assert_eq!(call["stdin"], "Your questions were answered:\n- Euros\n");
    assert_eq!(
        result.session_id.as_deref(),
        Some("c3d1f1a0-5e1b-4f5e-8a77-0d0f2bd1e5a9")
    );
}

#[test]
fn the_foremans_choice_goes_the_same_way_with_the_choice_schema() {
    let env = Env::new("choice");
    env.synced_in_process();
    env.plays(json!({
        "choice:foreman": [{ "result": { "structured_output": { "choice": "define" } } }]
    }));
    let purpose = Purpose::Choice {
        eligible: vec!["define".into(), "build".into()],
        attempt: 1,
    };
    let result =
        env.launcher(Limits::default())
            .launch(&env.request("foreman", purpose.clone(), None));
    assert_eq!(
        result.structured_output,
        Some(json!({ "choice": "define" }))
    );
    let call = &env.calls("choice:foreman")[0];
    let schema = json!({
        "type": "object",
        "properties": { "choice": { "type": "string", "enum": ["define", "build"] } },
        "required": ["choice"],
        "additionalProperties": false,
    });
    assert_eq!(
        env.request("foreman", purpose.clone(), None)
            .result_schema(),
        schema
    );
    let mut expected = flags(&env, "foreman", "Glob,Grep,Read,Skill", "haiku", &schema);
    expected.extend(["--session-id", SESSION].map(String::from));
    assert_eq!(argv(call), expected);
}

#[test]
fn a_worker_without_a_model_gets_no_model_flag() {
    let env = Env::new("no-model");
    env.synced_in_process();
    // `sync` refuses a worker without a model; a launcher reading such a file still leaves the
    // flag to Claude Code rather than passing an empty one.
    let file = env.repo.join(".factory/workers/foreman/worker.json");
    let mut launch: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    launch["model"] = json!("");
    fs::write(&file, launch.to_string()).unwrap();
    let args = env
        .launcher(Limits::default())
        .arguments(&env.request("foreman", Purpose::Stage, None))
        .unwrap();
    assert!(!args.iter().any(|arg| arg == "--model"), "{args:?}");
}

// ---- the result

#[test]
fn a_successful_result_gives_output_cost_turns_session_and_denials() {
    let env = Env::new("success");
    env.synced_in_process();
    let (result, _) = env.launch(
        "builder",
        json!({ "result": {
            "structured_output": { "status": "done", "summary": "built" },
            "total_cost_usd": 0.125,
            "num_turns": 7,
            "duration_ms": 61_500,
            "permission_denials": [
                { "tool_name": "Bash", "tool_use_id": "t1", "tool_input": { "command": "git commit -m x" } },
                { "tool_name": "Write", "tool_use_id": "t2", "tool_input": { "file_path": "/x", "content": "y".repeat(1000) } }
            ]
        } }),
    );
    assert_eq!(result.exit_code, 0);
    assert!(!result.is_error);
    assert_eq!(
        result.structured_output,
        Some(json!({ "status": "done", "summary": "built" }))
    );
    assert_eq!(result.cost_usd, Some(0.125));
    assert_eq!(result.turns, Some(7));
    assert_eq!(result.millis, Some(61_500));
    assert_eq!(result.session_id.as_deref(), Some(SESSION));
    assert_eq!(result.error, None);
    assert_eq!(result.denials.len(), 2);
    assert_eq!(result.denials[0].tool, "Bash");
    assert_eq!(result.denials[0].input, r#"{"command":"git commit -m x"}"#);
    assert_eq!(result.denials[1].tool, "Write");
    assert!(result.denials[1].input.chars().count() <= 301);
    assert!(result.denials[1].input.ends_with('…'));
    assert_eq!(result.message, None, "no `result` text, no message");

    // With a schema, `result` is the structured output again: no message of its own.
    let (result, _) = env.launch(
        "builder",
        json!({ "result": {
            "structured_output": { "status": "done", "summary": "built" },
            "result": "{\"status\":\"done\",\"summary\":\"built\"}"
        } }),
    );
    assert_eq!(result.message, None);
    // A worker that ended without its result said why in its last message.
    let (result, _) = env.launch(
        "builder",
        json!({ "result": { "structured_output": null, "result": "The shell is off, so I stopped." } }),
    );
    assert_eq!(
        result.message.as_deref(),
        Some("The shell is off, so I stopped.")
    );
}

#[test]
fn a_result_without_duration_ms_has_no_millis() {
    let env = Env::new("no-duration");
    env.synced_in_process();
    let (result, _) = env.launch(
        "builder",
        json!({ "result": {
            "structured_output": { "status": "done", "summary": "built" },
            // The test worker always reports one; null is how a result leaves it out.
            "duration_ms": null
        } }),
    );
    assert_eq!(result.millis, None);
}

#[test]
fn the_session_claude_code_reports_wins_over_the_one_passed() {
    let env = Env::new("session");
    env.synced_in_process();
    let (result, call) = env.launch(
        "builder",
        json!({ "result": { "session_id": "9d2b6f3e-0c4a-4f6e-b1d2-7a8c9e0f1a2b" } }),
    );
    assert!(argv(&call).contains(&SESSION.to_string()));
    assert_eq!(
        result.session_id.as_deref(),
        Some("9d2b6f3e-0c4a-4f6e-b1d2-7a8c9e0f1a2b")
    );
}

#[test]
fn is_error_and_a_null_structured_output_say_why() {
    let env = Env::new("errors");
    env.synced_in_process();
    let (result, _) = env.launch(
        "builder",
        json!({ "result": {
            "is_error": true,
            "subtype": "error_max_turns",
            "errors": ["Reached maximum number of turns (100)"],
            "structured_output": null
        } }),
    );
    assert!(result.is_error);
    assert_eq!(result.structured_output, None);
    assert_eq!(
        result.error.as_deref(),
        Some("Claude Code ended with `error_max_turns`: Reached maximum number of turns (100)")
    );

    let (result, _) = env.launch(
        "builder",
        json!({ "result": { "structured_output": null } }),
    );
    assert_eq!(result.exit_code, 0);
    assert!(!result.is_error);
    assert_eq!(result.structured_output, None);
    assert_eq!(
        result.error.as_deref(),
        Some("Claude Code ended with `success` but `structured_output` is null")
    );
}

#[test]
fn empty_stdout_is_a_failure_with_claude_codes_reason_and_exit_143_an_interruption() {
    let env = Env::new("empty");
    env.synced_in_process();
    let (result, _) = env.launch(
        "builder",
        json!({ "stdout": "", "shell": "echo 'Error: Session ID 0b7e4a52 is already in use.' >&2", "exit": 1 }),
    );
    assert_eq!(result.exit_code, 1);
    assert_eq!(result.structured_output, None);
    assert_eq!(
        result.error.as_deref(),
        Some("Claude Code printed no result"),
        "the fake's own stderr went to the shell play, not to the launcher"
    );

    let (result, _) = env.launch("builder", json!({ "stdout": "", "exit": 143 }));
    assert_eq!(result.exit_code, 143);
    assert!(!result.timed_out);
    assert_eq!(result.structured_output, None);

    let (result, _) = env.launch("builder", json!({ "stdout": "[1, 2]\n" }));
    assert_eq!(
        result.error.as_deref(),
        Some("Claude Code's stdout is not one JSON object")
    );
}

#[test]
fn claude_codes_stderr_names_why_there_is_no_result() {
    let env = Env::new("stderr");
    env.synced_in_process();
    // The fake prints its own error on stderr when the script has no play for a choice.
    let purpose = Purpose::Choice {
        eligible: vec!["build".into()],
        attempt: 1,
    };
    let result = env
        .launcher(Limits::default())
        .launch(&env.request("foreman", purpose, None));
    assert_eq!(result.exit_code, 1);
    assert_eq!(
        result.error.as_deref(),
        Some(
            "Claude Code printed no result; stderr: factory-test-worker: no play for choice:foreman"
        )
    );
    let log = fs::read_to_string(env.root.join("workers/build-1/stderr.log")).unwrap();
    assert!(log.contains("no play for choice:foreman"), "{log}");
}

#[test]
fn a_worker_file_that_no_longer_matches_the_lock_is_not_launched() {
    let env = Env::new("stale");
    env.synced_in_process();
    let prompt = env.repo.join(".factory/workers/builder/prompt.md");
    fs::write(&prompt, "Do whatever you like.\n").unwrap();
    let (result, call) = env.launch("builder", json!({}));
    assert_eq!(call, Value::Null, "claude was never started");
    assert_ne!(result.exit_code, 0);
    let error = result.error.unwrap();
    assert!(
        error.contains(".factory/workers/builder/prompt.md: changed"),
        "{error}"
    );
    assert!(error.contains("factory sync"), "{error}");
    // Another worker's files are still fine.
    let (result, _) = env.launch("writer", json!({}));
    assert_eq!(result.exit_code, 0, "{result:?}");
}

#[test]
fn a_run_that_keeps_its_copy_says_the_copy_was_changed_not_to_sync_again() {
    let env = Env::new("stale-kept");
    env.synced_in_process();
    let prompt = env.repo.join(".factory/workers/builder/prompt.md");
    fs::write(&prompt, "Do whatever you like.\n").unwrap();
    let result = env
        .launcher(Limits::default())
        .with_kept_copy()
        .launch(&env.request("builder", Purpose::Stage, None));
    assert_ne!(result.exit_code, 0);
    assert_eq!(
        result.error.unwrap(),
        "the files of this run were changed after it started (.factory/workers/builder/prompt.md: changed); start a new run"
    );
}

#[test]
fn the_pinned_minor_passes_at_the_pinned_patch_or_a_newer_one() {
    let env = Env::new("version");
    let installed = claude_code::check_version(&env.claude()).unwrap();
    assert_eq!(installed.version, "2.1.352");
    assert_eq!(installed.warning(), None);

    env.script_with(json!({ "plays": {}, "version": "2.1.353" }));
    let installed = claude_code::check_version(&env.claude()).unwrap();
    assert_eq!(installed.version, "2.1.353");
    assert_eq!(
        installed.warning().as_deref(),
        Some(
            "checked against Claude Code 2.1.352, running 2.1.353: a newer patch, so going on; install 2.1.352 if a worker misbehaves"
        )
    );

    for version in ["2.1.351", "2.2.0", "3.0.0", "2.1", "2.1.352-beta"] {
        env.script_with(json!({ "plays": {}, "version": version }));
        let refused = claude_code::check_version(&env.claude()).unwrap_err();
        let expected = if version.split('.').count() == 3
            && version.split('.').all(|p| p.parse::<u64>().is_ok())
        {
            format!(
                "Claude Code {version} is installed; these tools need 2.1.352 or a newer 2.1 patch"
            )
        } else {
            format!(
                "`{} --version` printed `{version} (Claude Code)`, not a version; these tools need Claude Code 2.1.352 or a newer 2.1 patch",
                env.claude().display()
            )
        };
        assert_eq!(refused, expected, "{version}");
    }
    env.script_with(json!({ "plays": {}, "version": "garbage" }));
    let refused = claude_code::check_version(&env.claude()).unwrap_err();
    assert_eq!(
        refused,
        format!(
            "`{} --version` printed `garbage (Claude Code)`, not a version; these tools need Claude Code 2.1.352 or a newer 2.1 patch",
            env.claude().display()
        )
    );
    let missing = claude_code::check_version(&env.root.join("nowhere/claude")).unwrap_err();
    assert!(missing.contains("was not found"), "{missing}");
}

#[test]
fn synced_write_rules_cover_what_each_worker_may_write() {
    let env = Env::new("rules");
    env.synced_in_process();
    let rules =
        claude_code::SyncedWriteRules::load(&env.repo, ["builder", "writer", "reviewer"]).unwrap();
    assert!(rules.covers("builder", "src/price.txt"));
    assert!(!rules.covers("builder", "docs/ticket.md"));
    assert!(rules.covers("writer", "docs/ticket.md"));
    assert!(!rules.covers("reviewer", "src/price.txt"));
    assert!(!rules.covers("nobody", "src/price.txt"));
}

// ---- factory sync, run start and a whole run

#[test]
fn sync_writes_the_files_and_refuses_another_claude_code() {
    let env = Env::new("sync");
    let fixture = fixture();
    let out = env.ok(&["sync", fixture.to_str().unwrap()]);
    assert!(
        out.starts_with(&format!(
            "synced mini-factory 1.0.0 into {}\nwritten:\n",
            env.repo.display()
        )),
        "{out}"
    );
    assert!(
        out.contains("  .factory/workers/builder/prompt.md\n"),
        "{out}"
    );
    assert!(
        out.contains("  .claude/skills/house-style/SKILL.md\n"),
        "{out}"
    );
    assert!(out.ends_with("now commit .claude/ (`git add .claude && git commit`): a run's worktree has only what is committed\n"), "{out}");
    assert!(env.repo.join(".factory/sync.lock").is_file());
    // `git add .` after a sync must not pick up the workers' files.
    let exclude = fs::read_to_string(env.repo.join(".git/info/exclude")).unwrap();
    assert!(exclude.lines().any(|l| l == ".factory/"), "{exclude}");
    let same = env.ok(&["sync", fixture.to_str().unwrap()]);
    assert_eq!(
        same,
        format!(
            "mini-factory 1.0.0 is already synced into {}: nothing changed\n",
            env.repo.display()
        )
    );
    // A sync that changes one file lists that file only.
    fs::write(env.repo.join(".claude/commands/gate.md"), "edited\n").unwrap();
    let one = env.ok(&["sync", fixture.to_str().unwrap()]);
    assert_eq!(
        one,
        format!(
            "synced mini-factory 1.0.0 into {}\nwritten:\n  .claude/commands/gate.md\nnow commit .claude/ (`git add .claude && git commit`): a run's worktree has only what is committed\n",
            env.repo.display()
        )
    );
    let again = fs::read_to_string(env.repo.join(".git/info/exclude")).unwrap();
    assert_eq!(again, exclude, "added once");
    assert_eq!(env.git(&["status", "--porcelain", "--", ".factory"]), "");

    env.script_with(json!({ "plays": {}, "version": "2.0.0" }));
    let (code, _, stderr) = env.factory(&["sync", fixture.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert_eq!(
        stderr,
        "factory sync: Claude Code 2.0.0 is installed; these tools need 2.1.352 or a newer 2.1 patch\n"
    );

    let (code, _, stderr) = env.factory(&["sync", env.root.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
}

#[test]
fn start_refuses_synced_files_that_are_not_committed_or_not_this_factory() {
    let env = Env::new("start-refusals");
    let fixture = fixture();
    let fixture = fixture.to_str().unwrap();
    env.ok(&["sync", fixture]);
    let (code, _, stderr) = env.factory(&["run", "start", fixture, "--idea", "x"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("commit the synced files first"), "{stderr}");
    assert!(stderr.contains(".claude/"), "{stderr}");

    env.git(&["add", ".claude"]);
    env.git(&["commit", "-q", "-m", "factory sync"]);
    fs::write(env.repo.join(".claude/commands/gate.md"), "changed\n").unwrap();
    let (code, _, stderr) = env.factory(&["run", "start", fixture, "--idea", "x"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains(".claude/commands/gate.md: changed"),
        "{stderr}"
    );
    env.git(&["checkout", "-q", "--", ".claude"]);

    // Records written for another version of the factory.
    for path in [".factory/sync.lock", ".claude/factory.json"] {
        let path = env.repo.join(path);
        let mut record: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        record["factory"]["version"] = json!("0.9.0");
        fs::write(&path, record.to_string()).unwrap();
    }
    let (code, _, stderr) = env.factory(&["run", "start", fixture, "--idea", "x"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("synced for mini-factory 0.9.0, not mini-factory 1.0.0"),
        "{stderr}"
    );
}

#[test]
fn start_without_a_factory_takes_the_one_last_synced_and_says_what_is_next() {
    let env = Env::new("start-synced");
    // Never synced: no factory to take.
    let (code, _, stderr) = env.factory(&["run", "start", "--idea", "x"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("give the factory directory or run `factory sync <factory>`"),
        "{stderr}"
    );
    // With a factory and no sync, `drive` needs a sync first.
    let (code, stdout, stderr) =
        env.factory(&["run", "start", fixture().to_str().unwrap(), "--idea", "x"]);
    assert_eq!(code, 0, "{stderr}");
    let first = stdout.trim();
    assert!(!first.is_empty());
    assert_eq!(
        stderr,
        "next: run `factory sync <factory>`, commit `.claude/`, and start a new run; this run can only be driven with --launcher\n"
    );

    env.synced();
    let (code, stdout, stderr) = env.factory(&["run", "start", "--idea", "Show prices."]);
    assert_eq!(code, 0, "{stderr}");
    let run = stdout.trim();
    assert_eq!(stderr, format!("next: factory run drive {run}\n"));
    let created = &env.of(run, "run-created")[0];
    assert_eq!(
        created["factory"]["ref"],
        json!(fs::canonicalize(fixture()).unwrap())
    );

    // A lock from before sync recorded the factory's path.
    let lock_path = env.repo.join(".factory/sync.lock");
    let mut lock: Value = serde_json::from_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
    lock["factory"].as_object_mut().unwrap().remove("path");
    fs::write(&lock_path, lock.to_string()).unwrap();
    let (code, _, stderr) = env.factory(&["run", "start", "--idea", "x"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("give the factory directory or run `factory sync <factory>`"),
        "{stderr}"
    );
}

#[test]
fn drive_refuses_another_claude_code_before_any_worker_starts() {
    let env = Env::new("drive-version");
    env.synced();
    let run = env
        .ok(&["run", "start", fixture().to_str().unwrap(), "--idea", "x"])
        .trim()
        .to_string();
    env.script_with(json!({ "plays": {}, "version": "2.1.351" }));
    let (code, _, stderr) = env.factory(&["run", "drive", &run]);
    assert_eq!(code, 2, "{stderr}");
    assert_eq!(
        stderr,
        "factory run drive: Claude Code 2.1.351 is installed; these tools need 2.1.352 or a newer 2.1 patch\n"
    );
    assert_eq!(env.calls("choice:foreman"), Vec::<Value>::new());
}

#[test]
fn a_usage_limit_interrupts_a_run_with_its_reason_and_costs_no_round() {
    let env = Env::new("usage-limit");
    env.synced();
    let run = env
        .ok(&["run", "start", fixture().to_str().unwrap(), "--idea", "x"])
        .trim()
        .to_string();
    // What Claude Code 2.1.356 printed when the API answered 429 with the plan's headers.
    let said = "You've hit your 5-hour limit · resets 9:04am (UTC)";
    let limit = json!({ "exit": 1, "result": {
        "is_error": true,
        "terminal_reason": "api_error",
        "api_error_status": 429,
        "result": said,
        "structured_output": null
    } });
    let define = json!({ "result": { "structured_output": { "choice": "define" } } });
    env.script_with(json!({ "plays": {
        "choice:foreman": [limit, define],
        "writer": [limit],
    } }));
    let stopped =
        format!("factory run: interrupted ({said}); go on with `factory run resume {run}`\n");
    // More often than the stage has rounds: the limit says nothing about the work.
    for command in ["drive", "resume", "resume", "resume", "resume"] {
        let (code, _, stderr) = env.factory(&["run", command, "--no-wait", &run]);
        assert_eq!(code, 3, "{command}: {stderr}");
        assert!(stderr.ends_with(&stopped), "{command}: {stderr}");
        let shown = env.ok(&["run", "status", &run]);
        assert!(
            shown.starts_with(&format!(
                "run {run}: interrupted ({said}): go on with `factory run resume {run}`\n"
            )),
            "{shown}"
        );
    }
    let rounds: Vec<Value> = env
        .of(&run, "stage-started")
        .iter()
        .map(|start| start["round"].clone())
        .collect();
    assert_eq!(rounds, [1, 1, 1, 1]);
}

#[test]
fn a_newer_patch_warns_and_is_recorded_in_the_lock_and_once_per_drive() {
    let env = Env::new("newer-patch");
    env.script_with(json!({ "plays": {}, "version": "2.1.353" }));
    let warning = "checked against Claude Code 2.1.352, running 2.1.353: a newer patch, so going on; install 2.1.352 if a worker misbehaves";
    let (code, _, stderr) = env.factory(&["sync", fixture().to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stderr, format!("factory sync: warning: {warning}\n"));
    let lock: Value =
        serde_json::from_str(&fs::read_to_string(env.repo.join(".factory/sync.lock")).unwrap())
            .unwrap();
    assert_eq!(lock["claudeCode"], "2.1.353");
    assert_eq!(lock["claudeCodeCheckedAgainst"], "2.1.352");
    env.git(&["add", ".claude"]);
    env.git(&["commit", "-q", "-m", "factory sync"]);

    let run = env
        .ok(&["run", "start", fixture().to_str().unwrap(), "--idea", "x"])
        .trim()
        .to_string();
    // The foreman never chooses; stopping at its escalation fails the run.
    let (mut driver, _, err) = env.spawn(&["run", "drive", &run]);
    let started = Instant::now();
    let escalation = loop {
        let open: Value =
            serde_json::from_str(&env.ok(&["run", "questions", &run, "--json"])).unwrap();
        if let Some(item) = open.as_array().and_then(|open| open.first()) {
            break item["id"].as_str().unwrap().to_string();
        }
        assert!(started.elapsed() < DEADLINE, "no escalation");
        std::thread::sleep(Duration::from_millis(50));
    };
    env.ok(&["run", "answer", &escalation, "stop"]);
    assert_eq!(driver.wait().unwrap().code(), Some(1));
    let stderr = fs::read_to_string(&err).unwrap();
    assert_eq!(
        stderr.lines().next(),
        Some(format!("factory run drive: warning: {warning}").as_str()),
        "{stderr}"
    );
    assert_eq!(
        env.of(&run, "worker-program"),
        vec![json!({
            "at": env.of(&run, "worker-program")[0]["at"],
            "type": "worker-program",
            "program": "claude",
            "version": "2.1.353",
            "checked_against": "2.1.352",
        })]
    );

    // A finished run is not driven again: no check, no event.
    env.script_with(json!({ "plays": {}, "version": "2.0.0" }));
    for command in ["drive", "resume"] {
        let (code, stdout, stderr) = env.factory(&["run", command, &run]);
        assert_eq!(code, 1, "{stderr}");
        assert_eq!(stdout, "");
        let failed = stderr
            .strip_prefix(&format!(
                "factory run {command}: run {run} has already failed: "
            ))
            .unwrap_or_else(|| panic!("{stderr}"));
        assert!(
            failed.ends_with("; nothing to drive\n") && failed.lines().count() == 1,
            "{stderr}"
        );
    }
    assert_eq!(env.of(&run, "worker-program").len(), 1);
}

#[test]
fn a_synced_run_goes_to_done_through_a_question_and_a_write_outside_the_rules() {
    let env = Env::new("whole-run");
    env.synced();
    let summary = "Wrote two tickets:\nT-1: Show the price in euros.\nT-2: Round to cents.";
    let reported = "5f0c2a7e-8b1d-4c3e-9f4a-2b6d8e0c1a3f";
    env.plays(json!({
        "choice:foreman": [{ "result": { "structured_output": { "choice": "define" } } }],
        "writer": [
            { "write": { "docs/ticket.md": "draft\n" },
              "result": { "structured_output": { "status": "questions", "questions": ["Which currency?"] },
                          "session_id": reported } },
            { "write": { "docs/ticket.md": "T-1, T-2\n" },
              "result": { "structured_output": { "status": "done", "summary": summary } } }
        ],
        "builder": [
            { "write": { "src/price.txt": "1.00\n", "notes.txt": "not mine to write\n" } },
            { "write": { "src/price.txt": "1.00 EUR\n" },
              "result": { "permission_denials": [
                  { "tool_name": "Bash", "tool_use_id": "t1", "tool_input": { "command": "git commit -am done" } }
              ] } }
        ],
        "reviewer": [
            { "orf": [{ "type": "comment", "comment": { "id": "c-1", "kind": "note", "body": "Fine." } }] }
        ],
    }));
    let fixture = fixture();
    let run = env
        .ok(&[
            "run",
            "start",
            fixture.to_str().unwrap(),
            "--idea",
            "Show prices in euros.",
        ])
        .trim()
        .to_string();
    let (mut driver, out, err) = env.spawn(&[
        "run",
        "drive",
        &run,
        "--max-turns",
        "20",
        "--max-budget-usd",
        "1.5",
    ]);

    let started = Instant::now();
    let question = loop {
        let open: Value =
            serde_json::from_str(&env.ok(&["run", "questions", &run, "--json"])).unwrap();
        if open.as_array().is_some_and(|open| !open.is_empty()) {
            break open[0].clone();
        }
        assert!(
            started.elapsed() < DEADLINE,
            "no question: {}\n{}",
            fs::read_to_string(&out).unwrap(),
            fs::read_to_string(&err).unwrap()
        );
        assert!(
            driver.try_wait().unwrap().is_none(),
            "{}",
            fs::read_to_string(&err).unwrap()
        );
        sleep(Duration::from_millis(20));
    };
    assert_eq!(question["prompt"], "Which currency?");
    env.ok(&["run", "answer", question["id"].as_str().unwrap(), "Euros"]);
    let status = loop {
        if let Some(status) = driver.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > DEADLINE {
            let _ = driver.kill();
            panic!(
                "the driver did not end: {}",
                fs::read_to_string(&out).unwrap()
            );
        }
        sleep(Duration::from_millis(20));
    };
    let (stdout, stderr) = (
        fs::read_to_string(&out).unwrap(),
        fs::read_to_string(&err).unwrap(),
    );
    assert_eq!(status.code(), Some(0), "{stdout}\n{stderr}");

    // The question: the session Claude Code reported goes on, with the answer on stdin.
    let writer = env.calls("writer");
    assert_eq!(writer.len(), 2);
    let first = argv(&writer[0]);
    assert!(first.contains(&"--session-id".to_string()));
    let second = argv(&writer[1]);
    let at = second
        .iter()
        .position(|a| a == "--resume")
        .expect("resumed");
    assert_eq!(second[at + 1], reported);
    assert!(!second.contains(&"--session-id".to_string()));
    assert!(
        writer[1]["stdin"].as_str().unwrap().contains("Euros"),
        "{}",
        writer[1]["stdin"]
    );
    for call in [&writer[0], &writer[1]] {
        let args = argv(call);
        let at = args.iter().position(|a| a == "--max-turns").unwrap();
        assert_eq!(
            args[at..at + 4],
            ["--max-turns", "20", "--max-budget-usd", "1.5"]
        );
        assert_eq!(call["cwd"], json!(env.run_dir(&run).join("worktree")));
    }

    // The writer has no shell, so it is told nothing of one; the builder has.
    let told = writer[0]["stdin"].as_str().unwrap();
    assert!(
        !told.contains("## The shell") && !told.contains("git diff"),
        "{told}"
    );
    let builder = env.calls("builder");
    let told = builder[0]["stdin"].as_str().unwrap();
    assert!(
        told.contains("## The shell") && told.contains("factory work rm <path>"),
        "{told}"
    );
    assert!(told.contains("git diff"), "{told}");

    // The write outside the builder's rules failed its stage and is gone.
    let rejected = env.of(&run, "work-rejected");
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert_eq!(rejected[0]["stages"], json!(["build"]));
    assert_eq!(rejected[0]["paths"], json!(["notes.txt"]));
    let worktree = env.run_dir(&run).join("worktree");
    assert!(!worktree.join("notes.txt").exists());
    let branch = format!("factory/{run}");
    let files = env.git(&["ls-tree", "-r", "--name-only", &branch]);
    assert!(!files.contains("notes.txt"), "{files}");
    assert!(files.contains("src/price.txt"), "{files}");
    assert_eq!(
        env.git(&["show", &format!("{branch}:src/price.txt")]),
        "1.00 EUR\n"
    );
    assert!(files.contains("docs/ticket.md"), "{files}");

    // Every exit has its cost and turns; the builder's denial is in the events.
    let exits = env.of(&run, "worker-exited");
    assert_eq!(exits.len(), 5, "{exits:?}");
    for exit in &exits {
        assert_eq!(exit["cost_usd"], 0.02, "{exit}");
        assert_eq!(exit["turns"], 2, "{exit}");
        assert!(
            exit["command_line"]
                .as_str()
                .unwrap()
                .contains(" -p --settings "),
            "{exit}"
        );
    }
    assert_eq!(exits[0]["session"], reported);
    let denied: Vec<&Value> = exits
        .iter()
        .filter(|e| e.get("denials").is_some())
        .collect();
    assert_eq!(denied.len(), 1);
    assert_eq!(
        denied[0]["denials"],
        json!([{ "tool": "Bash", "input": r#"{"command":"git commit -am done"}"# }])
    );
    assert!(stdout.contains("1 tool calls denied"), "{stdout}");

    // The reviewer found `factory` on its PATH and wrote as itself.
    let review: Vec<Value> = env
        .git(&["show", &format!("refs/orf/{run}:review.jsonl")])
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let comment = review
        .iter()
        .find(|e| e["type"] == "comment")
        .expect("the reviewer's comment");
    assert_eq!(comment["actor"]["name"], "reviewer");
    assert_eq!(comment["comment"]["body"], "Fine.");

    // `run status` keeps the whole summary.
    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.contains(
            "summaries:\n  define, round 1:\n    Wrote two tickets:\n    T-1: Show the price in euros.\n    T-2: Round to cents.\n"
        ),
        "{status}"
    );
}

#[test]
fn work_rm_deletes_only_what_the_worker_may_write_and_nothing_when_one_path_is_refused() {
    let env = Env::new("work-rm");
    fs::create_dir_all(env.repo.join("src")).unwrap();
    fs::write(env.repo.join("src/old.txt"), "old\n").unwrap();
    fs::write(env.repo.join("src/keep.txt"), "keep\n").unwrap();
    env.git(&["add", "src"]);
    env.git(&["commit", "-q", "-m", "sources"]);
    env.synced();
    env.plays(json!({
        "choice:foreman": [{ "result": { "structured_output": { "choice": "build" } } }],
        "builder": [{
            "write": { "src/probe.txt": "probe\n" },
            "shell": "ln -s ../.. src/up",
            "factory": [
                ["work", "rm", "src/keep.txt", "README.md"],
                ["work", "rm", "../run.json"],
                ["work", "rm", ".claude/settings.json"],
                ["work", "rm", "src/up/run.json"],
                ["work", "rm", "src/probe.txt", "src/old.txt", "src/up"]
            ]
        }],
    }));
    let fixture = fixture();
    let run = env
        .ok(&[
            "run",
            "start",
            fixture.to_str().unwrap(),
            "--idea",
            "Tidy up.",
        ])
        .trim()
        .to_string();
    let (code, stdout, stderr) = env.factory(&["run", "drive", &run]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");

    let calls = env.calls("factory:builder");
    assert_eq!(calls.len(), 5, "{calls:?}");
    let said = |n: usize| {
        (
            calls[n]["code"].as_i64().unwrap(),
            calls[n]["stdout"].as_str().unwrap().to_string(),
            calls[n]["stderr"].as_str().unwrap().to_string(),
        )
    };
    let (code, _, stderr) = said(0);
    assert_eq!(code, 1);
    assert!(stderr.contains("nothing was deleted"), "{stderr}");
    assert!(
        stderr.contains("README.md: no write rule of `builder` covers README.md"),
        "{stderr}"
    );
    assert!(!stderr.contains("src/keep.txt:"), "{stderr}");
    let (code, _, stderr) = said(1);
    assert_eq!(code, 1);
    assert!(stderr.contains("outside the run's worktree"), "{stderr}");
    let (code, _, stderr) = said(2);
    assert_eq!(code, 1);
    assert!(
        stderr.contains(".claude is not a worker's to delete from"),
        "{stderr}"
    );
    let (code, _, stderr) = said(3);
    assert_eq!(code, 1);
    assert!(stderr.contains("outside the run's worktree"), "{stderr}");
    let (code, stdout, stderr) = said(4);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        "removed src/probe.txt\nremoved src/old.txt\nremoved src/up\n"
    );
    assert!(env.run_dir(&run).join("run.json").exists());

    // The deletion is in the quiet point's commit; what was refused is still there.
    let branch = format!("factory/{run}");
    let files = env.git(&["ls-tree", "-r", "--name-only", &branch]);
    assert!(
        files.contains("src/keep.txt") && files.contains("README.md"),
        "{files}"
    );
    assert!(
        !files.contains("src/old.txt") && !files.contains("src/probe.txt"),
        "{files}"
    );
    assert!(!files.contains("src/up"), "{files}");
    let commit = env.git(&["show", "--name-status", "--format=%s", &branch]);
    assert!(commit.contains("D\tsrc/old.txt"), "{commit}");

    let (code, stdout, stderr) = env.factory(&["work", "rm", "README.md"]);
    assert_eq!(code, 2, "{stdout}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(
        stderr.starts_with("factory work rm: this command is for workers"),
        "{stderr}"
    );
    assert!(env.repo.join("README.md").exists());
}

#[test]
fn resume_without_limits_keeps_the_ones_the_last_drive_was_given() {
    let env = Env::new("resume-limits");
    env.synced();
    env.plays(json!({
        "choice:foreman": [{ "result": { "structured_output": { "choice": "build" } } }],
        "builder": [{ "exit": 143, "stdout": "" }, {}],
    }));
    let fixture = fixture();
    let run = env
        .ok(&[
            "run",
            "start",
            fixture.to_str().unwrap(),
            "--idea",
            "Euros.",
        ])
        .trim()
        .to_string();
    let limits = [
        "--max-turns",
        "20",
        "--max-budget-usd",
        "1.5",
        "--worker-timeout",
        "120",
    ];
    let mut args = vec!["run", "drive", run.as_str()];
    args.extend(limits);
    let (code, stdout, stderr) = env.factory(&args);
    assert_eq!(code, 3, "{stdout}\n{stderr}");
    assert_eq!(
        stderr.trim(),
        format!("factory run: interrupted; go on with `factory run resume {run}`")
    );
    let (code, stdout, stderr) = env.factory(&["run", "resume", &run]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");

    let builder = env.calls("builder");
    assert_eq!(builder.len(), 2);
    for call in &builder {
        let args = argv(call);
        let at = args.iter().position(|a| a == "--max-turns").unwrap();
        assert_eq!(
            args[at..at + 4],
            ["--max-turns", "20", "--max-budget-usd", "1.5"]
        );
    }
    let drives = env.of(&run, "drive-started");
    assert_eq!(drives.len(), 2, "{drives:?}");
    for (drive, resume) in drives.iter().zip([false, true]) {
        assert_eq!(drive["resume"], resume);
        assert_eq!(drive["max_turns"], 20);
        assert_eq!(drive["max_budget_usd"], 1.5);
        assert_eq!(drive["worker_timeout"], 120.0);
        assert!(drive.get("launcher").is_none());
    }
    assert!(
        stdout.contains("drive-started (resume): worker timeout 120 s, max 20 turns, max 1.5 USD"),
        "{stdout}"
    );
}

// ---- the committed record and a fresh clone

/// The case found by hand: `.factory/` isn't committed, so a clone has no `sync.lock`.
#[test]
fn a_fresh_clone_of_a_synced_repository_syncs_without_a_change_and_starts_a_run() {
    let env = Env::new("clone");
    env.synced();
    let record = env.git(&["ls-files", ".claude/factory.json"]);
    assert_eq!(record, ".claude/factory.json\n", "the record is committed");
    let clone = env.clone("clone");
    let fixture = fixture();
    let fixture = fixture.to_str().unwrap();

    let (code, _, stderr) = env.factory_in(&clone, &["run", "start", fixture, "--idea", "x"]);
    assert_eq!(code, 2, "{stderr}");
    assert_eq!(
        stderr,
        "factory run start: this repository was synced, but never on this machine: run `factory sync <factory>`\n"
    );

    let (code, stdout, stderr) = env.factory_in(&clone, &["sync", fixture]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    // Only the workers' files are new here, and they are not committed: nothing to commit.
    assert!(stdout.contains("written:\n"), "{stdout}");
    for line in stdout.lines().filter(|l| l.starts_with("  ")) {
        assert!(line.starts_with("  .factory/workers/"), "{stdout}");
    }
    assert!(!stdout.contains("commit"), "{stdout}");
    assert_eq!(env.git_in(&clone, &["status", "--porcelain"]), "");

    let (code, stdout, stderr) = env.factory_in(&clone, &["run", "start", "--idea", "x"]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert_eq!(
        stderr,
        format!("next: factory run drive {}\n", stdout.trim())
    );
    assert!(clone.join(".factory/runs").join(stdout.trim()).is_dir());
}

#[test]
fn a_clone_whose_synced_files_were_edited_by_hand_is_caught() {
    let env = Env::new("clone-edited");
    env.synced();
    fs::write(env.repo.join(".claude/commands/gate.md"), "mine\n").unwrap();
    env.git(&["commit", "-q", "-am", "edit a synced file by hand"]);
    let fixture = fixture();
    let fixture = fixture.to_str().unwrap();

    // Synced there: sync puts its file back, and the run refuses until that is committed.
    let clone = env.clone("clone-a");
    env.factory_in(&clone, &["sync", fixture]);
    assert_eq!(
        env.git_in(&clone, &["status", "--porcelain"]),
        " M .claude/commands/gate.md\n"
    );
    let (code, _, stderr) = env.factory_in(&clone, &["run", "start", "--idea", "x"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("commit the synced files first"), "{stderr}");
    assert!(stderr.contains(".claude/commands/gate.md"), "{stderr}");

    // Edited after the sync there: the record catches it.
    env.git_in(&clone, &["checkout", "-q", "--", ".claude"]);
    let (code, _, stderr) = env.factory_in(&clone, &["run", "start", "--idea", "x"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains(".claude/commands/gate.md: changed"),
        "{stderr}"
    );
}

#[test]
fn a_repository_synced_with_the_old_layout_moves_to_the_new_one() {
    let env = Env::new("old-layout");
    env.synced();
    let read = |path: &str| -> Value {
        serde_json::from_str(&fs::read_to_string(env.repo.join(path)).unwrap()).unwrap()
    };
    // What a sync before `.claude/factory.json` left: one lock with everything in it.
    let record = read(".claude/factory.json");
    let mut lock = read(".factory/sync.lock");
    lock["skillSources"] = record["skillSources"].clone();
    lock["settingsDeny"] = record["settingsDeny"].clone();
    for (path, hash) in record["files"].as_object().unwrap() {
        lock["files"][path] = hash.clone();
    }
    fs::write(env.repo.join(".factory/sync.lock"), lock.to_string()).unwrap();
    env.git(&["rm", "-q", ".claude/factory.json"]);
    env.git(&["commit", "-q", "-m", "as before the record"]);

    let (code, _, stderr) = env.factory(&["run", "start", "--idea", "x"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("older layout"), "{stderr}");
    assert!(stderr.contains("run `factory sync <factory>`"), "{stderr}");

    env.ok(&["sync", fixture().to_str().unwrap()]);
    assert_eq!(
        env.git(&["status", "--porcelain"]),
        "?? .claude/factory.json\n"
    );
    assert_eq!(read(".claude/factory.json"), record);
    env.git(&["add", ".claude"]);
    env.git(&["commit", "-q", "-m", "factory sync"]);
    env.ok(&["run", "start", "--idea", "x"]);
}

// ---- a run is self-contained

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn replace_in(file: &Path, from: &str, to: &str) {
    let text = fs::read_to_string(file).unwrap();
    assert!(text.contains(from), "{}: {text}", file.display());
    fs::write(file, text.replacen(from, to, 1)).unwrap();
}

/// The first real run: the operator bumped the factory's source while the run was at its
/// review stage, and every `factory review append` failed from then on.
#[test]
fn a_run_keeps_the_factory_and_the_synced_files_it_started_with() {
    let env = Env::new("kept");
    let source = env.root.join("factory");
    copy_tree(&fixture(), &source);
    let src = source.to_str().unwrap();
    env.ok(&["sync", src]);
    env.git(&["add", ".claude"]);
    env.git(&["commit", "-q", "-m", "factory sync"]);
    env.plays(json!({
        "choice:foreman": [{ "result": { "structured_output": { "choice": "define" } } }],
        "writer": [
            { "result": { "structured_output": { "status": "questions", "questions": ["Which currency?"] } } },
            { "write": { "docs/ticket.md": "T-1\n" },
              "result": { "structured_output": { "status": "done", "summary": "T-1" } } }
        ],
        "builder": [{ "write": { "src/price.txt": "1.00 EUR\n" } }],
        "reviewer": [
            { "orf": [{ "type": "comment", "comment": { "id": "c-1", "kind": "note", "body": "Fine." } }] }
        ],
    }));
    let run = env
        .ok(&["run", "start", src, "--idea", "Show prices."])
        .trim()
        .to_string();
    let (code, stdout, stderr) = env.factory(&["run", "drive", &run, "--no-wait"]);
    assert_eq!(code, 4, "{stdout}\n{stderr}");
    let open: Value = serde_json::from_str(&env.ok(&["run", "questions", &run, "--json"])).unwrap();
    let question = open[0]["id"].as_str().unwrap().to_string();

    // Meanwhile the factory moves on, and is synced and committed again.
    replace_in(&source.join("factory.yaml"), "\"1.0.0\"", "\"1.0.1\"");
    let reviewer = source.join("workers/reviewer/worker.md");
    replace_in(&reviewer, "\"1.0.0\"", "\"1.0.1\"");
    replace_in(
        &reviewer,
        "You are the reviewer.",
        "You are the new reviewer.",
    );
    replace_in(
        &source.join("stages/build.md"),
        "Implement the ticket",
        "Rewrite everything",
    );
    env.ok(&["sync", src]);
    env.git(&["add", ".claude"]);
    env.git(&["commit", "-q", "-m", "factory sync 1.0.1"]);
    let synced = env.repo.join(".factory/workers/reviewer/prompt.md");
    assert!(fs::read_to_string(synced).unwrap().contains("new reviewer"));

    env.ok(&["run", "answer", &question, "Euros"]);
    let (code, stdout, stderr) = env.factory(&["run", "resume", &run]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");

    // The driver ran the stages of 1.0.0.
    let builder = env.calls("builder");
    let told = builder[0]["stdin"].as_str().unwrap();
    assert!(
        told.contains("Implement the ticket under `src/`."),
        "{told}"
    );
    assert!(!told.contains("Rewrite everything"), "{told}");
    // Each worker got its files as synced at the start, from the run's own copy.
    let kept = env.run_dir(&run).join("synced/.factory/workers");
    let reviewer = argv(&env.calls("reviewer")[0]);
    let at = reviewer
        .iter()
        .position(|a| a == "--append-system-prompt-file")
        .unwrap();
    let prompt = Path::new(&reviewer[at + 1]);
    assert_eq!(prompt, kept.join("reviewer/prompt.md"));
    let prompt = fs::read_to_string(prompt).unwrap();
    assert!(prompt.contains("You are the reviewer."), "{prompt}");
    let at = reviewer.iter().position(|a| a == "--settings").unwrap();
    assert_eq!(
        Path::new(&reviewer[at + 1]),
        kept.join("reviewer/settings.json")
    );
    // `factory review append` wrote as the reviewer of 1.0.0.
    let review = env.git(&["show", &format!("refs/orf/{run}:review.jsonl")]);
    let comment = review
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|e| e["type"] == "comment")
        .expect("the reviewer's comment");
    assert_eq!(
        comment["actor"],
        json!({ "name": "reviewer", "type": "agent", "version": "1.0.0" })
    );
    let status = env.ok(&["run", "status", &run]);
    assert!(status.contains("factory mini-factory 1.0.0"), "{status}");
}

/// `run again` is for trying a change, so its worker gets the files as they are synced now,
/// committed or not, in a worktree cut at a commit that has the old ones; and none of that is a
/// change of the worker's.
#[test]
fn a_stage_done_again_gets_the_files_synced_now_and_commits_none_of_them() {
    let env = Env::new("again");
    let source = env.root.join("factory");
    copy_tree(&fixture(), &source);
    let src = source.to_str().unwrap();
    let skill = |name: &str, text: &str| {
        let dir = source.join("skills").join(name);
        fs::create_dir_all(&dir).unwrap();
        let front = format!(
            "---\nname: {name}\ndescription: {text}\nmetadata:\n  version: \"1.0.0\"\n---\n\n{text}\n"
        );
        fs::write(dir.join("SKILL.md"), front).unwrap();
    };
    skill("old-skill", "Goes away.");
    env.ok(&["sync", src]);
    env.git(&["add", ".claude"]);
    env.git(&["commit", "-q", "-m", "factory sync"]);
    env.plays(json!({
        "choice:foreman": [{ "result": { "structured_output": { "choice": "define" } } }],
        "writer": [{ "write": { "docs/ticket.md": "T-1\n" } }],
        "builder": [{ "write": { "src/price.txt": "1.00 EUR\n" } }],
    }));
    let run = env
        .ok(&["run", "start", src, "--idea", "Show prices."])
        .trim()
        .to_string();
    env.ok(&["run", "drive", &run]);

    replace_in(&source.join("factory.yaml"), "\"1.0.0\"", "\"1.0.1\"");
    let builder = source.join("workers/builder/worker.md");
    replace_in(&builder, "\"1.0.0\"", "\"1.0.1\"");
    replace_in(&builder, "You are the builder.", "You are the new builder.");
    fs::remove_dir_all(source.join("skills/old-skill")).unwrap();
    skill("new-skill", "Comes along.");
    env.ok(&["sync", src]);

    env.plays(json!({ "builder": [{
        "shell": "git status --porcelain; ls .claude/skills; git diff --stat HEAD",
        "write": { "src/price.txt": "2.00 EUR\n" },
    }] }));
    let (code, stdout, stderr) = env.factory(&["run", "again", &run, "build"]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let id = stdout.lines().next().unwrap().to_string();

    let seen = env.calls("shell:builder").pop().unwrap();
    assert_eq!(
        seen["stdout"], "?? src/\nhouse-style\nnew-skill\n",
        "{seen}"
    );
    let started = argv(&env.calls("builder")[1]);
    let at = started
        .iter()
        .position(|a| a == "--append-system-prompt-file")
        .unwrap();
    let prompt = fs::read_to_string(&started[at + 1]).unwrap();
    assert!(prompt.contains("You are the new builder."), "{prompt}");
    let branch = format!("factory/{id}");
    assert_eq!(
        env.git(&["diff", "--name-status", &format!("{branch}^"), &branch]),
        "A\tsrc/price.txt\n"
    );
    assert!(
        stdout.contains("| Factory | mini-factory 1.0.0 | mini-factory 1.0.1 |\n"),
        "{stdout}"
    );
}

/// A run started before the repository was synced has no synced files to keep, and its
/// worktree never gets them: Claude Code can't drive it, whatever is synced later.
#[test]
fn a_run_started_before_the_sync_is_not_driven_with_files_synced_later() {
    let env = Env::new("kept-late");
    let run = env
        .ok(&["run", "start", fixture().to_str().unwrap(), "--idea", "x"])
        .trim()
        .to_string();
    env.synced();
    let (code, _, stderr) = env.factory(&["run", "drive", &run]);
    assert_eq!(code, 2, "{stderr}");
    assert_eq!(
        stderr,
        format!(
            "factory run drive: run {run} started before this repository was synced, so it has no synced worker files; run `factory sync <factory>`, commit `.claude/`, and start a new run; this run can only be driven with --launcher\n"
        )
    );
    assert!(!env.run_dir(&run).join("synced").exists());
    assert_eq!(env.calls("choice:foreman"), Vec::<Value>::new());
}
