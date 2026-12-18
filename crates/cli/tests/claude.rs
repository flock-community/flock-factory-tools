//! The Claude Code launcher and `factory sync`, with `factory-test-worker` playing `claude`
//! through a link of that name: the flags it is given, how its result is read, and a run
//! driven end to end from a synced fixture factory.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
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
        if !std::thread::panicking() {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

impl Env {
    fn new(name: &str) -> Env {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "factory-claude-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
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
            .args(args)
            .output()
            .unwrap();
        (
            output.status.code().expect("exited"),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    fn ok(&self, args: &[&str]) -> String {
        let (code, stdout, stderr) = self.factory(args);
        assert_eq!(code, 0, "{args:?}: {stdout}\n{stderr}");
        stdout
    }

    fn spawn(&self, args: &[&str]) -> (Child, PathBuf, PathBuf) {
        let (out, err) = (self.root.join("drive.out"), self.root.join("drive.err"));
        let child = self
            .command(env!("CARGO_BIN_EXE_factory"), &self.repo)
            .args(args)
            .stdout(File::create(&out).unwrap())
            .stderr(File::create(&err).unwrap())
            .spawn()
            .unwrap();
        (child, out, err)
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
    flags.extend(["--output-format", "json"].map(String::from));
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
    Purpose::Stage.result_schema()
}

// ---- the command line

#[test]
fn a_stage_launch_passes_every_flag_and_the_input_on_stdin() {
    let env = Env::new("flags");
    env.synced_in_process();
    let limits = Limits {
        max_turns: 12,
        max_budget_usd: 0.5,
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
    assert_eq!(
        stage_schema()["properties"]["status"]["enum"],
        json!(["done", "questions"])
    );
    // The audit trail's command line can be run again in a shell.
    let line = result.command_line.unwrap();
    assert!(line.contains(" -p --settings "), "{line}");
    assert!(line.contains(" --disallowedTools '' "), "{line}");
    assert!(line.contains(&format!("--session-id {SESSION}")), "{line}");
}

#[test]
fn the_default_limits_are_100_turns_and_5_dollars() {
    let env = Env::new("limits");
    env.synced_in_process();
    let (_, call) = env.launch("builder", json!({}));
    let args = argv(&call);
    let at = args.iter().position(|a| a == "--max-turns").unwrap();
    assert_eq!(
        args[at..at + 4],
        ["--max-turns", "100", "--max-budget-usd", "5"]
    );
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
    expected.extend(
        [
            "--max-turns",
            "100",
            "--max-budget-usd",
            "5",
            "--resume",
            "c3d1f1a0-5e1b-4f5e-8a77-0d0f2bd1e5a9",
        ]
        .map(String::from),
    );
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
    assert_eq!(purpose.result_schema(), schema);
    let mut expected = flags(&env, "foreman", "Glob,Grep,Read,Skill", "haiku", &schema);
    expected.extend(
        [
            "--max-turns",
            "100",
            "--max-budget-usd",
            "5",
            "--session-id",
            SESSION,
        ]
        .map(String::from),
    );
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
    assert_eq!(result.session_id.as_deref(), Some(SESSION));
    assert_eq!(result.error, None);
    assert_eq!(result.denials.len(), 2);
    assert_eq!(result.denials[0].tool, "Bash");
    assert_eq!(result.denials[0].input, r#"{"command":"git commit -m x"}"#);
    assert_eq!(result.denials[1].tool, "Write");
    assert!(result.denials[1].input.chars().count() <= 301);
    assert!(result.denials[1].input.ends_with('…'));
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
fn only_the_pinned_version_passes() {
    let env = Env::new("version");
    assert_eq!(claude_code::check_version(&env.claude()), Ok(()));
    env.script_with(json!({ "plays": {}, "version": "2.1.400" }));
    let refused = claude_code::check_version(&env.claude()).unwrap_err();
    assert_eq!(
        refused,
        "Claude Code 2.1.400 is installed; these tools are checked against 2.1.352 only, install exactly that version"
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
    env.ok(&["sync", fixture.to_str().unwrap()]);
    let again = fs::read_to_string(env.repo.join(".git/info/exclude")).unwrap();
    assert_eq!(again, exclude, "added once");
    assert_eq!(env.git(&["status", "--porcelain", "--", ".factory"]), "");

    env.script_with(json!({ "plays": {}, "version": "2.0.0" }));
    let (code, _, stderr) = env.factory(&["sync", fixture.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert_eq!(
        stderr,
        "factory sync: Claude Code 2.0.0 is installed; these tools are checked against 2.1.352 only, install exactly that version\n"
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

    // A lock written for another version of the factory.
    let lock_path = env.repo.join(".factory/sync.lock");
    let mut lock: Value = serde_json::from_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
    lock["factory"]["version"] = json!("0.9.0");
    fs::write(&lock_path, lock.to_string()).unwrap();
    let (code, _, stderr) = env.factory(&["run", "start", fixture, "--idea", "x"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("synced for mini-factory 0.9.0, not mini-factory 1.0.0"),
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
        "factory run drive: Claude Code 2.1.351 is installed; these tools are checked against 2.1.352 only, install exactly that version\n"
    );
    assert_eq!(env.calls("choice:foreman"), Vec::<Value>::new());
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
