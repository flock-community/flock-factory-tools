//! `factory hook user-prompt` and `factory hook pre-tool` end to end: the real binary, fed the
//! JSON Claude Code gives a hook, in a product repository with runs driven by the scripted
//! worker program.

mod common;

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const DEADLINE: Duration = Duration::from_secs(60);
/// What Claude Code 2.1.352 sets for a hook process, and not for a Bash tool call.
const HOOK_AGENT: &str = "claude-code_2-1-352_harness";
const TOOL_AGENT: &str = "claude-code_2-1-352_agent";

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

struct Env {
    root: PathBuf,
    repo: PathBuf,
    factory: PathBuf,
    script: PathBuf,
    calls: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        common::clean_up(&self.root);
    }
}

fn wait_for<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(start.elapsed() < DEADLINE, "timed out waiting for {what}");
        sleep(Duration::from_millis(20));
    }
}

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

fn choice(stage: &str) -> Value {
    json!([{ "result": { "structured_output": { "choice": stage } } }])
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

impl Env {
    fn new(name: &str) -> Env {
        let root = common::temp_root("factory-hook", name);
        let env = Env {
            repo: root.join("product"),
            factory: root.join("factory"),
            script: root.join("script.json"),
            calls: root.join("calls.jsonl"),
            root,
        };
        copy_tree(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../profile/spec/open-factory-profile/examples/flock-factory"),
            &env.factory,
        );
        fs::create_dir_all(&env.repo).unwrap();
        env.git(&["init", "-q", "-b", "main"]);
        env.git(&["config", "user.name", "Product Owner"]);
        env.git(&["config", "user.email", "owner@example.com"]);
        fs::write(env.repo.join("README.md"), "A price service.\n").unwrap();
        env.git(&["add", "."]);
        env.git(&["commit", "-q", "-m", "first"]);
        env.plays(json!({ "choice:start": choice("ticket") }));
        env
    }

    /// Nothing may depend on this machine's git settings or on the tests' own Claude Code
    /// session.
    fn command(&self, program: &str, dir: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .env("FACTORY_TEST_WORKER_SCRIPT", &self.script)
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_PROJECT_DIR")
            .env_remove("AI_AGENT")
            .stdin(Stdio::null());
        command
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.command("git", &self.repo).args(args).output().unwrap();
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn plays(&self, plays: Value) {
        let script = json!({
            "factory": env!("CARGO_BIN_EXE_factory"),
            "calls": self.calls,
            "plays": plays,
        });
        fs::write(&self.script, script.to_string()).unwrap();
    }

    fn factory(&self, args: &[&str]) -> Output {
        let output = self
            .command(env!("CARGO_BIN_EXE_factory"), &self.repo)
            .args(common::unconfined(args))
            .output()
            .unwrap();
        Output {
            code: output.status.code().expect("exited, not killed"),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.factory(args);
        assert_eq!(output.code, 0, "{args:?}: {}", output.stderr);
        output.stdout
    }

    fn start(&self) -> String {
        let factory = self.factory.to_str().unwrap();
        self.ok(&["run", "start", factory, "--idea", "Add a price endpoint."])
            .trim()
            .to_string()
    }

    /// A run whose ticket worker asked `questions`, with its driver gone again.
    fn asked(&self, questions: Value) -> String {
        self.plays(json!({
            "choice:start": choice("ticket"),
            "ticket": [
                { "result": { "structured_output": { "status": "questions", "questions": questions } } },
                {}
            ],
        }));
        // Each run plays the script from its first play.
        let _ = fs::remove_file(&self.calls);
        let run = self.start();
        assert_eq!(self.drive_to_wait("drive", &run), 4);
        run
    }

    /// `drive` or `resume` until the run waits or ends.
    fn drive_to_wait(&self, command: &str, run: &str) -> i32 {
        let worker = env!("CARGO_BIN_EXE_factory-test-worker");
        self.factory(&["run", command, run, "--no-wait", "--launcher", worker])
            .code
    }

    fn spawn_drive(&self, run: &str) -> common::Spawned {
        common::Spawned(
            self.command(env!("CARGO_BIN_EXE_factory"), &self.repo)
                .args(["run", "drive", run, "--launcher"])
                .arg(env!("CARGO_BIN_EXE_factory-test-worker"))
                .stdout(File::create(self.root.join(format!("drive-{run}.out"))).unwrap())
                .stderr(File::create(self.root.join(format!("drive-{run}.err"))).unwrap())
                .spawn()
                .unwrap(),
        )
    }

    fn questions(&self, run: &str) -> Vec<Value> {
        let text = self.ok(&["run", "questions", run, "--json"]);
        serde_json::from_str::<Value>(&text)
            .unwrap()
            .as_array()
            .unwrap()
            .clone()
    }

    /// The id of the run's one open gate, once it is open.
    fn wait_gate(&self, run: &str) -> String {
        wait_for(&format!("the gate of {run}"), || {
            let open = self.questions(run);
            (open.len() == 1 && open[0]["kind"] == "gate")
                .then(|| open[0]["id"].as_str().unwrap().to_string())
        })
    }

    fn events(&self, run: &str) -> Vec<Value> {
        fs::read_to_string(
            self.repo
                .join(".factory/runs")
                .join(run)
                .join("events.jsonl"),
        )
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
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

    /// A hook as Claude Code runs it: the input on stdin, `vars` set.
    fn hook_raw(&self, which: &str, stdin: &str, vars: &[(&str, &str)]) -> Output {
        let mut command = self.command(env!("CARGO_BIN_EXE_factory"), &self.repo);
        command
            .args(["hook", which])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in vars {
            command.env(name, value);
        }
        let mut child = command.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        Output {
            code: output.status.code().expect("exited, not killed"),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn hook_vars(&self) -> [(&str, &str); 2] {
        [
            ("CLAUDE_PROJECT_DIR", self.repo.to_str().unwrap()),
            ("AI_AGENT", HOOK_AGENT),
        ]
    }

    /// `UserPromptSubmit` for a typed line, from a real hook's environment.
    fn prompt(&self, session: &str, prompt: &str) -> Output {
        let input = json!({
            "session_id": session,
            "cwd": self.repo,
            "permission_mode": "default",
            "hook_event_name": "UserPromptSubmit",
            "prompt": prompt,
        });
        let output = self.hook_raw("user-prompt", &input.to_string(), &self.hook_vars());
        assert_eq!(output.code, 0, "{}", output.stderr);
        assert_eq!(output.stderr, "");
        output
    }

    /// A typed `/gate` line: the hook blocks the prompt with exit 2 and says why on stderr, so
    /// no model turn runs.
    fn gate(&self, session: &str, line: &str) -> String {
        let input = json!({
            "session_id": session,
            "cwd": self.repo,
            "hook_event_name": "UserPromptSubmit",
            "prompt": line,
        });
        let output = self.hook_raw("user-prompt", &input.to_string(), &self.hook_vars());
        assert_eq!(output.code, 2, "{line}: {}", output.stderr);
        assert_eq!(output.stdout, "", "{line}: the model sees nothing");
        output.stderr
    }

    /// `PreToolUse` for one tool call, from `cwd`.
    fn tool(&self, cwd: &Path, tool: &str, tool_input: Value) -> Output {
        let input = json!({
            "session_id": "control",
            "cwd": cwd,
            "hook_event_name": "PreToolUse",
            "tool_name": tool,
            "tool_input": tool_input,
            "tool_use_id": "toolu_1",
        });
        self.hook_raw("pre-tool", &input.to_string(), &self.hook_vars())
    }
}

fn finish(mut driver: common::Spawned) -> i32 {
    let start = Instant::now();
    loop {
        if let Some(status) = driver.try_wait().unwrap() {
            return status.code().expect("exited, not killed");
        }
        if start.elapsed() > DEADLINE {
            let _ = driver.kill();
            panic!("the driver did not end");
        }
        sleep(Duration::from_millis(20));
    }
}

// ---- user-prompt: what happened since your last message

#[test]
fn user_prompt_shows_each_event_once_per_session() {
    let env = Env::new("events");
    let run = env.start();

    // A session's first message: unfinished runs as one line each, not their history.
    let first = env.prompt("s1", "hello");
    assert!(
        first.stdout.contains(&format!("run {run}: created")),
        "{}",
        first.stdout
    );
    assert!(!first.stdout.contains("run-created"), "{}", first.stdout);
    assert!(env.repo.join(".factory/control/s1.json").is_file());
    assert_eq!(env.prompt("s1", "and?").stdout, "", "nothing new");

    let driver = env.spawn_drive(&run);
    let id = env.wait_gate(&run);
    let news = env.prompt("s1", "what now?").stdout;
    for expected in [
        format!("run {run}"),
        "stage-started ticket round 1".to_string(),
        format!("item-opened {id} gate approve of ticket"),
        format!("{id}  gate approve of ticket"),
        format!("/gate {id} <approved|revise> [notes]"),
    ] {
        assert!(news.contains(&expected), "{expected:?} in:\n{news}");
    }
    assert!(!news.contains("run-created"), "shown once:\n{news}");
    assert!(news.lines().count() <= 61, "{news}");
    assert_eq!(env.prompt("s1", "again?").stdout, "", "each event once");

    // Another session starts from a summary of its own.
    let other = env.prompt("s2", "hi").stdout;
    assert!(other.contains(&format!("run {run}: waiting")), "{other}");
    assert!(other.contains(&format!("/gate {id} ")), "{other}");
    assert!(!other.contains("stage-started"), "{other}");

    env.ok(&["run", "answer", &id, "approved"]);
    assert_eq!(finish(driver), 0);
    let end = env.prompt("s1", "done?").stdout;
    assert!(
        end.contains(&format!("item-answered {id}: approved")),
        "{end}"
    );
    assert!(end.contains("run-done"), "{end}");
    assert!(!end.contains("/gate"), "nothing waits any more:\n{end}");
    // A finished run is no news to a new session.
    assert_eq!(env.prompt("s3", "hi").stdout, "");
}

#[test]
fn user_prompt_shows_an_edge_condition_as_the_route_it_chose() {
    let env = Env::new("route");
    // No Gradle here: a check that passes, so the run reaches QA's edges.
    let yaml = env.factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    let gradle = r#"run: "./gradlew check""#;
    assert!(text.contains(gradle));
    fs::write(&yaml, text.replace(gradle, r#"run: "true""#)).unwrap();
    env.plays(json!({
        "choice:start": choice("prepare"),
        "risk": [{ "orf": [
            { "type": "tag", "target": "diff", "tag": { "id": "risk", "by": "risk@1.0.0", "value": 0.8 } }
        ] }],
    }));
    let run = env.start();
    env.prompt("s1", "hello");
    let driver = env.spawn_drive(&run);
    let id = env.wait_gate(&run);
    let news = env.prompt("s1", "what now?").stdout;
    assert!(
        news.contains(
            "edge-conditions qa-run round 1: orf: tag-below risk 0.3 did not hold → review-full\n"
        ),
        "{news}"
    );
    assert!(!news.contains("tag-below risk 0.3 failed"), "{news}");
    env.ok(&["run", "answer", &id, "merge"]);
    assert_eq!(finish(driver), 0);
}

#[test]
fn user_prompt_prints_nothing_without_runs_and_caps_its_output() {
    let env = Env::new("cap");
    assert_eq!(env.prompt("s1", "hello").stdout, "");
    assert!(!env.repo.join(".factory").exists(), "no runs, no files");

    let mut runs: Vec<String> = Vec::new();
    for _ in 0..70 {
        runs.push(env.start());
    }
    let first = env.prompt("s1", "hello").stdout;
    let lines: Vec<&str> = first.lines().collect();
    assert_eq!(lines.len(), 61, "{first}");
    assert!(
        lines[60].starts_with("… ") && lines[60].ends_with("more, see `factory run status`"),
        "{}",
        lines[60]
    );
}

// ---- user-prompt: /gate

#[test]
fn gate_answers_an_open_gate_and_reports_a_refusal_with_the_allowed_answers() {
    let env = Env::new("gate");
    let run = env.start();
    let driver = env.spawn_drive(&run);
    let id = env.wait_gate(&run);

    let wrong = env.gate("s1", &format!("/gate {id} maybe"));
    assert!(wrong.contains("refused"), "{wrong}");
    assert!(wrong.contains("approved, revise"), "{wrong}");
    assert_eq!(env.questions(&run).len(), 1);

    let unknown = env.gate("s1", "/gate nope.1 approved");
    assert!(
        unknown.contains("no gate or question has id nope.1"),
        "{unknown}"
    );
    assert!(unknown.contains(&id), "the open ones are listed: {unknown}");

    let usage = env.gate("s1", "/gate");
    assert!(usage.contains("/gate <id> <answer> [notes]"), "{usage}");
    assert!(usage.contains(&id), "{usage}");

    // A model that runs the hook itself has neither of a hook's variables right.
    let input =
        json!({ "session_id": "s1", "cwd": env.repo, "prompt": format!("/gate {id} approved") })
            .to_string();
    let repo = env.repo.to_str().unwrap();
    for vars in [
        vec![],
        vec![("CLAUDE_PROJECT_DIR", repo), ("AI_AGENT", TOOL_AGENT)],
        vec![("AI_AGENT", HOOK_AGENT)],
    ] {
        let forged = env.hook_raw("user-prompt", &input, &vars);
        assert_eq!(
            (forged.code, forged.stdout.as_str(), forged.stderr.as_str()),
            (0, "", ""),
            "{vars:?}: not a person's prompt, so the hook says nothing"
        );
        assert_eq!(
            env.questions(&run).len(),
            1,
            "{vars:?}: nothing was answered"
        );
    }

    let accepted = env.gate("s1", &format!("/gate {id} approved  looks fine\nto me"));
    assert!(accepted.contains("accepted"), "{accepted}");
    assert!(accepted.contains(&format!("{id}: approved")), "{accepted}");
    assert!(env.questions(&run).is_empty());
    assert_eq!(finish(driver), 0);
    let answered: Vec<Value> = env
        .events(&run)
        .into_iter()
        .filter(|e| e["type"] == "item-answered")
        .collect();
    assert_eq!(answered[0]["answer"], "approved");
    assert_eq!(answered[0]["notes"], "looks fine\nto me");
    // A session that began with `/gate` hears next what its answer led to.
    let next = env.prompt("s1", "and now?").stdout;
    assert!(
        next.contains(&format!("item-answered {id}: approved")),
        "{next}"
    );
    assert!(next.contains("run-done"), "{next}");

    let again = env.gate("s1", &format!("/gate {id} approved"));
    assert!(again.contains("refused"), "{again}");
    assert!(again.contains("already answered"), "{again}");
}

#[test]
fn the_waiting_list_shows_a_workers_suggestion() {
    let env = Env::new("suggested");
    let run = env.asked(json!([{ "question": "Which stores?", "suggested": "Dutch stores" }]));
    let usage = env.gate("s1", "/gate");
    assert!(
        usage.contains(&format!(
            "  {run}.1  question of ticket, round 1: answer with /gate {run}.1 <answer>\n    \
             Which stores?\n    suggested: Dutch stores\n"
        )),
        "{usage}"
    );
}

#[test]
fn gate_takes_a_number_alone_when_one_run_waits() {
    let env = Env::new("number");
    let first = env.asked(json!(["Which stores?", "Which tax?"]));
    let accepted = env.gate("s1", "/gate 1 Dutch stores");
    assert!(
        accepted.contains(&format!("accepted {first}.1: Dutch stores")),
        "{accepted}"
    );
    let second = env.asked(json!(["Which currency?"]));
    let several = env.gate("s1", "/gate 1 EUR");
    assert!(several.contains("refused"), "{several}");
    assert!(
        several.contains(&format!("one of: {first}.2, {second}.1")),
        "{several}"
    );
    assert_eq!(env.questions(&second).len(), 1);
}

/// DESIGN §4: nothing proves a person typed `/gate`, so the answer keeps the session it came
/// from, and drive, status and the session's next news show it.
#[test]
fn a_gate_answered_in_the_control_room_records_its_session() {
    let env = Env::new("gate-source");
    let run = env.start();
    let driver = env.spawn_drive(&run);
    let id = env.wait_gate(&run);
    let session = "0f3c9a2e-1b4d-4c8e-9f00-123456789abc";
    let accepted = env.gate(session, &format!("/gate {id} approved"));
    assert!(accepted.contains("accepted"), "{accepted}");
    assert_eq!(finish(driver), 0);

    let expected = json!({ "kind": "control-room", "session": session });
    let file: Value = serde_json::from_str(
        &fs::read_to_string(
            env.repo
                .join(".factory/runs")
                .join(&run)
                .join(format!("answers/{id}.json")),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(file["source"], expected);
    let answered = env
        .events(&run)
        .into_iter()
        .find(|e| e["type"] == "item-answered")
        .unwrap();
    assert_eq!(answered["source"], expected);

    let line = format!("item-answered {id}: approved (from control-room session 0f3c9a2e)\n");
    let status = env.ok(&["run", "status", &run]);
    assert!(status.contains(&line), "{line}\n---\n{status}");
    let next = env.prompt(session, "and now?").stdout;
    assert!(next.contains(&line), "{line}\n---\n{next}");
}

// ---- both hooks inside a worker

#[test]
fn inside_a_worker_the_prompt_hook_is_silent_and_pre_tool_guards_by_input() {
    let env = Env::new("worker");
    let first = env.start();
    let first_driver = env.spawn_drive(&first);
    let id = env.wait_gate(&first);

    let second = env.start();
    let worktree = env
        .repo
        .join(".factory/runs")
        .join(&second)
        .join("worktree");
    let factory = env!("CARGO_BIN_EXE_factory");
    let gate =
        json!({ "session_id": "w", "cwd": worktree, "prompt": format!("/gate {id} approved") });
    let news = json!({ "session_id": "w", "cwd": worktree, "prompt": "status?" });
    let bash = json!({ "session_id": "w", "cwd": worktree, "tool_name": "Bash",
        "tool_input": { "command": format!("factory run answer {id} approved") } });
    let own = worktree.join("src/A.kt");
    let events = env
        .repo
        .join(".factory/runs")
        .join(&second)
        .join("events.jsonl");
    let edit = |path: &Path| {
        json!({ "session_id": "w", "cwd": worktree, "tool_name": "Edit",
            "tool_input": { "file_path": path, "old_string": "a", "new_string": "b" } })
    };
    let (worktree_edit, events_edit) = (edit(&own), edit(&events));
    let script = format!(
        "export CLAUDE_PROJECT_DIR=\"$PWD\" AI_AGENT={HOOK_AGENT}\n\
         echo {} | {factory} hook user-prompt; echo \"gate=$?\"\n\
         echo {} | {factory} hook user-prompt; echo \"news=$?\"\n\
         echo {} | {factory} hook pre-tool; echo \"bash=$?\"\n\
         echo {} | {factory} hook pre-tool; echo \"worktree=$?\"\n\
         echo {} | {factory} hook pre-tool; echo \"events=$?\"\n",
        quote(&gate.to_string()),
        quote(&news.to_string()),
        quote(&bash.to_string()),
        quote(&worktree_edit.to_string()),
        quote(&events_edit.to_string()),
    );
    // The first run's ticket worker has played; the second one's plays the hooks.
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{}, { "shell": script }],
    }));
    let second_driver = env.spawn_drive(&second);
    let second_id = env.wait_gate(&second);

    let shell = env.calls("shell:ticket");
    assert_eq!(shell.len(), 1);
    // The prompt hook is silent; a human command is denied in a worker too; the worker edits
    // its own worktree, never the run's files.
    assert_eq!(
        shell[0]["stdout"], "gate=0\nnews=0\nbash=2\nworktree=0\nevents=2\n",
        "{}",
        shell[0]
    );
    let stderr = shell[0]["stderr"].as_str().unwrap();
    assert_eq!(stderr.lines().count(), 2, "{stderr}");
    assert!(
        stderr.lines().all(|line| line.starts_with("factory: ")),
        "{stderr}"
    );
    assert_eq!(
        env.questions(&first).len(),
        1,
        "the worker answered nothing"
    );
    assert!(!env.repo.join(".factory/control/w.json").exists());

    // A session the runtime recorded for a worker, also outside its process tree.
    let session = env
        .events(&first)
        .into_iter()
        .find(|e| e["type"] == "stage-started")
        .unwrap()["session"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        env.prompt(&session, &format!("/gate {id} approved")).stdout,
        ""
    );
    assert_eq!(env.prompt(&session, "status?").stdout, "");
    assert_eq!(env.questions(&first).len(), 1);
    // Outside the worker's process tree its worktree is the runtime's, like the rest.
    for path in [&own, &events] {
        let out = env.tool(
            &env.repo,
            "Edit",
            json!({ "file_path": path, "old_string": "a", "new_string": "b" }),
        );
        assert_eq!(out.code, 2, "{}: {}", path.display(), out.stderr);
    }

    env.ok(&["run", "answer", &id, "approved"]);
    env.ok(&["run", "answer", &second_id, "approved"]);
    assert_eq!(finish(first_driver), 0);
    assert_eq!(finish(second_driver), 0);
}

// ---- pre-tool

#[test]
fn pre_tool_denies_the_human_commands_in_every_form() {
    let env = Env::new("bash");
    let denied = [
        "factory run answer 20261218-153000.1 approved",
        "factory run answer --suggested",
        "factory run answer --suggested 20261218-153000",
        "factory run drive",
        "factory run resume 20261218-153000",
        "factory hook user-prompt",
        "cd /tmp && factory run answer x y",
        "true; factory run drive",
        "false || factory run resume",
        "echo '{}' | factory hook pre-tool",
        "echo $(factory run answer x y)",
        "echo \"$(factory run answer x y)\"",
        "echo `factory run answer x y`",
        "ls\nfactory run drive",
        "env CLAUDECODE= factory run answer x y",
        "env -u CLAUDECODE factory run answer x y",
        "CLAUDECODE= AI_AGENT=x factory run answer x y",
        "sh -c 'factory run answer x y'",
        "bash -lc \"cd . && factory run drive\"",
        "./target/debug/factory run answer x y",
        "/usr/local/bin/factory hook pre-tool < input.json",
        "eval 'factory run answer x y'",
        "exec factory run drive",
        "nohup factory run drive > drive.log 2>&1 &",
        "(factory run resume)",
        "{ factory run drive; }",
        "factory run close bug-1 wontfix 'Not a bug.'",
        "env -u CLAUDECODE factory run close --run 20261218-153000 bug-1 resolved fixed",
    ];
    for command in denied {
        let out = env.tool(&env.repo, "Bash", json!({ "command": command }));
        assert_eq!(out.code, 2, "{command:?}: {}", out.stderr);
        assert_eq!(out.stdout, "", "{command:?}");
        assert!(
            out.stderr.starts_with("factory: ") && out.stderr.lines().count() == 1,
            "{command:?}: {}",
            out.stderr
        );
    }
    let allowed = [
        "factory run start /factory --idea 'Add a price endpoint.'",
        "factory run status",
        "factory run questions --json",
        "factory review append '{\"type\":\"comment\"}'",
        "echo 'factory run answer is for people'",
        "git commit -m \"factory run drive docs\"",
        "ls -la .factory/runs",
    ];
    for command in allowed {
        let out = env.tool(&env.repo, "Bash", json!({ "command": command }));
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (0, "", ""),
            "{command:?}"
        );
    }
}

#[test]
fn pre_tool_denies_writes_under_factory_and_allows_the_rest() {
    let env = Env::new("writes");
    let src = env.repo.join("src");
    fs::create_dir_all(&src).unwrap();
    let inside = env.repo.join(".factory/runs/x/answers/x.1.json");
    let denied = [
        (
            &env.repo,
            "Write",
            json!({ "file_path": inside, "content": "{}" }),
        ),
        (
            &env.repo,
            "Write",
            json!({ "file_path": ".factory/sync.lock", "content": "" }),
        ),
        (
            &env.repo,
            "Edit",
            json!({ "file_path": "src/../.factory/x", "old_string": "a", "new_string": "b" }),
        ),
        (
            &src,
            "Write",
            json!({ "file_path": "../.factory/x", "content": "" }),
        ),
        (
            &env.repo,
            "MultiEdit",
            json!({ "file_path": env.repo.join(".factory/a"), "edits": [] }),
        ),
        (
            &env.repo,
            "NotebookEdit",
            json!({ "notebook_path": env.repo.join(".factory/n.ipynb"), "new_source": "" }),
        ),
        (
            &env.repo,
            "Edit",
            json!({ "file_path": env.repo.join(".factory/runs/x/worktree/src/A.kt"), "old_string": "a", "new_string": "b" }),
        ),
        (
            &env.repo,
            "Edit",
            json!({ "file_path": env.repo.join(".factory/runs/x/events.jsonl"), "old_string": "a", "new_string": "b" }),
        ),
    ];
    for (cwd, tool, input) in &denied {
        let out = env.tool(cwd, tool, input.clone());
        assert_eq!(out.code, 2, "{tool} {input}: {}", out.stderr);
        assert!(out.stderr.starts_with("factory: "), "{}", out.stderr);
    }
    let allowed = [
        (
            &env.repo,
            "Write",
            json!({ "file_path": env.repo.join("src/A.kt"), "content": "" }),
        ),
        (
            &src,
            "Edit",
            json!({ "file_path": "A.kt", "old_string": "a", "new_string": "b" }),
        ),
        (
            &env.repo,
            "Write",
            json!({ "file_path": ".factory-notes.md", "content": "" }),
        ),
        (&env.repo, "Read", json!({ "file_path": inside })),
        (
            &env.repo,
            "Grep",
            json!({ "pattern": "x", "path": ".factory" }),
        ),
    ];
    for (cwd, tool, input) in &allowed {
        let out = env.tool(cwd, tool, input.clone());
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (0, "", ""),
            "{tool} {input}"
        );
    }
}

// ---- failures never block

#[test]
fn broken_input_exits_0_without_output() {
    let env = Env::new("broken");
    let outside = env.root.join("not-a-repo");
    fs::create_dir_all(&outside).unwrap();
    let not_a_repo = json!({ "session_id": "s1", "cwd": outside, "prompt": "hi" }).to_string();
    let bad_session = json!({ "session_id": "../x", "cwd": env.repo, "prompt": "hi" }).to_string();
    for which in ["user-prompt", "pre-tool"] {
        for stdin in ["", "not json", "[1, 2]", &not_a_repo, &bad_session] {
            let out = env.hook_raw(which, stdin, &env.hook_vars());
            assert_eq!(out.code, 0, "{which} {stdin:?}: {}", out.stderr);
            assert_eq!(out.stdout, "", "{which} {stdin:?}");
            assert!(
                out.stderr.lines().count() <= 1,
                "{which} {stdin:?}: {}",
                out.stderr
            );
        }
    }
    let out = env.hook_raw("user-prompt", "not json", &[]);
    assert!(
        out.stderr.starts_with("factory hook user-prompt: "),
        "{}",
        out.stderr
    );
}
