//! `factory hook …` end to end: the real binary, fed the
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
            // Nor its settings for a queue.
            .env("FACTORY_SETTINGS_READ", "1")
            // Nor wait for this machine's real checks.
            .env("XDG_CACHE_HOME", self.root.join("cache"))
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
        if output.code == 0 {
            assert!(
                output.stdout.contains("factory: accepted"),
                "{line}: {}",
                output.stdout
            );
            assert!(
                output.stdout.contains("factory watch "),
                "{line}: {}",
                output.stdout
            );
            return output.stdout;
        }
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
        format!("\"question\":\"{id}\""),
    ] {
        assert!(news.contains(&expected), "{expected:?} in:\n{news}");
    }
    assert!(!news.contains("run-created"), "shown once:\n{news}");
    assert!(news.lines().count() <= 70, "{news}");
    // Each event once, but as long as something waits, how to ask it.
    let again = env.prompt("s1", "again?").stdout;
    assert!(!again.contains("item-opened"), "{again}");
    assert!(again.contains(&format!("\"question\":\"{id}\"")), "{again}");

    // Another session starts from a summary of its own.
    let other = env.prompt("s2", "hi").stdout;
    assert!(other.contains(&format!("run {run}: waiting")), "{other}");
    assert!(other.contains(&format!("\"question\":\"{id}\"")), "{other}");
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
        lines[60].starts_with("… ") && lines[60].ends_with("more, see `factory run status <run>`"),
        "{}",
        lines[60]
    );
}

// ---- user-prompt: /gate

#[test]
fn a_typed_start_that_fails_says_why() {
    let env = Env::new("start");
    let input = json!({
        "session_id": "s1", "cwd": env.repo, "hook_event_name": "UserPromptSubmit",
        "prompt": "factory start",
    })
    .to_string();
    let project = env.repo.to_str().unwrap();
    for vars in [
        vec![("CLAUDE_PROJECT_DIR", project), ("AI_AGENT", TOOL_AGENT)],
        vec![],
    ] {
        let out = env.hook_raw("user-prompt", &input, &vars);
        assert_eq!((out.code, out.stdout.as_str()), (0, ""), "{}", out.stderr);
        assert!(!env.repo.join(".factory/queue.log").exists());
    }

    // Never synced, so there is no factory to run.
    let mut vars = env.hook_vars().to_vec();
    vars.push(("CLAUDECODE", "1"));
    let out = env.hook_raw("user-prompt", &input, &vars);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    assert!(out.stdout.contains("it ended at once"), "{}", out.stdout);
    assert!(out.stdout.contains("factory sync"), "{}", out.stdout);

    // A session starts it with a command of its own, which says the same; not as `queue run`,
    // which would end with the call.
    let start = json!({ "command": "factory queue start" });
    assert_eq!(env.tool(&env.repo, "Bash", start).code, 0);
    let run = env.tool(&env.repo, "Bash", json!({ "command": "factory queue run" }));
    assert_eq!(run.code, 2);
    assert!(run.stderr.contains("factory queue start"), "{}", run.stderr);
}

#[test]
fn only_a_person_leaves_the_queue_alone() {
    let env = Env::new("alone");
    let mark = env.repo.join(".factory/queue.alone");
    let input = |prompt: &str| {
        json!({
            "session_id": "s1", "cwd": env.repo, "hook_event_name": "UserPromptSubmit",
            "prompt": prompt,
        })
        .to_string()
    };
    let project = env.repo.to_str().unwrap();
    let tool = [("CLAUDE_PROJECT_DIR", project), ("AI_AGENT", TOOL_AGENT)];
    env.hook_raw("user-prompt", &input("factory alone"), &tool);
    assert!(!mark.exists());
    for (tool, call) in [
        ("Bash", json!({ "command": "factory queue alone" })),
        ("Bash", json!({ "command": "claude -p 'factory alone'" })),
        ("ScheduleWakeup", json!({ "prompt": " Factory alone " })),
        ("Agent", json!({ "prompt": "factory alone" })),
    ] {
        let out = env.tool(&env.repo, tool, call.clone());
        assert_eq!(out.code, 2, "{call}: {}", out.stderr);
    }

    let out = env.prompt("s1", "Factory alone");
    assert!(out.stdout.contains("decides by itself"), "{}", out.stdout);
    assert!(mark.exists());
    let out = env.prompt("s1", "factory ask me");
    assert!(out.stdout.contains("asks you again"), "{}", out.stdout);
    assert!(!mark.exists());
}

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

/// The end of a background watch is a message too, and this news is what the session reads first:
/// it must lead to the box, not to a person typing ids.
#[test]
fn the_news_of_a_question_leads_to_the_box() {
    let env = Env::new("news-box");
    let run = env.asked(json!(["Which stores?", "Which tax?"]));
    let news = env.prompt("s1", "and now?").stdout;
    assert!(!news.contains("answer with /gate"), "{news}");
    let call: Value = news
        .lines()
        .find(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .unwrap_or_else(|| panic!("no call in {news}"));
    assert_eq!(call["questions"][0]["question"], format!("{run}.1"));
    assert_eq!(call["questions"][1]["question"], format!("{run}.2"));
}

/// Typed answers run no model turn, except the last: nobody would watch the run after it.
#[test]
fn the_last_typed_answer_starts_the_watch_again() {
    let env = Env::new("gate-last");
    let run = env.asked(json!(["Which stores?", "Which tax?"]));
    let watch = format!("  factory watch {run} --until-waiting\n");
    assert!(!env.gate("s1", "/gate 1 Dutch stores").contains(&watch));
    assert!(!env.gate("s1", "/gate 1 again").contains(&watch), "refused");
    assert!(env.gate("s1", "/gate 2 21%").contains(&watch));
}

#[test]
fn gate_suggested_takes_every_suggestion_and_no_gate() {
    let env = Env::new("gate-suggested");
    let run = env.asked(json!([
        { "question": "Which stores?", "suggested": "Dutch stores" },
        "Which tax?",
        { "question": "Which currency?", "suggested": "EUR" }
    ]));
    let other = env.gate("s1", "/gate suggested 20200101-000000");
    assert!(other.contains("refused"), "{other}");
    let taken = env.gate("s1", "/gate suggested");
    assert!(taken.contains("accepted 2 suggestions"), "{taken}");
    assert!(
        taken.contains(&format!("still waiting for you: {run}.2")),
        "{taken}"
    );
    let open = env.questions(&run);
    assert_eq!(open.len(), 1);
    let none = env.gate("s1", "/gate suggested");
    assert!(
        none.contains("no open question carries a suggestion"),
        "{none}"
    );
}

/// The commands that lead to a question run without a prompt, in the person's session only and
/// only as they are.
#[test]
fn the_commands_that_only_look_need_no_permission() {
    let env = Env::new("looks");
    let run = env.asked(json!(["Which stores?"]));
    let bash = |session: &str, command: &str| {
        let input = json!({ "session_id": session, "cwd": env.repo, "tool_name": "Bash",
            "tool_input": { "command": command } });
        env.hook_raw("pre-tool", &input.to_string(), &[]).stdout
    };
    for command in [
        "factory run questions".to_string(),
        "factory run times --last 5".to_string(),
        format!("factory run status {run}"),
        format!("factory watch {run} --until-waiting --skip {run}.1"),
    ] {
        let out: Value = serde_json::from_str(&bash("s1", &command)).unwrap();
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "allow");
    }
    for command in [
        "factory run start --idea x",
        "factory watch; rm -rf x",
        "factory run status && curl x",
        "factory run status $(id)",
        "factory run questions > x",
        "factory run questions\nid",
        "./factory watch",
        "X=1 factory watch",
    ] {
        assert_eq!(bash("s1", command), "", "{command}");
    }
    let events = env.events(&run);
    let started = events
        .iter()
        .find(|e| e["type"] == "stage-started")
        .unwrap();
    let worker = started["session"].as_str().unwrap();
    assert_eq!(bash(worker, "factory run questions"), "");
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

// ---- the hooks inside a worker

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
        "factory run again 20261218-153000 build",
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
        "FACTORY_PARALLEL=2 factory queue run",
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
        "factory watch 20261218-153000 --until-waiting --skip 20261218-153000.1",
        "factory review append '{\"type\":\"comment\"}'",
        "echo 'factory run answer is for people'",
        "git commit -m \"factory run drive docs\"",
        "ls -la .factory/runs",
    ];
    for command in allowed {
        let out = env.tool(&env.repo, "Bash", json!({ "command": command }));
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{command:?}");
        assert!(!out.stdout.contains("deny"), "{command:?}");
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

// ---- the question box
//
// The shapes are those of an interactive Claude Code 2.1.354: a call's `tool_input`, and as
// `tool_response` the questions shown with `answers` by question text.

/// A call as the watch's output asks a model for it: ids, and options that mean nothing.
fn call(ids: &[&str]) -> Value {
    let options = json!([
        { "label": "a", "description": "Option a" }, { "label": "b", "description": "Option b" }
    ]);
    let questions: Vec<Value> = ids
        .iter()
        .map(|id| json!({ "question": id, "header": "item 1", "options": options, "multiSelect": false }))
        .collect();
    json!({ "questions": questions })
}

impl Env {
    /// `PreToolUse` for `AskUserQuestion`: the call as the hook rewrote it.
    fn asks(&self, ids: &[&str]) -> Value {
        let out = self.tool(&self.repo, "AskUserQuestion", call(ids));
        assert_eq!((out.code, out.stderr.as_str()), (0, ""));
        let said: Value = serde_json::from_str(&out.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["hookEventName"], "PreToolUse");
        // With a decision Claude Code would take the hook for the person.
        assert_eq!(said.get("permissionDecision"), None);
        let input = said["updatedInput"].clone();
        assert_eq!(input.as_object().unwrap().len(), 1, "{input}");
        input["questions"].clone()
    }

    fn denied(&self, tool_input: Value) -> String {
        let out = self.tool(&self.repo, "AskUserQuestion", tool_input.clone());
        assert_eq!((out.code, out.stdout.as_str()), (2, ""), "{tool_input}");
        assert!(out.stderr.starts_with("factory: not asked: "));
        out.stderr
    }

    fn post_input(&self, session: &str, response: &Value) -> String {
        json!({
            "session_id": session,
            "transcript_path": "/home/you/.claude/projects/product/s1.jsonl",
            "cwd": self.repo,
            "permission_mode": "default",
            "hook_event_name": "PostToolUse",
            "tool_name": "AskUserQuestion",
            "tool_input": { "questions": response["questions"] },
            "tool_response": response,
            "tool_use_id": "toolu_1",
        })
        .to_string()
    }

    /// `PostToolUse` for the box: what the session is told.
    fn chose(&self, response: Value) -> String {
        let input = self.post_input("s1", &response);
        let out = self.hook_raw("post-tool", &input, &self.hook_vars());
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{response}");
        let said: Value = serde_json::from_str(&out.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["hookEventName"], "PostToolUse");
        said["additionalContext"].as_str().unwrap().to_string()
    }
}

/// The tool's response for `questions`, answered in order; `null` for one left open.
fn response(questions: &Value, answers: &[Value]) -> Value {
    let given: serde_json::Map<String, Value> = questions
        .as_array()
        .unwrap()
        .iter()
        .zip(answers)
        .filter(|(_, answer)| !answer.is_null())
        .map(|(q, answer)| (q["question"].as_str().unwrap().to_string(), answer.clone()))
        .collect();
    json!({ "questions": questions, "answers": given, "annotations": {} })
}

fn labels(question: &Value) -> Vec<&str> {
    let options = question["options"].as_array().unwrap();
    options
        .iter()
        .map(|o| o["label"].as_str().unwrap())
        .collect()
}

/// From a worker's questions to its next start: the runtime's words are shown, the person's
/// choices recorded with their session, and what was put off is passed by the next watch.
#[test]
fn the_box_shows_the_runtimes_questions_and_records_what_the_person_chose() {
    let env = Env::new("box");
    let run = env.asked(json!([
        { "question": "Where does the key go?", "suggested": "At the end" },
        "Which tax?", "Which stores?", "Which currency?"
    ]));
    let ids: Vec<String> = (1..=4).map(|n| format!("{run}.{n}")).collect();
    let all: Vec<&str> = ids.iter().map(String::as_str).collect();
    let shown = env.asks(&all);
    assert_eq!(
        shown[0],
        json!({
            "question": format!("[{run}.1] Where does the key go?"),
            "header": "1 ticket",
            "multiSelect": false,
            "options": [
                { "label": "Use the suggestion", "description": "At the end" },
                { "label": "Explain first", "description": "Nothing is recorded; Claude explains it and asks again." },
                { "label": "Not now", "description": "Nothing is recorded; it stays open." },
            ],
        })
    );
    assert_eq!(labels(&shown[1]), ["Explain first", "Not now"]);

    let said = env.chose(response(
        &shown,
        &[
            json!("Use the suggestion"),
            json!("21%, but 9% on food"),
            json!("Not now"),
            json!("Explain first"),
        ],
    ));
    for expected in [
        format!("recorded {run}.1: At the end (the worker's suggestion)\n"),
        format!("recorded {run}.2: 21%, but 9% on food\n"),
        format!("{run}.3 stays open: put off by the person\n"),
        format!("{run}.4 stays open: to be explained first\n"),
        format!("each id alone as a question's text: {run}.4."),
    ] {
        assert!(said.contains(&expected), "{expected}\n{said}");
    }
    assert!(
        !said.contains("factory watch"),
        "explaining comes first: {said}"
    );
    let open: Vec<Value> = env
        .questions(&run)
        .iter()
        .map(|q| q["id"].clone())
        .collect();
    assert_eq!(open, [json!(ids[2]), json!(ids[3])]);

    // Asked again after the explanation; the one put off before is still passed.
    let said = env.chose(response(&env.asks(&[&ids[3]]), &[json!("EUR")]));
    assert!(
        said.contains(&format!(
            "  factory watch {run} --until-waiting --skip {run}.3\n"
        )),
        "{said}"
    );
    // The session's own messages in between don't forget it, and answering it does.
    env.prompt("s1", "and now?");
    let said = env.chose(response(&env.asks(&[&ids[2]]), &[Value::Null]));
    assert!(said.contains(&format!("--skip {run}.3\n")), "{said}");
    let said = env.chose(response(&env.asks(&[&ids[2]]), &[json!("All")]));
    assert!(
        said.contains(&format!("  factory watch {run} --until-waiting\n")),
        "{said}"
    );

    assert_eq!(env.drive_to_wait("resume", &run), 4);
    let answers = env.calls("ticket")[1]["resume"]["answers"].clone();
    assert_eq!(
        answers,
        json!([
            { "question": "Where does the key go?", "answer": "At the end", "notes": "the worker's suggestion" },
            { "question": "Which tax?", "answer": "21%, but 9% on food", "notes": null },
            { "question": "Which stores?", "answer": "All", "notes": null },
            { "question": "Which currency?", "answer": "EUR", "notes": null },
        ])
    );
    let answered = env
        .events(&run)
        .into_iter()
        .find(|e| e["type"] == "item-answered")
        .unwrap();
    assert_eq!(
        answered["source"],
        json!({ "kind": "control-room", "session": "s1" })
    );

    // Its gate: the gate's own answers and never a suggestion.
    let gate = format!("{run}.5");
    let shown = env.asks(&[&gate]);
    assert_eq!(labels(&shown[0]), ["approved", "revise", "Not now"]);
    // Also when the session's last command left it in another repository.
    let elsewhere = env.root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let made = env.command("git", &elsewhere).args(["init", "-q"]).output();
    assert!(made.unwrap().status.success());
    let input = json!({
        "session_id": "s1", "cwd": elsewhere, "hook_event_name": "PreToolUse",
        "tool_name": "AskUserQuestion", "tool_input": call(&[&gate]),
    });
    let out = env.hook_raw("pre-tool", &input.to_string(), &env.hook_vars());
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    assert!(out.stdout.contains(&format!("[{gate}]")), "{}", out.stdout);
    for refused in ["Use the suggestion", "maybe", "Approved"] {
        let said = env.chose(response(&shown, &[json!(refused)]));
        assert!(said.contains("doesn't accept"), "{said}");
        assert!(
            said.contains(&format!(
                "ask again with AskUserQuestion, each id alone as a question's text: {gate}."
            )),
            "{said}"
        );
    }
    let said = env.chose(response(
        &shown,
        &[json!("revise  Add the currency.\nAnd tax.")],
    ));
    assert!(
        said.contains(&format!(
            "recorded {gate}: revise (Add the currency.\nAnd tax.)"
        )),
        "{said}"
    );
    let file = env
        .repo
        .join(format!(".factory/runs/{run}/answers/{gate}.json"));
    let file: Value = serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(
        (&file["answer"], &file["notes"]),
        (&json!("revise"), &json!("Add the currency.\nAnd tax."))
    );
}

#[test]
fn only_the_runtime_words_a_runs_question() {
    let env = Env::new("box-denied");
    let run = env.asked(json!([
        { "question": "Which stores?", "suggested": "Dutch stores" }, "Which tax?"
    ]));
    let (one, two) = (format!("{run}.1"), format!("{run}.2"));
    let with = |key: &str, value: Value| {
        let mut call = call(&[&one]);
        call[key] = value;
        call
    };

    let why = env.denied(with("answers", json!({ &one: "a" })));
    assert!(why.contains("only a person answers"), "{why}");
    env.denied(with(
        "answers",
        json!({ format!("[{one}] Which stores?"): "All" }),
    ));
    env.denied(with("answers", json!("a")));
    env.denied(with("annotations", json!({ &one: { "notes": "sure" } })));
    // An empty one says nothing, and is not passed on.
    let out = env.tool(&env.repo, "AskUserQuestion", with("answers", json!({})));
    assert_eq!(out.code, 0);
    assert!(!out.stdout.contains("answers"), "{}", out.stdout);

    let texts = [
        format!("{one} Do you agree with Dutch stores?"),
        format!("Shall I answer {one} with Dutch stores?"),
        format!("[{one}] Which stores?"),
        format!("../../{one}"),
        format!("{one}/../{two}"),
        format!("{one}{two}"),
    ];
    for text in &texts {
        let why = env.denied(call(&[text]));
        assert!(why.contains("its id alone"), "{text}: {why}");
    }
    let why = env.denied(call(&[&one, "Which colour?"]));
    assert!(why.contains("its id alone"), "{why}");
    let why = env.denied(call(&[&one, &two, &format!(" {one} ")]));
    assert!(why.contains("twice"), "{why}");
    // An id where the person would read it as the question's.
    let mut header = call(&["Which colour?"]);
    header["questions"][0]["options"][0]["description"] = json!(format!("answers {one}"));
    env.denied(header);
    env.denied(json!({ "questions": &one }));
    env.denied(call(&[
        &one,
        &two,
        "20261218-153000.1",
        "20261218-153000.2",
        "20261218-153000.3",
    ]));

    for unknown in [
        "20200101-000000.1".to_string(),
        format!("{run}.9"),
        format!("{run}.01"),
    ] {
        let why = env.denied(call(&[&unknown]));
        assert!(why.contains(&format!("What waits: {one}, {two}")), "{why}");
    }

    // Claude's own questions pass untouched: also with answers, and with what is no item's id.
    let mut own = call(&["Which colour?", "../x.1", &format!("Is run {run} the one?")]);
    own["answers"] = json!({ "Which colour?": "a" });
    let out = env.tool(&env.repo, "AskUserQuestion", own);
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", "")
    );

    // An answered item, and one of a run that is over, wait for nothing.
    env.ok(&["run", "answer", &one, "All"]);
    env.denied(call(&[&one]));
    let log = env.repo.join(format!(".factory/runs/{run}/events.jsonl"));
    let mut events = fs::OpenOptions::new().append(true).open(&log).unwrap();
    writeln!(
        events,
        "{}",
        json!({ "at": "t", "type": "run-failed", "reason": "stopped" })
    )
    .unwrap();
    let why = env.denied(call(&[&two]));
    assert!(why.contains("What waits: nothing"), "{why}");
}

/// Whatever goes wrong, a run's question is not shown and nothing is recorded, and the session
/// is told so.
#[test]
fn a_question_hook_that_fails_lets_nothing_through() {
    let env = Env::new("box-fails");
    let run = env.asked(json!(["Which stores?"]));
    let id = format!("{run}.1");
    let shown = env.asks(&[&id]);
    let good = response(&shown, &[json!("All")]);

    let pre = |cwd: &Path, extra: Value| {
        let mut input = json!({ "session_id": "s1", "cwd": cwd, "tool_name": "AskUserQuestion",
            "tool_input": call(&[&id]) });
        for (key, value) in extra.as_object().unwrap() {
            input[key] = value.clone();
        }
        env.hook_raw(
            "pre-tool",
            &input.to_string(),
            &[
                ("CLAUDE_PROJECT_DIR", cwd.to_str().unwrap()),
                ("AI_AGENT", HOOK_AGENT),
            ],
        )
    };
    let outside = env.root.join("not-a-repo");
    fs::create_dir_all(&outside).unwrap();
    for out in [
        pre(&outside, json!({})),
        pre(&env.repo, json!({ "session_id": null })),
        env.hook_raw(
            "pre-tool",
            &format!("{{\"tool_name\":\"AskUserQuestion\",\"x\":\"{id}"),
            &env.hook_vars(),
        ),
    ] {
        assert_eq!((out.code, out.stdout.as_str()), (2, ""), "{}", out.stderr);
        assert!(
            out.stderr.starts_with("factory: not asked: "),
            "{}",
            out.stderr
        );
    }

    let input = env.post_input("s1", &good);
    let repo = env.repo.to_str().unwrap();
    let mut shapeless: Value = serde_json::from_str(&input).unwrap();
    shapeless["tool_response"] = json!("Error: something");
    let mut elsewhere: Value = serde_json::from_str(&input).unwrap();
    elsewhere["cwd"] = json!(outside);
    let hook = [("CLAUDE_PROJECT_DIR", repo), ("AI_AGENT", HOOK_AGENT)];
    let mut of_no_repo = hook.to_vec();
    of_no_repo[0].1 = outside.to_str().unwrap();
    for (stdin, vars) in [
        // A model that runs the hook itself.
        (input.as_str(), vec![]),
        (
            &input,
            vec![("CLAUDE_PROJECT_DIR", repo), ("AI_AGENT", TOOL_AGENT)],
        ),
        (&shapeless.to_string(), hook.to_vec()),
        (&elsewhere.to_string(), of_no_repo),
        ("not json", hook.to_vec()),
    ] {
        let out = env.hook_raw("post-tool", stdin, &vars);
        assert_eq!((out.code, out.stdout.as_str()), (2, ""), "{stdin}");
        assert!(
            out.stderr.starts_with("factory: nothing was recorded: ")
                && out.stderr.contains("/gate"),
            "{}",
            out.stderr
        );
    }
    // Claude's own question records nothing, and says so while a run waits: it may have been
    // about the run, in words of Claude's.
    let own = response(
        &call(&["Which colour?"])["questions"],
        &[json!(format!("see {id}"))],
    );
    let out = env.hook_raw("post-tool", &env.post_input("s1", &own), &hook);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    let told: Value = serde_json::from_str(&out.stdout).unwrap();
    let told = told["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(told.contains("no run got an answer"), "{told}");
    assert!(told.contains(&format!("\"question\":\"{id}\"")), "{told}");

    // The session of a worker the runtime started.
    let worker = env
        .events(&run)
        .into_iter()
        .find(|e| e["type"] == "stage-started")
        .unwrap()["session"]
        .clone();
    let out = pre(&env.repo, json!({ "session_id": worker }));
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("status: questions"), "{}", out.stderr);
    let out = env.hook_raw(
        "post-tool",
        &env.post_input(worker.as_str().unwrap(), &good),
        &hook,
    );
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert_eq!(env.questions(&run).len(), 1, "nothing was recorded");
}

#[test]
fn an_answer_is_recorded_only_for_the_question_the_person_saw() {
    let env = Env::new("box-response");
    let run = env.asked(json!([
        { "question": "Which stores?", "suggested": "Dutch stores" }, "Which tax?"
    ]));
    let (one, two) = (format!("{run}.1"), format!("{run}.2"));
    let shown = env.asks(&[&one, &two]);
    let nothing = |response: Value, why: &str| {
        let said = env.chose(response);
        assert!(!said.contains("recorded 2"), "{said}");
        assert!(said.contains(why), "{why}\n{said}");
        assert_eq!(env.questions(&run).len(), 2, "{said}");
        said
    };

    // The box closed by itself, with an option highlighted; a reply to the box as a whole; and
    // questions the person skipped.
    let mut away = response(&shown, &[json!("Use the suggestion"), json!("21%")]);
    away["afkTimeoutMs"] = json!(60000);
    nothing(away, "the box closed by itself");
    let mut reply = response(&shown, &[json!("Use the suggestion")]);
    reply["response"] = json!("What is a store here?");
    nothing(reply, "in their own words");
    let mut skipped = response(&shown, &[json!("(skipped)"), json!("")]);
    let text = shown[0]["question"].as_str().unwrap();
    skipped["annotations"] = json!({ text: { "unanswered": "skipped" } });
    let said = nothing(skipped, "put off by the person");
    assert!(said.contains(&format!("--skip {one} {two}\n")), "{said}");

    // Other words than the runtime's, in the text or in what a label says it means.
    let unlike = |change: &dyn Fn(&mut Value)| {
        let mut questions = json!([shown[0]]);
        change(&mut questions[0]);
        response(&questions, &[json!("Use the suggestion")])
    };
    let differs = "did not show it as the runtime recorded it";
    nothing(
        unlike(&|q| q["question"] = json!(format!("[{one}] Which stores"))),
        differs,
    );
    nothing(
        unlike(&|q| q["options"][0]["description"] = json!("Belgian stores")),
        differs,
    );
    nothing(unlike(&|q| q["multiSelect"] = json!(true)), differs);
    nothing(
        unlike(&|q| q["question"] = json!(format!("{one} Which stores?"))),
        "not a question as the runtime writes it",
    );
    nothing(
        unlike(&|q| q["question"] = json!("[20200101-000000.1] Which stores?")),
        "no gate or question has id",
    );
    nothing(
        response(&shown, &[json!(["Use the suggestion"]), Value::Null]),
        "is not a text",
    );
    // An option's label means the option, however it was typed; one that isn't offered can't.
    nothing(
        response(&shown, &[json!(" not now"), json!("EXPLAIN FIRST")]),
        "to be explained first",
    );
    nothing(
        response(&shown, &[Value::Null, json!("Use the suggestion")]),
        "suggested nothing",
    );

    // Answered in a terminal while the box was open, and one question twice in a box.
    env.ok(&["run", "answer", &one, "All"]);
    let twice = json!([shown[0], shown[1], shown[1]]);
    let said = env.chose(response(
        &twice,
        &[json!("Use the suggestion"), json!("21%")],
    ));
    assert!(
        said.contains(&format!(
            "nothing recorded for {one}: it was answered meanwhile"
        )),
        "{said}"
    );
    assert!(said.contains(&format!("recorded {two}: 21%\n")), "{said}");
    assert!(
        said.contains(&format!(
            "nothing recorded for {two}: it was in the box twice"
        )),
        "{said}"
    );
    assert!(
        said.contains(&format!("  factory watch {run} --until-waiting\n")),
        "{said}"
    );
    assert_eq!(env.drive_to_wait("resume", &run), 4);
    let answers = env.calls("ticket")[1]["resume"]["answers"].clone();
    assert_eq!(
        (&answers[0]["answer"], &answers[1]["answer"]),
        (&json!("All"), &json!("21%"))
    );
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
