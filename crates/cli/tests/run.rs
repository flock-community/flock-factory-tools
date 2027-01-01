//! `factory run …` end to end: the real binary in a fresh git repository, with the scripted
//! worker program `factory-test-worker` as the launcher.

mod common;
#[path = "run/queue.rs"]
mod queue;

use std::cell::Cell;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const DEADLINE: Duration = Duration::from_secs(60);
const CHECK: &str = "grep -qx ok status.txt || { echo \"status is $(cat status.txt)\"; exit 1; }";

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

/// A product repository with one commit, a copy of the fixture factory beside it, and the
/// worker's script; all outside the build's own repository.
struct Env {
    root: PathBuf,
    repo: PathBuf,
    factory: PathBuf,
    script: PathBuf,
    calls: PathBuf,
    /// The fake `gh` and nothing else, ahead of the `PATH`.
    bin: PathBuf,
    /// Only the programs a run needs, without any `gh`.
    tools: PathBuf,
    without_gh: Cell<bool>,
    /// Set on every command, as a person's shell would have them.
    extra_env: Vec<(&'static str, String)>,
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

/// Running and not a zombie: this machine's init doesn't reap what the tests end.
fn alive(pid: u32) -> bool {
    let output = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&output.stdout).trim().to_string();
    !stat.is_empty() && !stat.starts_with('Z')
}

fn read_pid(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

impl Env {
    fn new(name: &str) -> Env {
        Env::with_check(name, CHECK, 1800)
    }

    /// The factory copy's `verify-build` check is `command`, not `./gradlew check`.
    fn with_check(name: &str, command: &str, timeout: u64) -> Env {
        Env::in_root(common::temp_root("factory-run", name), command, timeout)
    }

    fn in_root(root: PathBuf, command: &str, timeout: u64) -> Env {
        let env = Env {
            repo: root.join("product"),
            factory: root.join("factory"),
            script: root.join("script.json"),
            calls: root.join("calls.jsonl"),
            bin: root.join("bin"),
            tools: root.join("tools"),
            without_gh: Cell::new(false),
            extra_env: Vec::new(),
            root,
        };
        fs::create_dir_all(&env.bin).unwrap();
        std::os::unix::fs::symlink(
            env!("CARGO_BIN_EXE_factory-test-worker"),
            env.bin.join("gh"),
        )
        .unwrap();
        fs::create_dir_all(&env.tools).unwrap();
        for tool in ["git", "ps", "kill", "sh", "sleep", "grep", "cat"] {
            let found = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .map(|dir| dir.join(tool))
                .find(|path| path.is_file())
                .unwrap_or_else(|| panic!("{tool} is not on the PATH"));
            std::os::unix::fs::symlink(found, env.tools.join(tool)).unwrap();
        }
        copy_tree(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../profile/spec/open-factory-profile/examples/flock-factory"),
            &env.factory,
        );
        let yaml = env.factory.join("factory.yaml");
        let text = fs::read_to_string(&yaml).unwrap();
        let original = r#"checks: [{ run: "./gradlew check", timeout: 1800 }]"#;
        assert!(text.contains(original));
        let replaced = format!(
            "checks: [{{ run: {}, timeout: {timeout} }}]",
            json!(command)
        );
        fs::write(&yaml, text.replace(original, &replaced)).unwrap();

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

    /// Nothing here may depend on this machine's git settings, which sign every commit, nor
    /// on its `gh`. The tests' own Claude Code session must not show through either.
    fn command(&self, program: &str, dir: &Path) -> Command {
        let mut command = Command::new(program);
        let path = if self.without_gh.get() {
            self.tools.clone().into_os_string()
        } else {
            let mut dirs = vec![self.bin.clone()];
            dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
            std::env::join_paths(dirs).unwrap()
        };
        command
            .current_dir(dir)
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .env("FACTORY_TEST_WORKER_SCRIPT", &self.script)
            .env("FACTORY_TEST_GH_LOG", self.root.join("gh.jsonl"))
            .env("PATH", path)
            // Never this machine's own login.
            .env("CLAUDE_CODE_OAUTH_TOKEN", "test")
            // Nor its settings for a queue.
            .env("FACTORY_SETTINGS_READ", "1")
            .env_remove("CLAUDECODE")
            .env_remove("ORCA_CLI_COMMAND")
            .envs(self.extra_env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null());
        command
    }

    /// A bare repository beside the product, as its `origin`.
    fn origin(&self) -> PathBuf {
        let origin = self.root.join("origin.git");
        self.git_in(
            &self.root,
            &["init", "-q", "--bare", origin.to_str().unwrap()],
        );
        self.git(&["remote", "add", "origin", origin.to_str().unwrap()]);
        origin
    }

    /// What the fake `gh` was called with.
    fn gh_calls(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("gh.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// The run's review log as its lines.
    fn review(&self, run: &str) -> Vec<Value> {
        self.git(&["show", &format!("refs/orf/{run}:review.jsonl")])
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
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

    fn plays(&self, plays: Value) {
        let script = json!({
            "factory": env!("CARGO_BIN_EXE_factory"),
            "calls": self.calls,
            "plays": plays,
        });
        fs::write(&self.script, script.to_string()).unwrap();
    }

    fn factory_command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_factory"), dir);
        command.args(common::unconfined(args));
        command
    }

    fn run_in(&self, dir: &Path, args: &[&str]) -> Output {
        let output = self.factory_command(dir, args).output().unwrap();
        Output {
            code: output.status.code().expect("exited, not killed"),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(&self.repo, args)
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert_eq!(output.code, 0, "{args:?}: {}", output.stderr);
        output.stdout
    }

    fn start(&self, extra: &[&str]) -> String {
        let factory = self.factory.to_str().unwrap();
        let mut args = vec!["run", "start", factory, "--idea", "Add a price endpoint."];
        args.extend_from_slice(extra);
        self.ok(&args).trim().to_string()
    }

    fn launcher_args(command: &str, run: &str, extra: &[&str]) -> Vec<String> {
        let mut args: Vec<String> = ["run", command, run, "--launcher"]
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        args.push(env!("CARGO_BIN_EXE_factory-test-worker").to_string());
        args.extend(extra.iter().map(|s| s.to_string()));
        args
    }

    /// `drive` or `resume` in the foreground.
    fn drive(&self, command: &str, run: &str, extra: &[&str]) -> Output {
        let args = Env::launcher_args(command, run, extra);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run(&args)
    }

    /// `drive` or `resume` as a second process, as in its own terminal.
    fn spawn(&self, command: &str, run: &str, extra: &[&str]) -> Background {
        let args = Env::launcher_args(command, run, extra);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let (out, err) = (
            self.root.join(format!("{command}-{n}.out")),
            self.root.join(format!("{command}-{n}.err")),
        );
        let child = self
            .factory_command(&self.repo, &args)
            .stdout(File::create(&out).unwrap())
            .stderr(File::create(&err).unwrap())
            .spawn()
            .unwrap();
        Background {
            child: common::Spawned(child),
            out,
            err,
        }
    }

    fn run_dir(&self, run: &str) -> PathBuf {
        self.repo.join(".factory/runs").join(run)
    }

    fn events(&self, run: &str) -> Vec<Value> {
        fs::read_to_string(self.run_dir(run).join("events.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn of(&self, run: &str, kind: &str) -> Vec<Value> {
        self.events(run)
            .into_iter()
            .filter(|e| e["type"] == kind)
            .collect()
    }

    fn state(&self, run: &str) -> Value {
        serde_json::from_str(&fs::read_to_string(self.run_dir(run).join("run.json")).unwrap())
            .unwrap()
    }

    /// The requests the worker program got for this key, in order.
    fn calls(&self, key: &str) -> Vec<Value> {
        fs::read_to_string(&self.calls)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|call| call["key"] == key)
            .map(|call| call["request"].clone())
            .collect()
    }

    fn questions(&self, run: &str) -> Vec<Value> {
        let text = self.ok(&["run", "questions", run, "--json"]);
        serde_json::from_str::<Value>(&text)
            .unwrap()
            .as_array()
            .unwrap()
            .clone()
    }

    /// Waits until exactly one item is open and it is a gate or question of this stage.
    fn wait_item(&self, run: &str, kind: &str, stage: &str) -> Value {
        wait_for(&format!("a {kind} of {stage}"), || {
            let open = self.questions(run);
            (open.len() == 1 && open[0]["kind"] == kind && open[0]["stage"] == stage)
                .then(|| open[0].clone())
        })
    }

    fn answer(&self, id: &str, answer: &str, notes: Option<&str>) {
        let mut args = vec!["run", "answer", id, answer];
        args.extend(notes);
        self.ok(&args);
    }
}

struct Background {
    child: common::Spawned,
    out: PathBuf,
    err: PathBuf,
}

impl Background {
    fn wait(mut self) -> Output {
        let start = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() > DEADLINE {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!(
                    "the driver did not end:\n{}\n{}",
                    fs::read_to_string(&self.out).unwrap(),
                    fs::read_to_string(&self.err).unwrap()
                );
            }
            sleep(Duration::from_millis(20));
        };
        Output {
            code: status.code().expect("exited, not killed"),
            stdout: fs::read_to_string(&self.out).unwrap(),
            stderr: fs::read_to_string(&self.err).unwrap(),
        }
    }

    /// As if its terminal was closed hard: no chance to clean up.
    fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

fn done(summary: &str) -> Value {
    json!({ "result": { "structured_output": { "status": "done", "summary": summary } } })
}

fn choice(stage: &str) -> Value {
    json!([{ "result": { "structured_output": { "choice": stage } } }])
}

fn risk(value: f64) -> Value {
    json!([{ "orf": [
        { "type": "tag", "target": "diff", "tag": { "id": "risk", "by": "risk@1.0.0", "value": value } },
        { "type": "comment", "comment": { "id": "c-cache", "kind": "note", "body": "Consider a cache." } }
    ] }])
}

// ---- run start

#[test]
fn start_cuts_the_branch_and_worktree_and_creates_the_state() {
    let env = Env::new("start");
    let head = env.git(&["rev-parse", "HEAD"]).trim().to_string();
    let input = env.root.join("idea.md");
    fs::write(&input, "Prices per store.\n").unwrap();
    let factory = env.factory.to_str().unwrap();
    let run = env
        .ok(&[
            "run",
            "start",
            factory,
            "--input",
            input.to_str().unwrap(),
            "--ticket",
            "PRICE-1",
        ])
        .trim()
        .to_string();

    assert!(
        run.len() == 15
            && run.as_bytes()[8] == b'-'
            && run.replace('-', "").bytes().all(|b| b.is_ascii_digit()),
        "{run}"
    );
    let branch = format!("factory/{run}");
    assert_eq!(env.git(&["rev-parse", &branch]).trim(), head);
    let worktree = env.run_dir(&run).join("worktree");
    assert_eq!(
        env.git_in(&worktree, &["branch", "--show-current"]).trim(),
        branch
    );
    assert_eq!(env.git(&["branch", "--show-current"]).trim(), "main");
    let exclude = fs::read_to_string(env.repo.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.matches(".factory/").count(), 1);
    assert_eq!(
        env.git(&["status", "--porcelain"]),
        "",
        "no tracked file changes"
    );

    let state = env.state(&run);
    assert_eq!(state["status"], "created");
    assert_eq!(state["ticket"], "PRICE-1");
    assert_eq!(state["input"], "Prices per store.\n");
    assert_eq!(state["branch"], branch);
    assert_eq!(state["factory"]["ref"], env.factory.to_str().unwrap());
    assert_eq!(state["factory"]["version"], "2.0.0");

    // A second run in the same second gets its own id; the exclude entry stays one.
    let second = env.start(&[]);
    let third = env.start(&[]);
    assert!(second != run && third != second && third != run);
    let exclude = fs::read_to_string(env.repo.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.matches(".factory/").count(), 1);
}

#[test]
fn start_refuses_outside_a_repository_an_invalid_factory_and_a_busy_ticket() {
    let env = Env::new("start-refusals");
    let factory = env.factory.to_str().unwrap();

    let outside = env.root.join("not-a-repo");
    fs::create_dir_all(&outside).unwrap();
    let refused = env.run_in(&outside, &["run", "start", factory, "--idea", "x"]);
    assert_eq!(refused.code, 2, "{}", refused.stderr);
    assert!(
        refused.stderr.contains("not in a git repository"),
        "{}",
        refused.stderr
    );

    let broken = env.root.join("broken");
    copy_tree(&env.factory, &broken);
    fs::remove_file(broken.join("stages/build.md")).unwrap();
    let refused = env.run(&["run", "start", broken.to_str().unwrap(), "--idea", "x"]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    assert!(refused.stderr.contains("build.md"), "{}", refused.stderr);
    let refused = env.run(&["run", "start", env.root.to_str().unwrap(), "--idea", "x"]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);

    let first = env.start(&["--ticket", "PRICE-1"]);
    let refused = env.run(&[
        "run", "start", factory, "--idea", "x", "--ticket", "PRICE-1",
    ]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    assert!(refused.stderr.contains(&first), "{}", refused.stderr);
    env.start(&["--ticket", "PRICE-2"]);

    let refused = env.run(&["run", "start", factory]);
    assert_eq!(refused.code, 2, "--idea or --input");

    // The runtime's commits are the user's: no identity, no run.
    env.git(&["config", "--unset", "user.name"]);
    env.git(&["config", "--unset", "user.email"]);
    env.git(&["config", "user.useConfigOnly", "true"]);
    let refused = env.run(&["run", "start", factory, "--idea", "x"]);
    assert_eq!(refused.code, 2, "{}", refused.stderr);
    assert!(
        refused.stderr.contains("git config --global user.email"),
        "{}",
        refused.stderr
    );
}

// ---- deliver

#[test]
fn deliver_runs_to_the_merge_gate_and_ends_with_one_commit_per_quiet_point() {
    let env = Env::new("deliver");
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [
            { "write": { "src/Price.kt": "fun price() = 1\n", "status.txt": "fail\n" }, "sleep_ms": 300 },
            { "write": { "src/Price.kt": "fun price() = 2\n", "status.txt": "ok\n" } }
        ],
        "acceptance-tests": [
            { "write": { "src/acceptanceTest/PriceTest.kt": "test\n" }, "sleep_ms": 300 }
        ],
        "risk": risk(0.1),
    }));
    let run = env.start(&["--ticket", "PRICE-7"]);
    let base = env.git(&["rev-parse", "HEAD"]).trim().to_string();

    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "merge");
    assert_eq!(gate["gate"], "merge");
    assert_eq!(gate["answers"], json!(["merge", "rework"]));
    env.answer(gate["id"].as_str().unwrap(), "merge", None);
    let drove = driver.wait();
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    assert!(drove.stdout.contains("item-opened"), "{}", drove.stdout);
    assert!(drove.stdout.contains(" run-done\n"), "{}", drove.stdout);
    assert_eq!(env.state(&run)["status"], "done");

    // The foreman chose the start; the low risk chose the light review, and nobody was asked.
    assert_eq!(
        env.calls("choice:start")[0]["purpose"]["eligible"],
        json!(["ticket", "prepare"])
    );
    assert!(env.calls("choice:qa-run").is_empty());
    assert_eq!(env.calls("review-light").len(), 1);
    assert!(env.calls("review-full").is_empty());

    // Build and acceptance tests ran together, and their work is one commit.
    let started: Vec<String> = env
        .events(&run)
        .iter()
        .filter(|e| e["type"] == "stage-started" || e["type"] == "worker-exited")
        .map(|e| {
            format!(
                "{} {}",
                e["type"].as_str().unwrap(),
                e["stage"].as_str().unwrap()
            )
        })
        .collect();
    let first_exit = started
        .iter()
        .position(|e| {
            e.starts_with("worker-exited build") || e.starts_with("worker-exited acceptance")
        })
        .unwrap();
    assert!(started[..first_exit].contains(&"stage-started build".to_string()));
    assert!(started[..first_exit].contains(&"stage-started acceptance-tests".to_string()));
    let branch = format!("factory/{run}");
    let commits: Vec<String> = env
        .git(&["rev-list", "--reverse", &format!("{base}..{branch}")])
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        commits.len(),
        2,
        "build with acceptance tests, then build again"
    );
    let files = env.git(&["show", "--name-only", "--format=", &commits[0]]);
    assert_eq!(
        files.lines().collect::<Vec<_>>(),
        [
            "src/Price.kt",
            "src/acceptanceTest/PriceTest.kt",
            "status.txt"
        ]
    );
    assert_eq!(
        env.git(&["log", "-1", "--format=%an", &branch]).trim(),
        "Product Owner"
    );
    // A done run's worktree is gone; its branch holds the work.
    let worktree = env.run_dir(&run).join("worktree");
    assert!(!worktree.exists());
    assert!(
        !env.git(&["worktree", "list"]).contains(&run),
        "{}",
        env.git(&["worktree", "list"])
    );
    // Driving it again says so, before it looks for a sync or the worktree.
    for command in ["drive", "resume"] {
        let again = env.run(&["run", command, &run]);
        assert_eq!(again.code, 0, "{}", again.stderr);
        assert_eq!(again.stdout, "");
        assert_eq!(
            again.stderr,
            format!("factory run {command}: run {run} is already done; nothing to drive\n")
        );
    }

    // The check really ran; its failure sent the run back to build with the output.
    let failed = env.of(&run, "stage-failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(
        (failed[0]["stage"].as_str(), failed[0]["to"].as_str()),
        (Some("verify-build"), Some("build"))
    );
    let build = env.calls("build");
    assert_eq!(build.len(), 2);
    assert_eq!(build[1]["round"], 2);
    assert!(
        build[1]["input"]
            .as_str()
            .unwrap()
            .contains("status is fail"),
        "{}",
        build[1]["input"]
    );
    let log = fs::read_to_string(env.run_dir(&run).join("checks/verify-build-1.log")).unwrap();
    assert!(
        log.contains("status is fail") && log.ends_with("-- failed\n"),
        "{log}"
    );

    // The review: one diff event per head, readable with `factory orf`.
    let reference = format!("refs/orf/{run}");
    let view = env.ok(&["orf", "view", "--ref", &reference]);
    let view: Value = serde_json::from_str(&view).unwrap();
    assert_eq!(view["diff"]["head"], commits[1].as_str());
    assert_eq!(view["diff"]["base"], base.as_str());
    assert_eq!(view["diff"]["ticket"], "PRICE-7");
    assert_eq!(view["diff"]["run"], run.as_str());
    let log = env.git(&["show", &format!("{reference}:review.jsonl")]);
    let heads: Vec<String> = log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["type"] == "diff")
        .map(|e| e["diff"]["head"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        heads,
        [base.clone(), commits[0].clone(), commits[1].clone()]
    );

    // Where its time went: the failed check, and the run by its ticket.
    let times = env.ok(&["run", "times"]);
    assert!(times.starts_with("1 finished run, on average "), "{times}");
    assert!(times.contains("1 x verify-build: run: grep"), "{times}");
    assert!(times.contains(&format!("{run} PRICE-7")), "{times}");

    // Status tells the story.
    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.starts_with(&format!("run {run}: done\n")),
        "{status}"
    );
    assert!(
        status.contains("verify-build round 1: run: grep"),
        "{status}"
    );
    assert!(status.contains("    status is fail"), "{status}");
    assert!(
        status.contains("c-cache (note): Consider a cache."),
        "{status}"
    );
    assert!(status.contains("stage-started build round 2"), "{status}");

    // Without an `origin`, the run ends at its branch.
    let published = &env.of(&run, "published")[0];
    assert_eq!(published["pushed"], false);
    let note = published["note"].as_str().unwrap();
    assert!(
        note.contains("no `origin` remote") && note.contains(&branch),
        "{note}"
    );
    let result = env.run_dir(&run).join("result.md");
    assert_eq!(published["result"], json!(result));
    assert!(result.is_file());
    assert!(env.gh_calls().is_empty());
}

#[test]
fn high_risk_takes_the_full_review_and_a_slow_check_is_ended_at_its_timeout() {
    let sleeper_dir = common::Scratch::new("factory-run", "sleeper");
    let sleeper = sleeper_dir.join("sleeper.pid");
    let command = format!(
        "if grep -qx slow status.txt; then sleep 30 & echo $! > {}; wait; fi; grep -qx ok status.txt",
        sleeper.display()
    );
    let env = Env::with_check("slow-check", &command, 1);
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [
            { "write": { "status.txt": "slow\n" } },
            { "write": { "status.txt": "ok\n" } }
        ],
        "risk": risk(0.8),
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "merge");
    env.answer(gate["id"].as_str().unwrap(), "merge", None);
    let drove = driver.wait();
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let checks = env.of(&run, "checks-evaluated");
    let first = &checks
        .iter()
        .find(|c| c["stage"] == "verify-build")
        .unwrap()["results"][0];
    assert_eq!(first["passed"], false);
    assert!(
        first["detail"]
            .as_str()
            .unwrap()
            .contains("timed out after 1 s"),
        "{first}"
    );
    let pid = read_pid(&sleeper).expect("the check started its sleeper");
    let _ = fs::remove_file(&sleeper);
    assert!(!alive(pid), "the check's process group was ended");

    // An edge condition chose a route: the words of the input, never a check's.
    assert!(
        drove
            .stdout
            .contains("edge-conditions qa-run round 1: orf: tag-below risk 0.3 did not hold\n"),
        "{}",
        drove.stdout
    );
    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.contains(
            "edge-conditions qa-run round 1: orf: tag-below risk 0.3 did not hold → review-full\n"
        ),
        "{status}"
    );
    for text in [&drove.stdout, &status] {
        assert!(!text.contains("tag-below risk 0.3 failed"), "{text}");
    }

    // No choice was needed: the condition did not hold and one edge has none.
    assert!(env.calls("choice:qa-run").is_empty());
    assert_eq!(env.calls("review-full").len(), 1);
    assert_eq!(env.calls("verify-findings").len(), 1);
    assert!(env.calls("review-light").is_empty());
}

// ---- define

#[test]
fn define_asks_questions_resumes_the_session_and_loops_on_revise() {
    let env = Env::new("define");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [
            { "result": { "structured_output": { "status": "questions", "questions": ["Which stores?"] }, "session_id": "s-ticket" } },
            done("tickets written"),
            done("tickets revised")
        ],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);

    let question = env.wait_item(&run, "question", "ticket");
    assert_eq!(question["prompt"], "Which stores?");
    assert_eq!(question["answers"], json!([]));
    let id = question["id"].as_str().unwrap().to_string();
    assert_eq!(id, format!("{run}.1"));
    let text = env.ok(&["run", "questions"]);
    assert!(
        text.starts_with(&format!(
            "{id}  question of ticket, round 1\n  Which stores?\n  answer: any text\n"
        )),
        "{text}"
    );

    // One driver at a time, also while it waits.
    let second = env.drive("drive", &run, &[]);
    assert_eq!(second.code, 2, "{}", second.stderr);
    assert!(
        second.stderr.contains("is driving this run"),
        "{}",
        second.stderr
    );

    env.answer(&id, "Dutch stores", Some("Only the big ones."));
    let gate = env.wait_item(&run, "gate", "ticket");
    assert_eq!(gate["gate"], "approve");
    env.answer(
        gate["id"].as_str().unwrap(),
        "revise",
        Some("Add the currency."),
    );
    let again = wait_for("the gate of round 2", || {
        let open = env.questions(&run);
        (open.len() == 1 && open[0]["round"] == 2).then(|| open[0].clone())
    });
    env.answer(again["id"].as_str().unwrap(), "approved", None);
    let drove = driver.wait();
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let ticket = env.calls("ticket");
    assert_eq!(ticket.len(), 3);
    assert_eq!(ticket[1]["round"], 1);
    // The session the worker reported goes on.
    assert_eq!(ticket[1]["session"], "s-ticket");
    assert_eq!(ticket[1]["resume"]["session"], "s-ticket");
    assert_eq!(
        ticket[1]["resume"]["answers"],
        json!([{ "question": "Which stores?", "answer": "Dutch stores", "notes": "Only the big ones." }])
    );
    assert_eq!(ticket[2]["round"], 2);
    assert_eq!(ticket[2]["resume"], Value::Null);
    assert!(
        ticket[2]["input"]
            .as_str()
            .unwrap()
            .contains("Add the currency.")
    );
    let exits = env.of(&run, "worker-exited");
    assert_eq!(
        exits[0]["session"], "s-ticket",
        "the session the worker reported"
    );
    assert!(
        exits[0]["command_line"]
            .as_str()
            .unwrap()
            .ends_with("factory-test-worker")
    );
}

fn asks(questions: Value) -> Value {
    json!({ "result": { "structured_output": { "status": "questions", "questions": questions } } })
}

#[test]
fn a_suggested_answer_is_shown_wherever_the_question_is() {
    let env = Env::new("suggested");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [asks(json!([
            { "question": "Which stores?", "suggested": "Dutch stores\nand Belgian ones" }, "Which tax?"
        ]))],
    }));
    let run = env.start(&[]);
    let drove = env.drive("drive", &run, &["--no-wait"]);
    assert_eq!(drove.code, 4, "{}", drove.stderr);
    let shown = format!(
        "{run}.1  question of ticket, round 1\n  Which stores?\n  suggested: Dutch stores\n    \
         and Belgian ones\n  answer: any text\n{run}.2  question of ticket, round 1\n  Which tax?\n  \
         answer: any text\n"
    );
    assert_eq!(env.ok(&["run", "questions"]), shown);
    let status = env.ok(&["run", "status"]);
    assert!(status.contains("  suggested: Dutch stores\n"), "{status}");
    let json = env.questions(&run);
    assert_eq!(json[0]["suggested"], "Dutch stores\nand Belgian ones");
    assert_eq!(json[1].get("suggested"), None);
}

/// A run whose ticket worker asked `questions`, with its driver gone again.
fn asked(env: &Env, questions: Value) -> String {
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [asks(questions), done("tickets written")],
    }));
    // Each run plays the script from its first play.
    let _ = fs::remove_file(&env.calls);
    let run = env.start(&[]);
    assert_eq!(env.drive("drive", &run, &["--no-wait"]).code, 4);
    run
}

#[test]
fn a_number_alone_answers_the_one_run_that_waits() {
    let env = Env::new("number");
    // An unfinished run that waits for nothing doesn't make a number ambiguous.
    env.start(&[]);
    let nothing = env.run(&["run", "answer", "1", "x"]);
    assert_eq!(nothing.code, 1, "{}", nothing.stderr);
    assert!(
        nothing.stderr.contains("nothing waits"),
        "{}",
        nothing.stderr
    );

    let first = asked(&env, json!(["Which stores?", "Which tax?"]));
    assert_eq!(
        env.ok(&["run", "answer", "2", "21%"]),
        format!("{first}.2: 21%\n")
    );
    let unknown = env.run(&["run", "answer", "3", "x"]);
    assert_eq!(unknown.code, 1);
    assert!(
        unknown.stderr.contains(&format!("id {first}.3")),
        "{}",
        unknown.stderr
    );

    let second = asked(&env, json!(["Which currency?"]));
    let several = env.run(&["run", "answer", "1", "x"]);
    assert_eq!(several.code, 1);
    assert!(
        several
            .stderr
            .contains(&format!("one of: {first}.1, {second}.1")),
        "{}",
        several.stderr
    );
    assert_eq!(
        (env.questions(&first).len(), env.questions(&second).len()),
        (1, 1)
    );
}

#[test]
fn answer_suggested_takes_every_suggestion_and_leaves_the_rest() {
    let env = Env::new("answer-suggested");
    let run = asked(
        &env,
        json!([{ "question": "Which stores?", "suggested": "Dutch stores" }, "Which tax?"]),
    );
    let answered = env.run(&["run", "answer", "--suggested"]);
    assert_eq!(answered.code, 0, "{}", answered.stderr);
    assert_eq!(
        answered.stdout,
        format!("{run}.1: Dutch stores (the worker's suggestion)\n")
    );
    assert!(
        answered
            .stderr
            .contains(&format!("still waiting for you: {run}.2\n")),
        "{}",
        answered.stderr
    );
    let none = env.run(&["run", "answer", "--suggested", &run]);
    assert_eq!(none.code, 1);
    assert!(
        none.stderr
            .contains("no open question carries a suggestion"),
        "{}",
        none.stderr
    );

    env.answer("2", "21%", None);
    assert_eq!(env.drive("resume", &run, &["--no-wait"]).code, 4);
    let recorded = env.of(&run, "item-answered");
    assert_eq!(recorded[0]["answer"], "Dutch stores");
    assert_eq!(recorded[0]["notes"], "the worker's suggestion");
    assert_eq!(recorded[0]["source"], json!({ "kind": "terminal" }));
    assert_eq!(recorded[1]["notes"], Value::Null);

    // The gate that follows has no suggestion, whatever the worker wrote.
    let gate = env.run(&["run", "answer", "--suggested"]);
    assert_eq!(gate.code, 1, "{}", gate.stdout);
    assert_eq!(env.questions(&run).len(), 1);
    for bad in [
        &["run", "answer", "1"][..],
        &["run", "answer", "--suggested", &run, "x"][..],
    ] {
        assert_eq!(env.run(bad).code, 2, "{bad:?}");
    }
}

// ---- interruptions and limits

#[test]
fn an_interrupted_worker_stops_drive_and_resume_goes_on_in_the_same_round() {
    let env = Env::new("interrupted");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "write": { "half.txt": "half\n" }, "exit": 143 }, done("tickets written")],
    }));
    let run = env.start(&[]);
    let drove = env.drive("drive", &run, &[]);
    assert_eq!(drove.code, 3, "{}\n{}", drove.stdout, drove.stderr);
    assert!(
        drove.stderr.contains(&format!("factory run resume {run}")),
        "{}",
        drove.stderr
    );
    assert!(!env.run_dir(&run).join("lock").exists());
    // The recorded status is still `running`; what a person needs is that it was interrupted,
    // and how to go on.
    let shown = env.ok(&["run", "status", &run]);
    assert!(
        shown.starts_with(&format!(
            "run {run}: interrupted: go on with `factory run resume {run}`\n"
        )),
        "{shown}"
    );
    let worktree = env.run_dir(&run).join("worktree");
    assert!(
        worktree.join("half.txt").exists(),
        "nothing committed, nothing thrown away yet"
    );

    let resumed = env.spawn("resume", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    assert!(
        !worktree.join("half.txt").exists(),
        "back at the last commit"
    );
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    let resumed = resumed.wait();
    assert_eq!(resumed.code, 0, "{}\n{}", resumed.stdout, resumed.stderr);

    let starts = env.of(&run, "stage-started");
    let modes: Vec<(u64, &str)> = starts
        .iter()
        .map(|s| (s["round"].as_u64().unwrap(), s["mode"].as_str().unwrap()))
        .collect();
    assert_eq!(modes, [(1, "start"), (1, "restart")]);
}

#[test]
fn resume_puts_the_branch_back_at_the_recorded_head() {
    let env = Env::new("resume-head");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "write": { "half.txt": "half\n" }, "exit": 143 }, done("tickets written")],
    }));
    let run = env.start(&[]);
    let drove = env.drive("drive", &run, &[]);
    assert_eq!(drove.code, 3, "{}\n{}", drove.stdout, drove.stderr);
    let recorded = env.state(&run)["head"].as_str().unwrap().to_string();
    // What a dead worker could have left: a commit of its own on the run's branch.
    let worktree = env.run_dir(&run).join("worktree");
    env.git_in(&worktree, &["add", "-A"]);
    env.git_in(&worktree, &["commit", "-q", "-m", "left behind"]);
    let branch = format!("factory/{run}");
    assert_ne!(env.git(&["rev-parse", &branch]).trim(), recorded);

    let resumed = env.spawn("resume", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    assert_eq!(env.git(&["rev-parse", &branch]).trim(), recorded);
    assert!(!worktree.join("half.txt").exists());
    let log = env.git(&["log", "--format=%s", &branch]);
    assert!(!log.contains("left behind"), "{log}");
    // Put back before the stage started again, not caught afterwards as a worker's commit.
    assert_eq!(env.of(&run, "work-rejected"), Vec::<Value>::new());
    let rounds: Vec<Value> = env
        .of(&run, "stage-started")
        .iter()
        .map(|s| json!([s["round"], s["mode"]]))
        .collect();
    assert_eq!(rounds, [json!([1, "start"]), json!([1, "restart"])]);
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    let resumed = resumed.wait();
    assert_eq!(resumed.code, 0, "{}\n{}", resumed.stdout, resumed.stderr);
}

#[test]
fn a_worker_past_its_time_limit_is_ended_with_its_group_and_fails_the_stage() {
    let env = Env::new("worker-timeout");
    let child = env.root.join("grandchild.pid");
    // Claude Code runs shell commands in process groups of their own.
    let session_child = env.root.join("session-child.pid");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [
            { "child": child, "session_child": session_child, "sleep_ms": 30000 },
            done("tickets written")
        ],
    }));
    let run = env.start(&[]);
    let started = Instant::now();
    let driver = env.spawn("drive", &run, &["--worker-timeout", "0.5"]);
    let gate = env.wait_item(&run, "gate", "ticket");
    assert!(started.elapsed() < Duration::from_secs(20));
    let grandchild = read_pid(&child).expect("the worker started a process");
    assert!(!alive(grandchild), "the worker's whole group was ended");
    let own = read_pid(&session_child).expect("the worker started a process of its own");
    assert!(!alive(own), "the worker's whole tree was ended");

    let exits = env.of(&run, "worker-exited");
    assert_eq!(exits[0]["timed_out"], true);
    assert_eq!(exits[0]["outcome"]["status"], "failed");
    assert_eq!(
        exits[1]["round"], 2,
        "a failed worker starts its stage again"
    );
    assert!(!env.run_dir(&run).join("workers/ticket-1/pid").exists());
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    assert_eq!(driver.wait().code, 0);
}

#[test]
fn resume_takes_over_a_stale_lock_and_ends_the_worker_left_behind() {
    let env = Env::new("leftover");
    let session_child = env.root.join("session-child.pid");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [
            { "write": { "half.txt": "half\n" }, "session_child": session_child, "sleep_ms": 60000 },
            done("tickets written")
        ],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let pid_file = env.run_dir(&run).join("workers/ticket-1/pid");
    // The record with the start time: a worker is only ended on that one's word.
    let worker = wait_for("the worker's pid file", || {
        let held: Value = serde_json::from_str(&fs::read_to_string(&pid_file).ok()?).ok()?;
        held["started"].as_str()?;
        held["pid"].as_u64()
    }) as u32;
    let worktree = env.run_dir(&run).join("worktree");
    wait_for("the worker's half done work", || {
        worktree.join("half.txt").exists().then_some(())
    });
    let driver_pid = driver.child.id();
    let shown = env.ok(&["run", "status", &run]);
    assert!(
        shown.starts_with(&format!("run {run}: running\n")),
        "{shown}"
    );
    driver.kill();
    assert!(alive(worker), "the worker is in a group of its own");
    let shown = env.ok(&["run", "status", &run]);
    assert!(
        shown.starts_with(&format!(
            "run {run}: running, but its driver (process {driver_pid}) is gone: go on with `factory run resume {run}`\n"
        )),
        "{shown}"
    );

    let refused = env.drive("drive", &run, &[]);
    assert_eq!(refused.code, 2, "{}", refused.stderr);
    assert!(
        refused.stderr.contains("use `resume`"),
        "{}",
        refused.stderr
    );

    let resumed = env.spawn("resume", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    assert!(!alive(worker), "resume ended the leftover worker");
    let own = read_pid(&session_child).expect("the worker started a process of its own");
    assert!(!alive(own), "and its whole tree");
    assert!(!worktree.join("half.txt").exists());
    assert_eq!(env.of(&run, "resumed")[0]["stages"], json!(["ticket"]));
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    let resumed = resumed.wait();
    assert_eq!(resumed.code, 0, "{}\n{}", resumed.stdout, resumed.stderr);
    assert!(!env.run_dir(&run).join("lock").exists());
}

// ---- answers, questions, status, which run

#[test]
fn answer_refuses_unknown_ids_answers_not_allowed_and_a_second_answer() {
    let env = Env::new("answers");
    env.plays(json!({ "choice:start": choice("ticket") }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    let id = gate["id"].as_str().unwrap();

    let status = env.ok(&["run", "status"]);
    assert!(
        status.starts_with(&format!("run {run}: waiting\n")),
        "{status}"
    );
    // Without the run named: a screen, not the record.
    assert!(!status.contains("failed checks:"), "{status}");
    assert!(status.contains("history, the last 10 of "), "{status}");
    assert!(
        status.ends_with(&format!(": `factory run status {run}`\n")),
        "{status}"
    );
    let whole = env.ok(&["run", "status", &run]);
    assert!(whole.contains("\nhistory:\n"), "{whole}");
    assert!(whole.contains("failed checks:\n  none\n"), "{whole}");
    assert!(
        status.contains(&format!(
            "waiting for you:\n  {id}  gate approve of ticket, round 1\n"
        )),
        "{status}"
    );
    let text = env.ok(&["run", "questions", &run]);
    assert!(text.contains("  answers: approved, revise\n"), "{text}");

    for unknown in ["nope", "nope.1", &format!("{run}.9"), "../x.1"] {
        let refused = env.run(&["run", "answer", unknown, "approved"]);
        assert_eq!(refused.code, 1, "{unknown}: {}", refused.stderr);
        assert!(
            refused.stderr.contains("no gate or question has id"),
            "{}",
            refused.stderr
        );
    }
    let refused = env.run(&["run", "answer", id, "maybe"]);
    assert_eq!(refused.code, 1);
    assert!(
        refused.stderr.contains("its answers are: approved, revise"),
        "{}",
        refused.stderr
    );

    // From inside the run's worktree, too.
    let worktree = env.run_dir(&run).join("worktree");
    let answered = env.run_in(&worktree, &["run", "answer", id, "approved"]);
    assert_eq!(answered.code, 0, "{}", answered.stderr);
    let refused = env.run(&["run", "answer", id, "approved"]);
    assert_eq!(refused.code, 1);
    assert!(
        refused.stderr.contains("already answered"),
        "{}",
        refused.stderr
    );
    assert_eq!(env.questions(&run), Vec::<Value>::new());
    let drove = driver.wait();
    assert_eq!(drove.code, 0);
    assert_eq!(
        env.ok(&["run", "questions", &run]),
        "nothing waits for an answer\n"
    );

    // `run answer` records that it came from a terminal, and every view of the run says so.
    let file: Value = serde_json::from_str(
        &fs::read_to_string(env.run_dir(&run).join(format!("answers/{id}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(file["source"], json!({ "kind": "terminal" }));
    let answered = env
        .events(&run)
        .into_iter()
        .find(|e| e["type"] == "item-answered")
        .unwrap();
    assert_eq!(answered["source"], json!({ "kind": "terminal" }));
    let line = format!(
        "{} item-answered {id}: approved (from a terminal)\n",
        answered["at"].as_str().unwrap()
    );
    assert!(
        drove.stdout.contains(&line),
        "{line}\n---\n{}",
        drove.stdout
    );
    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.contains(&format!("  {line}")),
        "{line}\n---\n{status}"
    );
}

#[test]
fn a_run_is_named_unless_exactly_one_is_unfinished() {
    let env = Env::new("which-run");
    let none = env.run(&["run", "status"]);
    assert_eq!(none.code, 2);
    assert!(none.stderr.contains("no run yet"), "{}", none.stderr);
    let none = env.run(&["run", "questions"]);
    assert_eq!(none.code, 2);
    assert!(none.stderr.contains("no unfinished run"), "{}", none.stderr);
    let drive = env.drive("drive", "", &[]);
    assert_eq!(drive.code, 2);

    let first = env.start(&[]);
    assert!(env.ok(&["run", "status"]).starts_with(&format!(
        "run {first}: created, no driver is running: go on with `factory run drive {first}`\n"
    )));
    let second = env.start(&[]);
    for args in [&["run", "status"][..], &["run", "questions", "--json"][..]] {
        let several = env.run(args);
        assert_eq!(several.code, 2);
        assert!(
            several.stderr.contains(&format!(
                "several unfinished runs, name one: {first}, {second}"
            )),
            "{}",
            several.stderr
        );
    }
    assert!(env.ok(&["run", "status", &second]).starts_with(&format!(
        "run {second}: created, no driver is running: go on with `factory run drive {second}`\n"
    )));
    let missing = env.run(&["run", "status", "20990101-000000"]);
    assert_eq!(missing.code, 2);

    let without = env.run(&["run", "drive", &first]);
    assert_eq!(without.code, 2);
    assert!(
        without
            .stderr
            .contains("run `factory sync <factory>` first"),
        "{}",
        without.stderr
    );
}

// ---- M4: the quiet point, the review, who answers, stopping, publishing

/// A deliver run through the merge gate, answered `merge`.
fn deliver_to_the_end(env: &Env, run: &str) -> Output {
    let driver = env.spawn("drive", run, &[]);
    let gate = env.wait_item(run, "gate", "merge");
    env.answer(gate["id"].as_str().unwrap(), "merge", None);
    driver.wait()
}

fn deliver_plays() -> Value {
    json!({
        "choice:start": choice("prepare"),
        "build": [{ "write": { "src/Price.kt": "fun price() = 1\n", "status.txt": "ok\n" } }],
        "risk": risk(0.8),
    })
}

#[test]
fn a_worker_that_commits_fails_its_stage_and_the_branch_goes_back() {
    let env = Env::new("worker-commits");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [
            { "write": { "notes.md": "mine\n" }, "shell": "git add -A && git commit -qm 'my own commit'" },
            done("tickets written")
        ],
    }));
    let run = env.start(&[]);
    let base = env.git(&["rev-parse", "HEAD"]).trim().to_string();
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");

    let committed = &env.calls("shell:ticket")[0];
    assert_eq!(committed["code"], 0, "{committed}");
    let rejected = env.of(&run, "work-rejected");
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0]["stages"], json!(["ticket"]));
    assert_ne!(rejected[0]["moved"], Value::Null);
    let branch = format!("factory/{run}");
    assert_eq!(env.git(&["rev-parse", &branch]).trim(), base);
    let worktree = env.run_dir(&run).join("worktree");
    assert!(!worktree.join("notes.md").exists());
    assert_eq!(env.git_in(&worktree, &["status", "--porcelain"]), "");
    let ticket = env.calls("ticket");
    assert_eq!(ticket[1]["round"], 2);
    assert!(
        ticket[1]["input"]
            .as_str()
            .unwrap()
            .contains("Workers never commit"),
        "{}",
        ticket[1]["input"]
    );

    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    let drove = driver.wait();
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    assert!(
        drove
            .stdout
            .contains("work-rejected ticket: the head moved"),
        "{}",
        drove.stdout
    );
}

#[test]
fn review_append_writes_as_the_worker_in_every_form() {
    let env = Env::new("review-as-worker");
    let forged = |n: u32| {
        json!({ "type": "comment", "at": "2000-01-01T00:00:00Z",
                "actor": { "name": "sjors", "type": "human" },
                "comment": { "id": format!("c-{n}"), "kind": "note", "body": format!("Note {n}."),
                             "tags": [{ "id": "noise", "by": "sjors", "value": 0.1 }] } })
    };
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "orf": [
            forged(1),
            forged(2),
            forged(3),
            { "eid": "my-own-eid", "type": "tag", "target": "diff", "actor": { "name": "x", "type": "agent" },
              "tag": { "id": "risk", "by": "someone@9.9.9", "value": 0.4 } },
        ] }],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    // Read while the run waits: a run that commits nothing loses its review at its end.
    let gate = env.wait_item(&run, "gate", "ticket");

    let appended = env.calls("orf:ticket");
    let forms: Vec<&str> = appended
        .iter()
        .map(|a| a["form"].as_str().unwrap())
        .collect();
    assert_eq!(forms, ["file", "stdin", "inline", "file"]);
    for result in &appended {
        assert_eq!(result["code"], 0, "{result}");
    }
    let log = env.review(&run);
    let written: Vec<&Value> = log.iter().filter(|e| e["type"] != "diff").collect();
    assert_eq!(written.len(), 4);
    for event in &written {
        assert_eq!(
            event["actor"],
            json!({ "name": "ticket-writer", "type": "agent", "version": "1.0.0" })
        );
        assert_ne!(event["at"], "2000-01-01T00:00:00Z");
    }
    assert_eq!(
        written[0]["comment"]["tags"][0]["by"],
        "ticket-writer@1.0.0"
    );
    assert_eq!(written[3]["tag"]["by"], "ticket-writer@1.0.0");
    assert_eq!(
        written[3]["eid"], "my-own-eid",
        "an eid the worker chose stays"
    );
    assert!(
        written[0]["eid"]
            .as_str()
            .unwrap()
            .starts_with("ticket-writer:ticket-1:")
    );
    assert_eq!(
        appended[0]["stdout"].as_str().unwrap().trim(),
        written[0]["eid"].as_str().unwrap()
    );
    let view: Value =
        serde_json::from_str(&env.ok(&["orf", "view", "--ref", &format!("refs/orf/{run}")]))
            .unwrap();
    assert_eq!(view["comments"][0]["author"]["name"], "ticket-writer");
    assert_eq!(view["comments"][0]["author"]["version"], "1.0.0");
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    assert_eq!(driver.wait().code, 0);
}

#[test]
fn review_append_gives_a_review_the_diffs_head_and_status_shows_tags() {
    let env = Env::new("review-head");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "orf": [
            { "type": "review", "review": { "id": "r-1", "verdict": "COMMENT",
                                            "author": { "name": "someone else" } } },
            { "type": "comment", "comment": { "id": "c-tags", "body": "",
              "tags": [{ "id": "attention", "value": 0.9, "reason": "Currency assumed." }] } },
        ] }],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");

    let appended = env.calls("orf:ticket");
    for result in &appended {
        assert_eq!(result["code"], 0, "{result}");
    }
    let log = env.review(&run);
    let head = log.iter().rfind(|e| e["type"] == "diff").unwrap()["diff"]["head"].clone();
    let review = log.iter().find(|e| e["type"] == "review").unwrap();
    assert_eq!(review["review"]["head"], head);
    assert_eq!(review["actor"]["name"], "ticket-writer");
    assert!(review["review"].get("author").is_none());

    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.contains(
            "other annotations:\n  c-tags\n    tag `attention` 0.9 by ticket-writer@1.0.0: Currency assumed.\n"
        ),
        "{status}"
    );
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    assert_eq!(driver.wait().code, 0);
}

#[test]
fn a_worker_closes_only_its_own_blocking_threads_and_parallel_workers_are_themselves() {
    let env = Env::new("review-close");
    let blocking = json!({ "type": "comment", "comment": { "id": "c-qa", "kind": "issue", "blocking": true, "body": "No test for a negative price." } });
    let resolve = json!({ "type": "status", "comment": "c-qa", "status": "resolved" });
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [
            { "write": { "status.txt": "fail\n" },
              "orf": [{ "type": "comment", "comment": { "id": "c-build", "kind": "note", "body": "Built." } }],
              "sleep_ms": 300 },
            { "write": { "status.txt": "ok\n" }, "orf": [resolve.clone()] }
        ],
        "acceptance-tests": [{ "orf": [
            { "type": "comment", "comment": { "id": "c-tests", "kind": "note", "body": "Tests." } },
            blocking
        ], "sleep_ms": 300 }],
        "risk": risk(0.8),
        "qa-run": [{ "orf": [resolve] }],
    }));
    let run = env.start(&[]);
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    // Two workers ran at once, each as itself.
    let log = env.review(&run);
    let by = |id: &str| {
        log.iter()
            .find(|e| e["comment"]["id"] == id)
            .map(|e| e["actor"]["name"].as_str().unwrap().to_string())
            .unwrap()
    };
    assert_eq!(by("c-build"), "builder");
    assert_eq!(by("c-tests"), "qa");

    // The builder may not close the qa worker's blocking thread; qa may.
    let build = env.calls("orf:build");
    assert_eq!(build[1]["code"], 1, "{}", build[1]);
    assert!(
        build[1]["stderr"]
            .as_str()
            .unwrap()
            .contains("may not set resolved on blocking thread c-qa"),
        "{}",
        build[1]
    );
    let qa = env.calls("orf:qa-run");
    assert_eq!(qa[0]["code"], 0, "{}", qa[0]);
    let closed: Vec<&Value> = log.iter().filter(|e| e["type"] == "status").collect();
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0]["actor"]["name"], "qa");
}

#[test]
fn review_append_refuses_outside_a_worker() {
    let env = Env::new("review-outside");
    let run = env.start(&[]);
    let _ = run;
    for dir in [env.repo.clone(), env.root.clone()] {
        let refused = env.run_in(
            &dir,
            &[
                "review",
                "append",
                r#"{"type":"comment","comment":{"id":"c","body":"x"}}"#,
            ],
        );
        assert_eq!(refused.code, 2, "{}", refused.stderr);
        assert!(
            refused.stderr.contains("for workers") && refused.stderr.contains("orf append --ref"),
            "{}",
            refused.stderr
        );
        assert_eq!(refused.stderr.lines().count(), 1);
    }
}

#[test]
fn answer_drive_and_resume_refuse_a_claude_code_tool_call_and_a_worker() {
    let env = Env::new("who-answers");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "factory": [
            ["run", "answer", "x.1", "approved"],
            ["run", "answer", "--suggested"],
            ["run", "drive"],
            ["run", "again", "x", "build"],
            ["run", "resume"],
            ["run", "close", "c-1", "wontfix", "Not mine to close."],
            ["watch", "--until-waiting"],
            ["run", "status"]
        ] }],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    let id = gate["id"].as_str().unwrap();

    let inside = env.calls("factory:ticket");
    for result in &inside[..7] {
        assert_eq!(result["code"], 2, "{result}");
        assert!(
            result["stderr"]
                .as_str()
                .unwrap()
                .contains("inside a worker"),
            "{result}"
        );
    }
    assert_eq!(inside[7]["code"], 0, "status stays allowed: {}", inside[7]);

    let args = Env::launcher_args("drive", &run, &[]);
    let drive: Vec<&str> = args.iter().map(String::as_str).collect();
    for args in [
        &["run", "answer", id, "approved"][..],
        &["run", "answer", "--suggested"][..],
        &drive[..],
        &["run", "resume", &run][..],
        &["run", "close", "c-1", "wontfix", "Not a bug."][..],
    ] {
        let refused = env
            .factory_command(&env.repo, args)
            .env("CLAUDECODE", "1")
            .output()
            .unwrap();
        assert_eq!(refused.status.code(), Some(2), "{args:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains("CLAUDECODE is set"), "{stderr}");
    }
    let status = env
        .factory_command(&env.repo, &["run", "status", &run])
        .env("CLAUDECODE", "1")
        .output()
        .unwrap();
    assert_eq!(status.status.code(), Some(0));
    assert_eq!(env.questions(&run).len(), 1, "nothing was answered");

    env.answer(id, "approved", None);
    assert_eq!(driver.wait().code, 0);
}

#[test]
fn ctrl_c_ends_the_workers_and_resume_finishes_the_run() {
    let env = Env::new("ctrl-c");
    let grandchild = env.root.join("grandchild.pid");
    let session_child = env.root.join("session-child.pid");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [
            { "write": { "half.txt": "half\n" }, "child": grandchild,
              "session_child": session_child, "sleep_ms": 60000 },
            done("tickets written")
        ],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let pid_file = env.run_dir(&run).join("workers/ticket-1/pid");
    // The record with the start time: a worker is only ended on that one's word.
    let worker = wait_for("the worker's pid file", || {
        let held: Value = serde_json::from_str(&fs::read_to_string(&pid_file).ok()?).ok()?;
        held["started"].as_str()?;
        held["pid"].as_u64()
    }) as u32;
    let child = wait_for("the worker's own child", || read_pid(&grandchild));
    let own = wait_for("the worker's child in a session of its own", || {
        read_pid(&session_child)
    });
    let signalled = Command::new("kill")
        .args(["-s", "INT", &driver.child.id().to_string()])
        .status()
        .unwrap();
    assert!(signalled.success());
    let started = Instant::now();
    let drove = driver.wait();
    assert_eq!(drove.code, 3, "{}\n{}", drove.stdout, drove.stderr);
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(
        drove.stderr.contains(&format!("factory run resume {run}")),
        "{}",
        drove.stderr
    );
    assert!(
        !alive(worker) && !alive(child) && !alive(own),
        "the worker's tree was ended"
    );
    assert!(!env.run_dir(&run).join("lock").exists());
    let interrupted = env.of(&run, "interrupted");
    assert_eq!(interrupted[0]["requested"], true);
    assert_eq!(interrupted[0]["stages"], json!(["ticket"]));

    let resumed = env.spawn("resume", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    assert!(!env.run_dir(&run).join("worktree/half.txt").exists());
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    let resumed = resumed.wait();
    assert_eq!(resumed.code, 0, "{}\n{}", resumed.stdout, resumed.stderr);
    let modes: Vec<(u64, String)> = env
        .of(&run, "stage-started")
        .iter()
        .map(|s| {
            (
                s["round"].as_u64().unwrap(),
                s["mode"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        modes,
        [(1, "start".to_string()), (1, "restart".to_string())]
    );
}

/// The `gh api` calls so far, each as its arguments.
fn gh_args(env: &Env) -> Vec<Vec<String>> {
    env.gh_calls()
        .iter()
        .map(|call| {
            call["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap().to_string())
                .collect()
        })
        .collect()
}

/// What the `published` events say is missing, as `what`s.
fn missing(published: &Value) -> Vec<&str> {
    published["missing"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| m["what"].as_str().unwrap())
        .collect()
}

/// The pull request's text has what `result` has, the answers on top and the rest folded away.
fn assert_same_record(body: &str, result: &str) {
    let (top, record) = body
        .split_once("<details>\n<summary>Everything the run did</summary>\n\n")
        .unwrap();
    let answers = &top[top.find("## Answers\n").unwrap()..];
    let result = result.replace(answers, "");
    assert_eq!(
        record.strip_suffix("\n\n</details>\n").unwrap(),
        result[result.find("## Run\n").unwrap()..].trim_end()
    );
}

#[test]
fn the_end_of_a_run_pushes_the_branch_and_the_review_and_opens_a_pull_request() {
    let env = Env::new("publish");
    let origin = env.origin();
    env.plays(deliver_plays());
    let run = env.start(&["--ticket", "PRICE-7"]);
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let branch = format!("factory/{run}");
    let head = env.git(&["rev-parse", &branch]).trim().to_string();
    assert_eq!(env.git_in(&origin, &["rev-parse", &branch]).trim(), head);
    let review = format!("refs/orf/{run}");
    assert_eq!(
        env.git_in(&origin, &["rev-parse", &review]).trim(),
        env.git(&["rev-parse", &review]).trim()
    );
    let refs = env.git_in(&origin, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(refs.lines().count(), 2, "nothing else is pushed: {refs}");

    // Through `gh api` only: the repository, the branch's pull requests, the new one.
    let listed = format!("repos/{{owner}}/{{repo}}/pulls?head=flock:{branch}&state=all&per_page=1");
    assert_eq!(
        gh_args(&env),
        [
            vec!["api", "repos/{owner}/{repo}"],
            vec!["api", listed.as_str()],
            vec![
                "api",
                "--method",
                "POST",
                "--input",
                "-",
                "repos/{owner}/{repo}/pulls"
            ],
        ]
    );
    let gh = env.gh_calls();
    for call in &gh {
        assert_eq!(
            fs::canonicalize(call["cwd"].as_str().unwrap()).unwrap(),
            fs::canonicalize(&env.repo).unwrap(),
            "`{{owner}}/{{repo}}` is the product repository's"
        );
    }
    let asked: Value = serde_json::from_str(gh[2]["stdin"].as_str().unwrap()).unwrap();
    assert_eq!(asked["title"], "PRICE-7: Add a price endpoint.");
    assert_eq!(asked["head"], json!(branch));
    assert_eq!(asked["base"], "main");
    let body_file = env.run_dir(&run).join("result.md");
    let body = asked["body"].as_str().unwrap();
    assert!(
        body.starts_with("## Summary\n\nmerge done\n\n## Answers\n\n- `"),
        "{body}"
    );
    for part in [
        "Ticket: PRICE-7\n",
        &format!("Run: {run}\n"),
        "### `build`, round 1\n\nbuild done\n",
        "- `verify-build`, round 1: `run: grep -qx ok status.txt",
        "` passed in ",
        "- `verify-findings`, round 1: `orf: no-open-blocking` passed in ",
        "- Verdicts: none\n- Open threads: 1, blocking: 0\n",
    ] {
        assert!(body.contains(part), "{part}\n---\n{body}");
    }
    let published = &env.of(&run, "published")[0];
    assert_eq!(published["pushed"], true);
    assert_eq!(
        published["pull_request"],
        "https://github.example/flock/price-service/pull/7"
    );
    assert!(missing(published).is_empty(), "{published}");
    assert!(
        drove.stdout.contains("published: pushed"),
        "{}",
        drove.stdout
    );
    assert!(
        drove
            .stdout
            .contains(&format!("; result: {}", body_file.display())),
        "{}",
        drove.stdout
    );
    assert!(!drove.stderr.contains("not published"), "{}", drove.stderr);
    // `result.md` is the body and, once it is known, what was published.
    let published = format!(
        "Published: branch {branch}, pull request #7 (https://github.example/flock/price-service/pull/7), review ref {review}.\n"
    );
    let result = fs::read_to_string(&body_file).unwrap();
    assert!(
        result.contains(&format!(" turns\nIsolation: none\n{published}\n## Stages")),
        "{result}"
    );
    assert_same_record(body, &result.replace(&published, ""));
    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.starts_with(&format!("run {run}: done\n")),
        "{status}"
    );
}

#[test]
fn the_result_and_the_status_say_what_the_run_cost() {
    let env = Env::new("publish-cost");
    env.plays(deliver_plays());
    let run = env.start(&["--ticket", "PRICE-7"]);
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "merge");
    // The foreman's start named no cost, so the sum is a lower bound.
    let waiting = env.ok(&["run", "status", &run]);
    let so_far = waiting
        .lines()
        .find(|line| line.starts_with("  cost so far: "))
        .unwrap_or_else(|| panic!("{waiting}"));
    assert!(
        so_far.starts_with("  cost so far: at least 0.0") && so_far.contains(" USD, at least "),
        "{so_far}"
    );
    env.answer(gate["id"].as_str().unwrap(), "merge", None);
    let drove = driver.wait();
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let exits = env.of(&run, "worker-exited");
    let known = exits.len();
    assert!(known > 3, "{known}");
    let body = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    let total = format!("Run: {run}\nCost: at least 0.{known:02} USD, at least {known} turns\n");
    assert!(body.contains(&total), "{total}\n---\n{body}");
    let table = "\n## Stages\n\n| Start | Cost (USD) | Turns | Minutes |\n|---|---|---|---|\n\
                 | the foreman at the start | unknown | unknown | ";
    assert!(body.contains(table), "{body}");
    // Every start has its row, the one whose summary is on top too; its minutes are the
    // clock's.
    let row_of = |stage: &str, round: &Value| {
        let start = format!("| `{stage}`, round {round} | 0.01 | 1 | ");
        let at = body
            .find(&start)
            .unwrap_or_else(|| panic!("{start}\n---\n{body}"));
        let line = body[at..].lines().next().unwrap().to_string();
        let minutes = line[start.len()..].trim_end_matches(" |");
        assert!(minutes.parse::<f64>().is_ok(), "{line}");
        at + line.len()
    };
    for exit in &exits {
        row_of(exit["stage"].as_str().unwrap(), &exit["round"]);
    }
    let after_merge = row_of("merge", &json!(1));
    assert!(body[after_merge..].starts_with("\n\n### `"), "{body}");
    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.contains(&format!(
            "  cost: at least 0.{known:02} USD, at least {known} turns\n"
        )),
        "{status}"
    );
}

#[test]
fn status_lists_grades_apart_from_open_threads() {
    let env = Env::new("status-grades");
    let mut plays = deliver_plays();
    plays["risk"] = json!([{ "orf": [
        { "type": "tag", "target": "diff", "tag": { "id": "risk", "by": "risk@1.0.0", "value": 0.8 } },
        { "type": "comment", "comment": { "id": "g-price", "body": "", "path": "src/Price.kt",
            "side": "RIGHT", "line": 1,
            "tags": [{ "id": "risk", "by": "risk@1.0.0", "value": 0.8, "reason": "New endpoint." }] } },
        { "type": "comment", "comment": { "id": "c-cache", "kind": "note", "body": "Consider a cache." } }
    ] }]);
    env.plays(plays);
    let run = env.start(&[]);
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let status = env.ok(&["run", "status", &run]);
    let grades = status
        .find("\ngrades:\n")
        .unwrap_or_else(|| panic!("{status}"));
    let threads = status.find("\nopen review threads:\n").unwrap();
    let waiting = status.find("\nwaiting for you:\n").unwrap();
    assert!(grades < threads && threads < waiting, "{status}");
    let (graded, open) = (&status[grades..threads], &status[threads..waiting]);
    assert!(
        graded.contains(
            "  g-price at src/Price.kt:1\n    tag `risk` 0.8 by risk@1.0.0: New endpoint."
        ),
        "{graded}"
    );
    assert!(!graded.contains("c-cache"), "{graded}");
    assert!(
        open.contains("  c-cache (note): Consider a cache."),
        "{open}"
    );
    assert!(!open.contains("g-price"), "{open}");
}

/// The `base` of the pull request the fake `gh` was asked to open.
fn asked_base(env: &Env) -> Value {
    let gh = env.gh_calls();
    let open = gh
        .iter()
        .find(|call| call["args"].as_array().unwrap().iter().any(|a| a == "POST"))
        .expect("a pull request was opened");
    serde_json::from_str::<Value>(open["stdin"].as_str().unwrap()).unwrap()["base"].clone()
}

#[test]
fn the_pull_request_goes_to_the_branch_the_run_started_from_when_the_remote_has_it() {
    let env = Env::new("publish-base-start");
    let origin = env.origin();
    env.git(&["push", "-q", "origin", "main"]);
    fs::write(env.root.join("gh.jsonl.default-branch"), "other\n").unwrap();
    env.without_gh.set(true);
    env.plays(deliver_plays());
    let run = env.start(&[]);
    assert_eq!(env.of(&run, "run-created")[0]["started_from"], "main");
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    assert!(env.git_in(&origin, &["rev-parse", "main"]).len() > 1);
    // `run publish` opens it later, by the same rule.
    env.without_gh.set(false);
    let later = env.run(&["run", "publish", &run]);
    assert_eq!(later.code, 0, "{}\n{}", later.stdout, later.stderr);
    assert_eq!(asked_base(&env), "main");
}

#[test]
fn the_pull_request_goes_to_the_default_branch_when_the_remote_lacks_the_starting_one() {
    let env = Env::new("publish-base-default");
    env.origin();
    env.git(&["switch", "-q", "-c", "feature"]);
    fs::write(env.root.join("gh.jsonl.default-branch"), "other\n").unwrap();
    env.plays(deliver_plays());
    let run = env.start(&[]);
    assert_eq!(env.of(&run, "run-created")[0]["started_from"], "feature");
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    assert_eq!(asked_base(&env), "other");
}

#[test]
fn a_run_started_on_a_detached_head_records_no_branch_and_goes_to_the_default() {
    let env = Env::new("publish-base-detached");
    env.origin();
    env.git(&["push", "-q", "origin", "main"]);
    env.git(&["switch", "-q", "--detach", "main"]);
    fs::write(env.root.join("gh.jsonl.default-branch"), "other\n").unwrap();
    env.plays(deliver_plays());
    let run = env.start(&[]);
    assert!(env.of(&run, "run-created")[0].get("started_from").is_none());
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    assert_eq!(asked_base(&env), "other");
}

#[test]
fn without_gh_the_branch_is_pushed_and_run_publish_opens_the_pull_request_later() {
    let env = Env::new("publish-no-gh");
    let origin = env.origin();
    env.without_gh.set(true);
    env.plays(deliver_plays());
    let run = env.start(&[]);
    let drove = deliver_to_the_end(&env, &run);
    // Publishing is not part of the run's outcome.
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    assert_eq!(env.state(&run)["status"], "done");

    let branch = format!("factory/{run}");
    assert_eq!(
        env.git_in(&origin, &["rev-parse", &branch]),
        env.git(&["rev-parse", &branch])
    );
    let published = &env.of(&run, "published")[0];
    assert_eq!(published["pushed"], true);
    assert_eq!(published["pull_request"], Value::Null);
    assert_eq!(missing(published), ["pull request"]);
    assert!(
        published["missing"][0]["why"]
            .as_str()
            .unwrap()
            .contains("`gh` is not on the PATH"),
        "{published}"
    );
    let said = format!(
        "factory run: not published: pull request (`gh` is not on the PATH); go on with `factory run publish {run}`"
    );
    assert!(drove.stderr.contains(&said), "{}", drove.stderr);
    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.starts_with(&format!(
            "run {run}: done, but not published (pull request): go on with `factory run publish {run}`\n  not published: pull request: `gh` is not on the PATH\n"
        )),
        "{status}"
    );
    // A done run is not driven again; what is left is said.
    let again = env.drive("drive", &run, &[]);
    assert_eq!(again.code, 0);
    assert!(again.stderr.contains(&said), "{}", again.stderr);

    env.without_gh.set(false);
    let later = env.run(&["run", "publish", &run]);
    assert_eq!(later.code, 0, "{}\n{}", later.stdout, later.stderr);
    let url = "https://github.example/flock/price-service/pull/7";
    assert!(
        later.stdout.contains(&format!(
            "published: {branch} and its review were on origin already; pull request {url}"
        )),
        "{}",
        later.stdout
    );
    let published = env.of(&run, "published");
    assert_eq!(published.len(), 2);
    assert_eq!(published[1]["pull_request"], url);
    assert!(missing(&published[1]).is_empty(), "{}", published[1]);
    assert_eq!(env.state(&run).get("unpublished"), None);
    let posts = |env: &Env| {
        gh_args(env)
            .iter()
            .filter(|args| args.contains(&"POST".to_string()))
            .count()
    };
    assert_eq!(posts(&env), 1);
    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.starts_with(&format!("run {run}: done\n")),
        "{status}"
    );

    // All is there: nothing changes, and no second pull request for the branch.
    let third = env.run(&["run", "publish"]);
    assert_eq!(third.code, 0, "{}\n{}", third.stdout, third.stderr);
    assert!(
        third.stdout.contains(&format!(
            "nothing to do: {branch} and its review were on origin already; pull request {url} was there already"
        )),
        "{}",
        third.stdout
    );
    assert_eq!(env.of(&run, "published").len(), 2);
    assert_eq!(posts(&env), 1);
}

#[test]
fn a_refused_push_leaves_the_run_done_and_run_publish_does_it_again() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new("publish-refused");
    let origin = env.origin();
    let hook = origin.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\necho 'no pushes today' >&2\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    env.plays(deliver_plays());
    let run = env.start(&["--ticket", "PRICE-7"]);
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    assert_eq!(env.state(&run)["status"], "done");

    let published = env.of(&run, "published");
    assert_eq!(published.len(), 1);
    assert_eq!(published[0]["pushed"], false);
    assert_eq!(missing(&published[0]), ["branch", "review", "pull request"]);
    let why = published[0]["missing"][0]["why"].as_str().unwrap();
    assert!(
        why.starts_with("git push to origin failed: ") && why.contains("pre-receive hook declined"),
        "{why}"
    );
    assert_eq!(
        published[0]["missing"][2]["why"],
        "its branch is not on origin"
    );
    assert_eq!(env.git_in(&origin, &["for-each-ref"]), "");
    assert!(env.gh_calls().is_empty(), "no branch, so no pull request");
    let go_on = format!("go on with `factory run publish {run}`");
    assert!(
        drove
            .stderr
            .contains("factory run: not published: branch (git push to origin failed: ")
            && drove.stderr.contains(&go_on),
        "{}",
        drove.stderr
    );
    // The worktree went as for every done run: the branch holds the work.
    assert!(!env.run_dir(&run).join("worktree").exists());
    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.starts_with(&format!(
            "run {run}: done, but not published (branch, review, pull request): {go_on}\n"
        )),
        "{status}"
    );

    // Still refused: said again, and nothing new to record.
    let refused = env.run(&["run", "publish", &run]);
    assert_eq!(refused.code, 1, "{}\n{}", refused.stdout, refused.stderr);
    assert!(refused.stderr.contains(&go_on), "{}", refused.stderr);
    assert_eq!(env.of(&run, "published").len(), 1);

    fs::remove_file(&hook).unwrap();
    let later = env.run(&["run", "publish", &run]);
    assert_eq!(later.code, 0, "{}\n{}", later.stdout, later.stderr);
    let branch = format!("factory/{run}");
    assert_eq!(
        env.git_in(&origin, &["rev-parse", &branch]),
        env.git(&["rev-parse", &branch])
    );
    let review = format!("refs/orf/{run}");
    assert_eq!(
        env.git_in(&origin, &["rev-parse", &review]),
        env.git(&["rev-parse", &review])
    );
    let published = env.of(&run, "published");
    assert_eq!(published.len(), 2);
    assert_eq!(published[1]["pushed"], true);
    assert_eq!(
        published[1]["pull_request"],
        "https://github.example/flock/price-service/pull/7"
    );
    assert!(missing(&published[1]).is_empty());
    let asked: Value = serde_json::from_str(env.gh_calls()[2]["stdin"].as_str().unwrap()).unwrap();
    assert_eq!(asked["title"], "PRICE-7: Add a price endpoint.");
    // The body has the result's parts, without what the publications recorded.
    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    let published = format!(
        "Published: branch {branch}, pull request #7 (https://github.example/flock/price-service/pull/7), review ref {review}.\n"
    );
    assert!(result.contains(&published), "{result}");
    assert_same_record(
        asked["body"].as_str().unwrap(),
        &result.replace(&published, ""),
    );
}

#[test]
fn a_remote_that_takes_only_branches_still_gets_the_branch_and_the_pull_request() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new("publish-branches-only");
    let origin = env.origin();
    // As a git proxy that refuses every ref that is not a branch.
    let hook = origin.join("hooks/pre-receive");
    fs::write(
        &hook,
        "#!/bin/sh\nwhile read old new name; do\n  case \"$name\" in refs/heads/*) ;; *) echo \"only branches\" >&2; exit 1;; esac\ndone\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    env.plays(deliver_plays());
    let run = env.start(&["--ticket", "PRICE-7"]);
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let branch = format!("factory/{run}");
    assert_eq!(
        env.git_in(&origin, &["rev-parse", &branch]),
        env.git(&["rev-parse", &branch])
    );
    let published = &env.of(&run, "published")[0];
    let url = "https://github.example/flock/price-service/pull/7";
    assert_eq!(published["pull_request"], url);
    assert_eq!(published["pushed"], false);
    assert_eq!(missing(published), ["review"]);
    // The reason is git's last meaningful line, not all it said.
    let why = published["missing"][0]["why"].as_str().unwrap();
    assert!(
        why.starts_with("git push to origin failed: ")
            && why.ends_with("(pre-receive hook declined)"),
        "{why}"
    );
    assert!(!why.contains(" / "), "{why}");
    // Branch, pull request, review: in that order, each on its own.
    assert_eq!(
        published["note"],
        format!(
            "pushed {branch}; its review is not on origin; pull request {url}; the worktree was removed"
        )
    );
    let status = env.ok(&["run", "status", &run]);
    assert!(
        status.starts_with(&format!(
            "run {run}: done, but not published (review): go on with `factory run publish {run}`\n  not published: review: {why}\n"
        )),
        "{status}"
    );
    assert_eq!(
        status.matches("pre-receive hook declined").count(),
        1,
        "{status}"
    );
    // `result.md` says what was published; the pull request's body was written before.
    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    assert!(
        result.contains(&format!(
            "\nPublished: branch {branch}, pull request #7 ({url}).\nNot published: the review ref refs/orf/{run}: {why}.\n"
        )),
        "{result}"
    );
    let asked: Value = serde_json::from_str(env.gh_calls()[2]["stdin"].as_str().unwrap()).unwrap();
    assert!(!asked["body"].as_str().unwrap().contains("Published:"));

    fs::remove_file(&hook).unwrap();
    let later = env.run(&["run", "publish", &run]);
    assert_eq!(later.code, 0, "{}\n{}", later.stdout, later.stderr);
    let review = format!("refs/orf/{run}");
    assert_eq!(
        env.git_in(&origin, &["rev-parse", &review]),
        env.git(&["rev-parse", &review])
    );
    let published = env.of(&run, "published");
    assert_eq!(published.len(), 2);
    assert_eq!(published[1]["pushed"], true);
    assert!(missing(&published[1]).is_empty());
    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    assert!(
        result.contains(&format!(
            "\nPublished: branch {branch}, pull request #7 ({url}), review ref refs/orf/{run}.\n"
        )),
        "{result}"
    );
    assert!(!result.contains("Not published"), "{result}");
}

#[test]
fn run_publish_is_for_a_done_run_only() {
    let env = Env::new("publish-not-done");
    env.origin();
    env.plays(json!({ "choice:start": choice("ticket") }));
    let run = env.start(&[]);
    let created = env.run(&["run", "publish", &run]);
    assert_eq!(created.code, 1, "{}", created.stderr);
    assert!(
        created.stderr.contains(&format!(
            "factory run publish: run {run} is not done; only a done run is published"
        )),
        "{}",
        created.stderr
    );
    let driver = env.spawn("drive", &run, &[]);
    env.wait_item(&run, "gate", "ticket");
    let waiting = env.run(&["run", "publish"]);
    assert_eq!(waiting.code, 1, "{}", waiting.stderr);
    assert!(env.gh_calls().is_empty());
    assert!(env.of(&run, "published").is_empty());
    drop(driver);
}

#[test]
fn a_run_that_only_wrote_tickets_pushes_nothing() {
    let env = Env::new("publish-tickets");
    let origin = env.origin();
    env.plays(json!({ "choice:start": choice("ticket") }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    assert_eq!(driver.wait().code, 0);

    let published = &env.of(&run, "published")[0];
    assert_eq!(published["pushed"], false);
    assert!(
        published["note"]
            .as_str()
            .unwrap()
            .contains("no commit beyond the run's base"),
        "{published}"
    );
    assert_eq!(env.git_in(&origin, &["for-each-ref"]), "");
    assert!(env.gh_calls().is_empty());
    // Nothing to keep: the worktree and the empty branch are gone, the result stays.
    assert!(!env.run_dir(&run).join("worktree").exists());
    assert_eq!(
        env.git(&["branch", "--list", &format!("factory/{run}")]),
        ""
    );
    let result = env.run_dir(&run).join("result.md");
    assert_eq!(published["result"], json!(result));
    let text = fs::read_to_string(&result).unwrap();
    assert!(
        text.starts_with(&format!(
            "## Summary\n\nticket done\n\n## Run\n\nRun: {run}\n"
        )),
        "the tickets are in the result, first: {text}"
    );
    // The review of a run that pushed nothing goes with its branch.
    assert_eq!(
        env.git(&["for-each-ref", "--format=%(refname)", "refs/orf/"]),
        ""
    );
    // With no unfinished run, status shows the last one, without its worktree.
    let status = env.ok(&["run", "status"]);
    assert!(
        status.starts_with(&format!("run {run}: done\n")),
        "{status}"
    );
    // Nothing was missing, so there is nothing to publish again.
    let again = env.run(&["run", "publish", &run]);
    assert_eq!(again.code, 0, "{}", again.stderr);
    assert!(
        again
            .stdout
            .contains(&format!("nothing to do: run {run} changed nothing")),
        "{}",
        again.stdout
    );
    assert!(env.gh_calls().is_empty());
    assert_eq!(env.of(&run, "published").len(), 1);
}

#[test]
fn work_rm_with_a_program_launcher_may_delete_anything_in_the_worktree() {
    let env = Env::new("work-rm");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "factory": [["work", "rm", "README.md"]] }],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    let removed = &env.calls("factory:ticket")[0];
    assert_eq!(removed["code"], 0, "{removed}");
    assert_eq!(removed["stdout"], "removed README.md\n");
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    let drove = driver.wait();
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    let branch = format!("factory/{run}");
    let commit = env.git(&["show", "--name-status", "--format=%s", &branch]);
    assert!(commit.contains("D\tREADME.md"), "{commit}");
    assert!(env.repo.join("README.md").exists());
}

#[test]
fn a_person_closes_a_thread_and_a_waiting_run_keeps_waiting() {
    let env = Env::new("close");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "orf": [
            { "type": "comment", "comment": { "id": "c-1", "kind": "issue", "blocking": true, "body": "Prices may not be zero." } }
        ] }],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");

    let refused = env.run(&["run", "close", "c-9", "resolved", "Gone."]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    assert!(
        refused
            .stderr
            .starts_with("factory run close: ORF refused it:\n"),
        "{}",
        refused.stderr
    );
    let refused = env.run(&["run", "close", "c-1", "closed", "Gone."]);
    assert_eq!(refused.code, 2, "{}", refused.stderr);

    let reason = "Not a bug: a price of zero is a free sample.";
    let closed = env.run(&["run", "close", "c-1", "wontfix", reason]);
    assert_eq!(closed.code, 0, "{}", closed.stderr);
    assert_eq!(closed.stdout, "c-1: wontfix\n");
    let status = env
        .review(&run)
        .into_iter()
        .find(|e| e["type"] == "status")
        .unwrap();
    assert_eq!(
        status["actor"],
        json!({ "name": "Product-Owner", "type": "human", "x_display_name": "Product Owner" })
    );
    assert_eq!(status["comment"], "c-1");
    assert_eq!(status["status"], "wontfix");
    assert_eq!(status["status_reason"], reason);

    let event = wait_for("the driver to record the close", || {
        env.of(&run, "thread-closed").pop()
    });
    assert_eq!(event["thread"], "c-1");
    assert_eq!(event["status"], "wontfix");
    assert_eq!(event["reason"], reason);
    assert_eq!(event["source"], json!({ "kind": "terminal" }));
    assert_eq!(env.state(&run)["status"], "waiting");
    assert_eq!(env.questions(&run).len(), 1, "the gate still waits");
    let shown = env.ok(&["run", "status", &run]);
    assert!(
        shown.contains(&format!(
            "thread-closed c-1: wontfix by a person (from a terminal): {reason}"
        )),
        "{shown}"
    );

    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    let drove = driver.wait();
    assert_eq!(drove.code, 0, "{}", drove.stderr);
    assert!(
        drove.stdout.contains("thread-closed c-1: wontfix"),
        "{}",
        drove.stdout
    );
    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    assert!(
        result.contains(&format!(
            "- Thread `c-1` closed as `wontfix` by a person, from a terminal: {reason}"
        )),
        "{result}"
    );
    let over = env.run(&["run", "close", "--run", &run, "c-1", "resolved", "Again."]);
    assert_eq!(over.code, 2, "{}", over.stderr);
    assert!(over.stderr.contains("is over"), "{}", over.stderr);
}

#[test]
fn a_resume_at_a_gate_says_what_it_waits_at() {
    let env = Env::new("resume-at-gate");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [done("tickets written")],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    driver.kill();
    let resumed = env.spawn("resume", &run, &[]);
    wait_for("the resumed event", || {
        (!env.of(&run, "resumed").is_empty()).then_some(())
    });
    let id = gate["id"].as_str().unwrap();
    env.answer(id, "approved", None);
    let resumed = resumed.wait();
    assert_eq!(resumed.code, 0, "{}\n{}", resumed.stdout, resumed.stderr);
    assert!(
        resumed.stdout.contains(&format!(
            " resumed: nothing to start: waiting at {id} (gate approve of ticket)\n"
        )),
        "{}",
        resumed.stdout
    );
}

// ---- the factory's tags

#[test]
fn the_factorys_tags_are_in_the_folded_view_and_a_worker_cannot_redefine_one() {
    let env = Env::new("x-tags");
    let yaml = env.factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    let version = "x-version: \"2.0.0\"\n";
    assert!(text.contains(version));
    let tags = "x-tags:\n  - id: risk\n    description: How carefully to read.\n    bands:\n      - { min: 0.0, max: 0.5, meaning: Skim }\n      - { min: 0.5, max: 1.0, meaning: Read carefully }\n";
    fs::write(&yaml, text.replace(version, &format!("{version}{tags}"))).unwrap();
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "orf": [
            { "type": "define_tag", "tag": { "id": "risk", "description": "Mine." } },
        ] }],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");

    let appended = env.calls("orf:ticket");
    assert_eq!(appended.len(), 1);
    assert_ne!(appended[0]["code"], 0, "{}", appended[0]);
    let view: Value =
        serde_json::from_str(&env.ok(&["orf", "view", "--ref", &format!("refs/orf/{run}")]))
            .unwrap();
    assert_eq!(
        view["definitions"]["tags"],
        json!([{ "id": "risk", "description": "How carefully to read.",
                 "bands": [{ "min": 0, "max": 0.5, "meaning": "Skim" },
                           { "min": 0.5, "max": 1, "meaning": "Read carefully" }],
                 "defined_by": "flock-factory@2.0.0" }])
    );
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    assert_eq!(driver.wait().code, 0);
}

// ---- a run is self-contained; a driver that does not wait

/// Makes `run` look like one created before runs kept their factory: no `kept`, no copy.
fn as_before_copies(env: &Env, run: &str) {
    let dir = env.run_dir(run);
    let strip = |value: &mut Value| {
        if let Some(factory) = value.get_mut("factory").and_then(Value::as_object_mut) {
            assert_eq!(factory.remove("kept"), Some(json!(true)));
        }
    };
    let events: Vec<String> = fs::read_to_string(dir.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| {
            let mut event: Value = serde_json::from_str(line).unwrap();
            strip(&mut event);
            event.to_string()
        })
        .collect();
    fs::write(dir.join("events.jsonl"), events.join("\n") + "\n").unwrap();
    let mut state = env.state(run);
    strip(&mut state);
    fs::write(dir.join("run.json"), state.to_string()).unwrap();
    fs::remove_dir_all(dir.join("factory")).unwrap();
}

#[test]
fn a_run_keeps_its_factory_and_one_from_before_loads_from_the_recorded_path() {
    let env = Env::new("old-run");
    let comment = json!([{ "orf": [
        { "type": "comment", "comment": { "id": "c-1", "kind": "note", "body": "Noted." } }
    ] }]);
    env.plays(json!({ "choice:start": choice("ticket"), "ticket": comment }));
    let kept = env.start(&[]);
    let old = env.start(&[]);
    assert!(env.run_dir(&kept).join("factory/factory.yaml").is_file());
    assert_eq!(env.state(&kept)["factory"]["kept"], true);
    as_before_copies(&env, &old);

    let yaml = env.factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    fs::write(&yaml, text.replacen("\"2.0.0\"", "\"2.0.1\"", 1)).unwrap();
    let worker = env.factory.join("workers/ticket-writer/worker.md");
    let text = fs::read_to_string(&worker).unwrap();
    fs::write(&worker, text.replacen("\"1.0.0\"", "\"1.0.1\"", 1)).unwrap();

    // The old run reads the source as it is now, and refuses another factory version.
    let refused = env.drive("drive", &old, &[]);
    assert_eq!(refused.code, 2, "{}", refused.stderr);
    assert!(
        refused
            .stderr
            .contains("the run was created with flock-factory 2.0.0, not flock-factory 2.0.1"),
        "{}",
        refused.stderr
    );
    // The kept run goes on with what it started with.
    let driver = env.spawn("drive", &kept, &[]);
    let gate = env.wait_item(&kept, "gate", "ticket");
    let author = |run: &str| {
        env.review(run)
            .into_iter()
            .find(|e| e["type"] == "comment")
            .expect("the worker's comment")["actor"]["version"]
            .clone()
    };
    assert_eq!(author(&kept), "1.0.0");
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    assert_eq!(driver.wait().code, 0);

    // With the factory's version as the old run's, its worker is the source's.
    let text = fs::read_to_string(&yaml).unwrap();
    fs::write(&yaml, text.replacen("\"2.0.1\"", "\"2.0.0\"", 1)).unwrap();
    let driver = env.spawn("drive", &old, &[]);
    let gate = env.wait_item(&old, "gate", "ticket");
    assert_eq!(author(&old), "1.0.1");
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    assert_eq!(driver.wait().code, 0);
}

#[test]
fn drive_with_no_wait_exits_4_at_a_gate_and_resume_after_the_answer_goes_on() {
    let env = Env::new("no-wait");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "write": { "docs/tickets.md": "T-1\n" } }],
    }));
    let run = env.start(&[]);
    let drove = env.drive("drive", &run, &["--no-wait"]);
    assert_eq!(drove.code, 4, "{}\n{}", drove.stdout, drove.stderr);
    let open = env.questions(&run);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["kind"], "gate");
    // The events, then what waits, as `run questions` prints it.
    let printed = env.ok(&["run", "questions", &run]);
    assert!(
        drove.stdout.ends_with(&printed) && drove.stdout.len() > printed.len(),
        "{}",
        drove.stdout
    );
    assert_eq!(
        drove.stderr,
        format!(
            "factory run: waiting for an answer; give it with `factory run answer <id> <answer>`, then go on with `factory run resume {run}`\n"
        )
    );
    // Nothing runs and the run is free for the next driver.
    assert!(!env.run_dir(&run).join("lock").exists());
    assert_eq!(env.state(&run)["status"], "waiting");

    // Without an answer it ends again the same way.
    let again = env.drive("resume", &run, &["--no-wait"]);
    assert_eq!(again.code, 4, "{}", again.stderr);
    assert!(again.stdout.ends_with(&printed), "{}", again.stdout);

    env.answer(open[0]["id"].as_str().unwrap(), "approved", None);
    let resumed = env.drive("resume", &run, &["--no-wait"]);
    assert_eq!(resumed.code, 0, "{}\n{}", resumed.stdout, resumed.stderr);
    assert_eq!(env.state(&run)["status"], "done");
    assert_eq!(env.calls("ticket").len(), 1, "the stage did not run again");

    for command in ["drive", "resume"] {
        let help = env.ok(&["run", command, "--help"]);
        assert!(help.contains("--no-wait"), "{help}");
    }
    let help = env.ok(&["run", "drive", "--help"]);
    assert!(
        help.contains("4 with `--no-wait`, the run waits for an answer"),
        "{help}"
    );
}

// ---- product add-ons (profile §9)

const ADDON_LESSON: &str = "factory/stages/build/lesson-01-real-output.md";
const ADDON_GUIDE: &str = "factory/workers/builder/guide-01-small-changes.md";

fn addon(status: &str, extra: &str, text: &str) -> String {
    format!("---\nstatus: {status}\n{extra}---\n{text}\n")
}

impl Env {
    /// The factory copy names the add-on folder `factory`, and the product commits one accepted
    /// lesson, one accepted guide and one proposed lesson in it.
    fn with_addons(name: &str) -> Env {
        let env = Env::new(name);
        let yaml = env.factory.join("factory.yaml");
        let text = fs::read_to_string(&yaml).unwrap();
        let version = "x-version: \"2.0.0\"\n";
        assert!(text.contains(version));
        let named = format!("{version}x-addons: {{ path: factory }}\n");
        fs::write(&yaml, text.replacen(version, &named, 1)).unwrap();
        env.commit_files(&[
            (
                ADDON_LESSON,
                &addon(
                    "accepted",
                    "run: 20261201-090000\n",
                    "Parse what the real tool writes.",
                ),
            ),
            (
                ADDON_GUIDE,
                &addon("accepted", "", "Keep each change small."),
            ),
            (
                "factory/stages/build/lesson-02-not-yet.md",
                &addon("proposed", "run: 20261201-090000\n", "Not accepted yet."),
            ),
        ]);
        env
    }

    fn commit_files(&self, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = self.repo.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "add-ons"]);
    }
}

// ---- the product's documents (profile §15)

#[test]
fn a_run_gives_the_documents_of_the_commit_it_started_from() {
    let env = Env::new("documents-start");
    let yaml = env.factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    let keys = "x-version: \"2.0.0\"
x-documents:
  - { file: GLOSSARY.md, given: always, workers: [builder] }
  - { file: \"docs/**\", given: linked, workers: [builder] }
";
    assert!(text.contains("x-version: \"2.0.0\"\n"));
    fs::write(&yaml, text.replacen("x-version: \"2.0.0\"\n", keys, 1)).unwrap();
    let factory = env.factory.to_str().unwrap();
    let idea = "Build [the endpoint](../spec.md#prices).";

    // In the working tree only: refused, and nothing is written.
    fs::write(env.repo.join("GLOSSARY.md"), "Store: a shop.\n").unwrap();
    let refused = env.run(&["run", "start", factory, "--idea", idea]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    assert!(
        refused.stderr.contains(
            "the factory gives its workers `GLOSSARY.md` at every start (x-documents, profile §15), and commit "
        ),
        "{}",
        refused.stderr
    );
    assert!(!env.repo.join(".factory/runs").exists());

    env.commit_files(&[
        ("GLOSSARY.md", "Store: a shop.\n"),
        (
            "docs/spec.md",
            "# Spec\n\n## Prices\n\nIn cents: [why](adr/1.md).\n\n## Stores\n",
        ),
        ("docs/adr/1.md", "No rounding.\n"),
        ("docs/adr/2.md", "Nobody links here.\n"),
    ]);
    let started = env.run(&["run", "start", factory, "--idea", idea, "--ticket", "SR-9"]);
    assert_eq!(started.code, 0, "{}", started.stderr);
    let run = started.stdout.trim().to_string();
    env.commit_files(&[("GLOSSARY.md", "Store: a website.\n")]);
    env.plays(deliver_plays());
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let build = env.calls("build");
    let input = build[0]["input"].as_str().unwrap();
    assert!(
        input.contains(
            "`GLOSSARY.md`\n\n```\nStore: a shop.\n```\n\n`docs/spec.md#prices`\n\n```\n## Prices\n\nIn cents: [why](adr/1.md).\n\n```\n\n`docs/adr/1.md`\n\n```\nNo rounding.\n```\n"
        ),
        "{input}"
    );
    let started = env.of(&run, "stage-started");
    let build = started.iter().find(|e| e["stage"] == "build").unwrap();
    assert_eq!(
        build["documents"],
        json!({
            "given": ["GLOSSARY.md", "docs/spec.md#prices", "docs/adr/1.md"],
            "left_out": [],
        })
    );
    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    assert!(
        result.contains(
            "\n## Documents\n\n- `build`, round 1: `GLOSSARY.md`, `docs/spec.md#prices`, `docs/adr/1.md`\n"
        ),
        "{result}"
    );
}

#[test]
fn start_reads_the_add_ons_of_its_commit_and_keeps_the_accepted_ones() {
    let env = Env::with_addons("addons-start");
    let factory = env.factory.to_str().unwrap();

    // A committed break refuses the start, with every break listed.
    env.commit_files(&[
        ("factory/stages/build/note-01-mine.md", "A note.\n"),
        (
            "factory/stages/nowhere/guide-01-lost.md",
            &addon("accepted", "", "Lost."),
        ),
    ]);
    let refused = env.run(&["run", "start", factory, "--idea", "x"]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    for expected in [
        "the add-on folder `factory/` at ",
        "breaks the rules of profile §9; fix and commit it, then start again",
        "- factory/stages/build/note-01-mine.md: unknown kind `note`: the kinds are lesson, guide and example",
        "- factory/stages/nowhere: a folder that names no stage of the factory",
    ] {
        assert!(
            refused.stderr.contains(expected),
            "{expected}\n{}",
            refused.stderr
        );
    }
    assert!(
        !env.repo.join(".factory/runs").exists()
            || fs::read_dir(env.repo.join(".factory/runs"))
                .unwrap()
                .next()
                .is_none()
    );
    env.git(&[
        "rm",
        "-q",
        "-r",
        "factory/stages/build/note-01-mine.md",
        "factory/stages/nowhere",
    ]);
    env.git(&["commit", "-q", "-m", "fix the add-ons"]);

    // What isn't committed doesn't count.
    fs::write(
        env.repo.join("factory/stages/build/note-02-draft.md"),
        "Draft.\n",
    )
    .unwrap();
    let run = env.start(&[]);
    let kept = env.run_dir(&run).join("addons");
    assert_eq!(
        fs::read_to_string(kept.join(ADDON_LESSON)).unwrap(),
        addon(
            "accepted",
            "run: 20261201-090000\n",
            "Parse what the real tool writes."
        )
    );
    assert!(kept.join(ADDON_GUIDE).is_file());
    assert!(
        !kept
            .join("factory/stages/build/lesson-02-not-yet.md")
            .exists()
    );
    assert!(!kept.join("factory/stages/build/note-02-draft.md").exists());
    fs::remove_file(env.repo.join("factory/stages/build/note-02-draft.md")).unwrap();

    // Changed and added after the start, committed: the run goes on with what it started with.
    env.commit_files(&[
        (
            ADDON_GUIDE,
            &addon("accepted", "", "Make every change large."),
        ),
        (
            "factory/stages/build/guide-01-later.md",
            &addon("accepted", "", "Added after the start."),
        ),
    ]);
    env.plays(deliver_plays());
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    let build = env.calls("build");
    let input = build[0]["input"].as_str().unwrap();
    assert!(input.contains("## From the product: add-ons"), "{input}");
    assert!(
        input.contains(&format!(
            "`{ADDON_GUIDE}`\nA guide.\n\nKeep each change small.\n"
        )),
        "{input}"
    );
    assert!(
        input.contains(&format!(
            "`{ADDON_LESSON}`\nA lesson from an earlier run.\n\nParse what the real tool writes.\n"
        )),
        "{input}"
    );
    assert!(!input.contains("Make every change large."), "{input}");
    assert!(!input.contains("Added after the start."), "{input}");
    assert!(!input.contains("Not accepted yet."), "{input}");
    let started = env.of(&run, "stage-started");
    let build = started.iter().find(|e| e["stage"] == "build").unwrap();
    assert_eq!(build["addons"], json!([ADDON_GUIDE, ADDON_LESSON]));
    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    assert!(
        result.contains(&format!(
            "## Add-ons\n\n- `build`, round 1: `{ADDON_GUIDE}`, `{ADDON_LESSON}`\n"
        )),
        "{result}"
    );
}

#[test]
fn a_run_may_only_propose_lessons_of_its_own() {
    let env = Env::with_addons("addons-propose");
    let run = env.start(&[]);
    let own = format!("run: {run}\n");
    let proposed = "factory/stages/build/lesson-03-mocks.md";
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [
            { "write": {
                "src/Price.kt": "fun price() = 1\n",
                "status.txt": "ok\n",
                ADDON_LESSON: addon("accepted", "run: 20261201-090000\n", "Parse what the tool writes."),
                ADDON_GUIDE: null,
                "factory/workers/builder/guide-02-mine.md": addon("accepted", "", "A guide of mine."),
                "factory/stages/build/lesson-03-accepted.md": addon("accepted", &own, "Accepted by myself."),
                "factory/stages/build/lesson-04-other.md": addon("proposed", "run: 20261201-090000\n", "Another run's."),
                "factory/stages/build/lesson-01-again.md": addon("proposed", &own, "A number used before."),
            } },
            { "write": {
                "src/Price.kt": "fun price() = 1\n",
                "status.txt": "ok\n",
                proposed: addon("proposed", &own, "Run the build with the real database.\n\nThe mock hid a type error."),
            } },
        ],
        "risk": risk(0.1),
    }));
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let rejected = env.of(&run, "work-rejected");
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert_eq!(rejected[0]["paths"], json!([]));
    let breaks: Vec<&str> = rejected[0]["addons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap())
        .collect();
    let started_with =
        "the run started with this file: a run may not change, retire or delete an add-on";
    for expected in [
        format!("{ADDON_LESSON}: {started_with}"),
        format!("{ADDON_GUIDE}: {started_with}"),
        "factory/workers/builder/guide-02-mine.md: a guide is a person's to write: a run may only propose a lesson".to_string(),
        "factory/workers/builder/guide-02-mine.md: a run proposes a lesson with `status: proposed`; a person or the eval accepts it".to_string(),
        "factory/stages/build/lesson-03-accepted.md: a run proposes a lesson with `status: proposed`; a person or the eval accepts it".to_string(),
        format!("factory/stages/build/lesson-04-other.md: `run` must be this run's id, `{run}`"),
        format!("factory/stages/build/lesson-01-again.md: number 01 of kind lesson is also used by `{ADDON_LESSON}` in this place; a number is never reused, retired files included"),
    ] {
        assert!(breaks.contains(&expected.as_str()), "{expected}\n{breaks:#?}");
    }

    // The next round is told each break and how a lesson file must look.
    let build = env.calls("build");
    assert_eq!(build.len(), 2);
    let input = build[1]["input"].as_str().unwrap();
    for expected in [
        "These changes under the product's add-on folder break its rules:\n- ",
        &format!("- factory/stages/build/lesson-04-other.md: `run` must be this run's id, `{run}`"),
        "Under `factory/` a run may only add new lesson files",
        &format!("    status: proposed\n    run: {run}\n    ---\n"),
    ] {
        assert!(input.contains(expected), "{expected}\n{input}");
    }
    // The two parallel stages end in either order.
    assert!(
        drove
            .stdout
            .lines()
            .any(|line| line.contains(" work-rejected ")
                && line.contains("build")
                && line.contains(": add-on rules: ")),
        "{}",
        drove.stdout
    );

    // The proposed lesson is committed on the run's branch; the rest stayed as it was.
    let branch = format!("factory/{run}");
    let committed = env.git(&["show", &format!("{branch}:{proposed}")]);
    assert_eq!(
        committed,
        addon(
            "proposed",
            &own,
            "Run the build with the real database.\n\nThe mock hid a type error."
        )
    );
    let files = env.git(&["ls-tree", "-r", "--name-only", &branch, "factory"]);
    assert_eq!(
        files,
        format!(
            "factory/stages/build/lesson-01-real-output.md\nfactory/stages/build/lesson-02-not-yet.md\n{proposed}\n{ADDON_GUIDE}\n"
        )
    );
}

// ---- confinement

/// The kind this machine confines with.
fn confining() -> &'static str {
    runtime::IsolationKind::here().map_or("none", |kind| kind.word())
}

/// Whether this machine can confine; when it can't, the test says so and passes.
fn can_confine(test: &str) -> bool {
    let found = runtime::IsolationKind::here().is_some();
    if !found {
        eprintln!("skipped {test}: this machine has neither `bwrap` nor the sandbox of macOS");
    }
    found
}

/// Run by a worker's shell and by the check, both in the worktree: what each may write and
/// which of the driver's variables it sees.
const PROBE: &str = r#"probe() { if (: >> "$1") 2>/dev/null; then echo "$2 writable"; else echo "$2 refused"; fi; }
probe ../x run-dir
probe ../run.json state
probe "$HOME/factory-probe" home
probe .claude/settings.json claude-settings
probe probe.txt worktree && rm -f probe.txt
probe "$SHARED/written" shared
echo "GH_TOKEN=${GH_TOKEN-unset} GITHUB_TOKEN=${GITHUB_TOKEN-unset} EXTRA=${FACTORY_TEST_EXTRA-unset}"
echo "harness" $(ls -A "$HOME/.claude" 2>/dev/null | wc -l) $(cat "$HOME/.claude.json" 2>/dev/null | wc -c)
"#;

impl Env {
    /// A product under the system's temp dir, as `/tmp` is private to a confined process.
    /// The worker's script and calls live in `shared/`, the one folder outside the worktree
    /// that `start_confined` makes writable. The check is `shared/check.sh`.
    fn confined(name: &str) -> Env {
        let root = common::system_temp_root("factory-run", name);
        let shared = root.join("shared");
        fs::create_dir_all(&shared).unwrap();
        let check = shared.join("check.sh");
        fs::write(&check, CHECK).unwrap();
        let mut env = Env::in_root(root, &format!("sh {}", check.display()), 1800);
        env.script = shared.join("script.json");
        env.calls = shared.join("calls.jsonl");
        env.extra_env = vec![
            ("GH_TOKEN", "dummy".to_string()),
            ("GITHUB_TOKEN", "dummy".to_string()),
            ("FACTORY_TEST_EXTRA", "extra".to_string()),
            ("SHARED", shared.display().to_string()),
        ];
        fs::create_dir_all(env.repo.join(".claude")).unwrap();
        fs::write(env.repo.join(".claude/settings.json"), "{}\n").unwrap();
        env.git(&["add", "."]);
        env.git(&["commit", "-q", "-m", "project settings"]);
        env.plays(json!({}));
        env
    }

    fn shared(&self) -> PathBuf {
        self.root.join("shared")
    }

    fn start_confined(&self, isolation: &str) -> String {
        let shared = self.shared();
        self.start(&[
            "--isolation",
            isolation,
            "--writable",
            shared.to_str().unwrap(),
            "--env",
            "FACTORY_TEST_WORKER_SCRIPT",
            "--env",
            "SHARED",
            "--env",
            "FACTORY_TEST_EXTRA",
        ])
    }

    fn probe(&self) -> String {
        let probe = self.shared().join("probe.sh");
        fs::write(&probe, PROBE).unwrap();
        format!("sh {}", probe.display())
    }
}

fn lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}

#[test]
fn a_confined_worker_and_check_write_only_the_worktree_and_the_writable_folder() {
    if !can_confine("a_confined_worker_and_check_write_only_the_worktree_and_the_writable_folder") {
        return;
    }
    let env = Env::confined("confined");
    let probe = env.probe();
    fs::write(env.shared().join("check.sh"), format!("{probe}\n{CHECK}\n")).unwrap();
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [{ "write": { "src/Price.kt": "fun price() = 1\n", "status.txt": "ok\n" },
                    "shell": probe }],
        "risk": risk(0.8),
    }));
    let run = env.start_confined(confining());
    assert_eq!(env.state(&run)["isolation"]["kind"], confining());
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let shell = &env.calls("shell:build")[0];
    assert_eq!(shell["code"], 0, "{shell}");
    let seen = shell["stdout"].as_str().unwrap();
    assert_eq!(
        lines(seen)[..7],
        [
            "run-dir refused",
            "state refused",
            "home refused",
            "claude-settings refused",
            "worktree writable",
            "shared writable",
            "GH_TOKEN=unset GITHUB_TOKEN=unset EXTRA=extra",
        ],
        "{seen}"
    );

    let log = fs::read_to_string(env.run_dir(&run).join("checks/verify-build-1.log")).unwrap();
    assert_eq!(
        lines(&log)[1..9],
        [
            "run-dir refused",
            "state refused",
            "home refused",
            "claude-settings refused",
            "worktree writable",
            "shared writable",
            "GH_TOKEN=unset GITHUB_TOKEN=unset EXTRA=extra",
            "harness 0 0",
        ],
        "a check also loses the harness's sign-in:\n{log}"
    );

    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    assert!(
        result.contains(&format!(
            "\nIsolation: {}, writable: {}\n",
            confining(),
            env.shared().display()
        )),
        "{result}"
    );
    // Every request a worker made was answered and taken away.
    let outbox = env.run_dir(&run).join("outbox");
    for stage in fs::read_dir(&outbox).unwrap() {
        assert_eq!(
            fs::read_dir(stage.unwrap().path()).unwrap().count(),
            0,
            "nothing left in {}",
            outbox.display()
        );
    }
}

#[test]
fn a_private_folder_is_shared_with_no_other_process_of_the_run_nor_with_the_machine() {
    if !can_confine(
        "a_private_folder_is_shared_with_no_other_process_of_the_run_nor_with_the_machine",
    ) {
        return;
    }
    let env = Env::confined("private");
    let shared = env.shared();
    let registry = shared.join("registry");
    fs::create_dir_all(&registry).unwrap();
    fs::write(registry.join("outside"), "").unwrap();
    // Each leaves a file and would find the other's, or the one from outside.
    let look = r#"echo found $(ls -A "$SHARED/registry" | wc -l); touch "$SHARED/registry/$$" && echo written || echo refused"#;
    // macOS mounts nothing, so there the folder is closed instead of empty.
    let written = match confining() {
        "seatbelt" => "refused",
        _ => "written",
    };
    fs::write(shared.join("check.sh"), format!("{look}\n{CHECK}\n")).unwrap();
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [{ "write": { "src/Price.kt": "fun price() = 1\n", "status.txt": "ok\n" },
                    "shell": look }],
        "risk": risk(0.8),
    }));
    let run = env.start(&[
        "--isolation",
        confining(),
        "--writable",
        shared.to_str().unwrap(),
        "--private",
        registry.to_str().unwrap(),
        "--env",
        "FACTORY_TEST_WORKER_SCRIPT",
        "--env",
        "SHARED",
    ]);
    assert_eq!(env.state(&run)["isolation"]["private"], json!([registry]));
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let shell = &env.calls("shell:build")[0];
    assert_eq!(shell["stdout"], format!("found 0\n{written}\n"), "{shell}");
    let log = fs::read_to_string(env.run_dir(&run).join("checks/verify-build-1.log")).unwrap();
    assert!(
        log.contains("found 0\n") && log.contains(&format!("{written}\n")),
        "{log}"
    );
    let left: Vec<_> = fs::read_dir(&registry)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["outside"]);

    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    assert!(
        result.contains(&format!(
            "\nIsolation: {}, writable: {}, private: {}\n",
            confining(),
            shared.display(),
            registry.display()
        )),
        "{result}"
    );
}

/// DESIGN §8: with a `networkPolicy` a worker and a check reach the listed hosts through the
/// driver and nothing else, not even what listens on this machine; what was refused is on record.
#[test]
fn a_closed_network_lets_only_the_factorys_hosts_through() {
    let curl = Path::new("/usr/bin/curl");
    let test = "a_closed_network_lets_only_the_factorys_hosts_through";
    if !can_confine(test) {
        return;
    }
    if !curl.is_file() {
        eprintln!("skipped {test}: no {}", curl.display());
        return;
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let _ = client.read(&mut [0; 1024]);
            let _ = client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi");
        }
    });
    let env = Env::confined("network");
    let yaml = env.factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    fs::write(
        &yaml,
        format!("{text}\nnetworkPolicy: {{ allowedHosts: [localhost] }}\n"),
    )
    .unwrap();
    // `-p` asks the proxy for a tunnel, as a client does for https.
    let look = format!(
        r#"curl() {{ {} -s -m 5 "$@" || echo "no $?"; echo; }}
echo "direct: $(curl --noproxy '*' http://127.0.0.1:{port}/)"
echo "allowed: $(curl -p --noproxy '' http://localhost:{port}/)"
echo "other: $(curl -p --noproxy '' http://evil.example:{port}/)"
echo "plain: $(curl http://plain.example/)"
echo "$NO_PROXY $GRADLE_OPTS""#,
        curl.display()
    );
    let shared = env.shared();
    fs::write(shared.join("check.sh"), format!("{look}\n{CHECK}\n")).unwrap();
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [{ "write": { "src/Price.kt": "fun price() = 1\n", "status.txt": "ok\n" },
                    "shell": look,
                    "result": { "structured_output": { "status": "done", "summary": "built",
                        "skills": ["Wirespec:\n  I guessed how a date is written"] } } }],
        "risk": risk(0.8),
    }));
    let run = env.start_confined(confining());
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let shell = &env.calls("shell:build")[0];
    let log = fs::read_to_string(env.run_dir(&run).join("checks/verify-build-1.log")).unwrap();
    for seen in [shell["stdout"].as_str().unwrap(), log.as_str()] {
        // On a Mac a process has no localhost of its own: DESIGN §8 says so.
        let direct = match confining() {
            "seatbelt" => "direct: hi\n",
            _ => "direct: no 7\n",
        };
        assert!(seen.contains(direct), "{seen}");
        assert!(seen.contains("allowed: hi\n"), "{seen}");
        assert!(seen.contains("other: no 56\n"), "{seen}");
        assert!(
            seen.contains("plain: the factory's networkPolicy does not allow plain.example\n"),
            "{seen}"
        );
        assert!(
            seen.contains("localhost,127.0.0.1,::1 -D")
                && seen.contains(" -Dhttps.proxyHost=127.0.0.1 -Dhttps.proxyPort=".trim_start()),
            "{seen}"
        );
    }
    assert!(
        log.contains("[factory: the networkPolicy refused evil.example, plain.example]"),
        "{log}"
    );
    let input = env.calls("build")[0]["input"].to_string();
    assert!(input.contains("You have no internet"), "{input}");
    assert!(input.contains("let through: `localhost`"), "{input}");
    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    assert!(result.contains(r#"evil.example"#), "{result}");
    assert!(
        result.contains(
            "## Skills asked for\n\n- `build`: `Wirespec: I guessed how a date is written`\n"
        ),
        "{result}"
    );
}

/// DESIGN §8: a cache is there for every worker and check, and what one changes in it reaches
/// neither the next nor the machine.
#[test]
fn a_cache_is_found_by_all_and_changed_by_none() {
    if !runtime::layers_supported() {
        eprintln!("skipped a_cache_is_found_by_all_and_changed_by_none: no bubblewrap 0.11 here");
        return;
    }
    let env = Env::confined("caches");
    let shared = env.shared();
    let cache = env.root.join("cache");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("jar"), "machine\n").unwrap();
    let look = format!(
        "cat {0}/jar; echo changed > {0}/jar; echo new > {0}/new; cat {0}/jar",
        cache.display()
    );
    fs::write(shared.join("check.sh"), format!("{look}\n{CHECK}\n")).unwrap();
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [{ "write": { "src/Price.kt": "fun price() = 1\n", "status.txt": "ok\n" },
                    "shell": look }],
        "risk": risk(0.8),
    }));
    let run = env.start(&[
        "--isolation",
        confining(),
        "--writable",
        shared.to_str().unwrap(),
        "--cache",
        cache.to_str().unwrap(),
        "--env",
        "FACTORY_TEST_WORKER_SCRIPT",
    ]);
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    let shell = &env.calls("shell:build")[0];
    assert_eq!(shell["stdout"], "machine\nchanged\n", "{shell}");
    let log = fs::read_to_string(env.run_dir(&run).join("checks/verify-build-1.log")).unwrap();
    assert_eq!(lines(&log)[1..3], ["machine", "changed"], "{log}");
    assert_eq!(fs::read_to_string(cache.join("jar")).unwrap(), "machine\n");
    assert!(!cache.join("new").exists());
    let left = fs::read_dir(env.run_dir(&run).join("layers"))
        .unwrap()
        .count();
    assert_eq!(left, 0);
}

#[test]
fn a_machine_sets_its_confinement_once_and_an_option_given_wins() {
    if !can_confine("a_machine_sets_its_confinement_once_and_an_option_given_wins") {
        return;
    }
    let env = Env::new("machine-settings");
    let (cache, kotlin, daemon) = (
        env.root.join("cache"),
        env.root.join("kotlin"),
        env.root.join("cache/daemon"),
    );
    for folder in [&kotlin, &daemon] {
        fs::create_dir_all(folder).unwrap();
    }
    let start = |extra: &[&str]| {
        let output = env
            .command(env!("CARGO_BIN_EXE_factory"), &env.repo)
            .args(["run", "start", env.factory.to_str().unwrap()])
            .args(["--idea", "Add a price endpoint."])
            .args(extra)
            .env("FACTORY_ISOLATION", confining())
            .env(
                "FACTORY_WRITABLE",
                format!("{}:{}", cache.display(), kotlin.display()),
            )
            .env("FACTORY_PRIVATE", &daemon)
            .env("FACTORY_ENV", "CHROME_BIN:SHARED")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let run = String::from_utf8(output.stdout).unwrap();
        env.state(run.lines().next().unwrap().trim())["isolation"].clone()
    };
    let set = start(&[]);
    assert_eq!(set["kind"], confining());
    assert_eq!(set["writable"], json!([cache, kotlin]));
    assert_eq!(set["private"], json!([daemon]));
    assert_eq!(set["env"], json!(["CHROME_BIN", "SHARED"]));

    let given = start(&["--writable", cache.to_str().unwrap(), "--env", "OTHER"]);
    assert_eq!(given["writable"], json!([cache]));
    assert_eq!(given["env"], json!(["OTHER"]));
    assert_eq!(given["private"], json!([daemon]));
}

#[test]
fn run_start_refuses_a_private_folder_that_cannot_be_one() {
    let env = Env::new("private-refused");
    let factory = env.factory.to_str().unwrap();
    let cache = env.root.join("cache");
    fs::create_dir_all(cache.join("registry")).unwrap();
    fs::write(cache.join("file"), "").unwrap();
    let cache = cache.to_str().unwrap();
    let missing = format!("{cache}/missing");
    let file = format!("{cache}/file");
    let registry = format!("{cache}/registry");
    let repo = env.repo.to_str().unwrap();
    let mut cases = vec![
        (
            vec!["--isolation", "none", "--private", &missing],
            "it must exist, create it first",
        ),
        (
            vec!["--isolation", "none", "--private", &file],
            "not a folder",
        ),
        (
            vec![
                "--isolation",
                "none",
                "--writable",
                &registry,
                "--private",
                cache,
            ],
            "given to be shared or kept",
        ),
    ];
    if can_confine("run_start_refuses_a_private_folder_that_cannot_be_one (the repository)") {
        cases.push((
            vec!["--isolation", confining(), "--private", repo],
            "would hide the repository",
        ));
    }
    for (extra, expected) in cases {
        let output = env
            .command(env!("CARGO_BIN_EXE_factory"), &env.repo)
            .args(["run", "start", factory, "--idea", "Add a price endpoint."])
            .args(&extra)
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(2), "{extra:?}: {stderr}");
        assert!(
            stderr.contains("--private") && stderr.contains(expected),
            "{extra:?}: {stderr}"
        );
    }
}

#[test]
fn a_confined_worker_appends_to_the_review_through_the_driver_as_its_stage() {
    if !can_confine("a_confined_worker_appends_to_the_review_through_the_driver_as_its_stage") {
        return;
    }
    let env = Env::confined("confined-review");
    let blocking = json!({ "type": "comment", "comment": { "id": "c-qa", "kind": "issue", "blocking": true, "body": "No test for a negative price." } });
    let resolve = json!({ "type": "status", "comment": "c-qa", "status": "resolved" });
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [
            { "write": { "status.txt": "fail\n" },
              "orf": [{ "type": "comment", "actor": { "name": "sjors", "type": "human" },
                        "comment": { "id": "c-build", "kind": "note", "body": "Built." } }],
              "factory": [["run", "answer", "x.1", "approved"], ["work", "rm", "README.md"]],
              "sleep_ms": 300 },
            { "write": { "status.txt": "ok\n" }, "orf": [resolve.clone()] }
        ],
        "acceptance-tests": [{ "orf": [blocking], "sleep_ms": 300 }],
        "risk": risk(0.8),
        "qa-run": [{ "orf": [resolve] }],
    }));
    let run = env.start_confined(confining());
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let log = env.review(&run);
    let built = log
        .iter()
        .find(|e| e["comment"]["id"] == "c-build")
        .unwrap();
    assert_eq!(
        built["actor"],
        json!({ "name": "builder", "type": "agent", "version": "1.0.0" }),
        "the actor is the stage's worker, never the request's"
    );
    let build = env.calls("orf:build");
    assert_eq!(build[0]["code"], 0, "{}", build[0]);
    assert_eq!(build[0]["form"], "file");
    assert_eq!(build[1]["code"], 1, "{}", build[1]);
    assert!(
        build[1]["stderr"]
            .as_str()
            .unwrap()
            .contains("may not set resolved on blocking thread c-qa"),
        "{}",
        build[1]
    );
    let qa = env.calls("orf:qa-run");
    assert_eq!(qa[0]["code"], 0, "{}", qa[0]);
    let closed: Vec<&Value> = log.iter().filter(|e| e["type"] == "status").collect();
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0]["actor"]["name"], "qa");

    let inside = env.calls("factory:build");
    assert_eq!(inside[0]["code"], 2, "{}", inside[0]);
    assert!(
        inside[0]["stderr"]
            .as_str()
            .unwrap()
            .contains("inside a run's confinement"),
        "{}",
        inside[0]
    );
    assert_eq!(inside[1]["code"], 0, "{}", inside[1]);
    assert_eq!(inside[1]["stdout"], "removed README.md\n");
}

#[test]
fn a_question_gate_resumes_under_bwrap() {
    if !can_confine("a_question_gate_resumes_under_bwrap") {
        return;
    }
    let env = Env::confined("confined-resume");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [
            { "result": { "structured_output": { "status": "questions", "questions": ["Which stores?"] }, "session_id": "s-ticket" } },
            done("tickets written"),
        ],
    }));
    let run = env.start_confined(confining());
    let driver = env.spawn("drive", &run, &[]);
    let question = env.wait_item(&run, "question", "ticket");
    driver.kill();
    env.answer(question["id"].as_str().unwrap(), "Dutch stores", None);

    let resumed = env.spawn("resume", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    let resumed = resumed.wait();
    assert_eq!(resumed.code, 0, "{}\n{}", resumed.stdout, resumed.stderr);
    let ticket = env.calls("ticket");
    assert_eq!(ticket.len(), 2);
    assert_eq!(ticket[1]["resume"]["session"], "s-ticket");
    assert_eq!(ticket[1]["resume"]["answers"][0]["answer"], "Dutch stores");
}

#[test]
fn a_run_with_isolation_none_is_as_before() {
    let env = Env::confined("unconfined");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "shell": env.probe() }],
    }));
    let run = env.start_confined("none");
    assert_eq!(env.state(&run)["isolation"]["kind"], "none");
    let driver = env.spawn("drive", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    let shell = &env.calls("shell:ticket")[0];
    let seen = shell["stdout"].as_str().unwrap();
    assert!(
        seen.starts_with("run-dir writable\nstate writable\n"),
        "{seen}"
    );
    assert!(
        seen.contains("GH_TOKEN=dummy GITHUB_TOKEN=dummy EXTRA=extra"),
        "{seen}"
    );
    let _ = fs::remove_file(
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap()
            .join("factory-probe"),
    );
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    assert_eq!(driver.wait().code, 0);
}

#[test]
fn run_start_without_bwrap_refuses_unless_told_isolation_none() {
    let env = Env::new("no-bwrap");
    env.without_gh.set(true);
    let factory = env.factory.to_str().unwrap();
    let start = |extra: &[&str]| {
        let output = env
            .command(env!("CARGO_BIN_EXE_factory"), &env.repo)
            .args(["run", "start", factory, "--idea", "Add a price endpoint."])
            .args(extra)
            .output()
            .unwrap();
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    if cfg!(target_os = "linux") {
        // `factory` carries one, so without an installed one a run is confined all the same.
        eprintln!("skipped run_start_without_bwrap_refuses_unless_told_isolation_none: Linux");
        return;
    }
    // A Mac has a sandbox of its own, so there bubblewrap must be asked for.
    let unasked = confining() != "seatbelt";
    let ways = [&["--isolation", "bwrap"][..], &[][..]];
    for extra in &ways[..1 + usize::from(unasked)] {
        let (code, stderr) = start(extra);
        assert_eq!(code, 2, "{stderr}");
        assert!(
            stderr.contains("bubblewrap") && stderr.contains("--isolation none"),
            "{stderr}"
        );
    }
    let (code, stderr) = start(&["--isolation", "none"]);
    assert_eq!(code, 0, "{stderr}");
}

#[test]
fn run_start_under_bwrap_refuses_claude_codes_own_sandbox() {
    if !can_confine("run_start_under_bwrap_refuses_claude_codes_own_sandbox") {
        return;
    }
    let env = Env::new("claude-sandbox");
    let factory = env.factory.to_str().unwrap();
    let start = |isolation: &str| {
        let output = env
            .command(env!("CARGO_BIN_EXE_factory"), &env.repo)
            .args(["run", "start", factory, "--idea", "Add a price endpoint."])
            .args(["--isolation", isolation])
            .output()
            .unwrap();
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let claude = env.repo.join(".claude");
    fs::create_dir_all(&claude).unwrap();
    for name in ["settings.json", "settings.local.json"] {
        let file = claude.join(name);
        let before = fs::read_to_string(&file).ok();
        let mut settings: Value = before
            .as_deref()
            .map(|text| serde_json::from_str(text).unwrap())
            .unwrap_or_else(|| json!({}));
        settings["sandbox"] = json!({ "enabled": true });
        fs::write(&file, settings.to_string()).unwrap();
        let (code, stderr) = start(confining());
        assert_eq!(code, 2, "{name}: {stderr}");
        assert!(
            stderr.contains(&format!(
                "{} sets `sandbox.enabled: true`, and Claude Code's own sandbox cannot be combined with `--isolation {}`",
                file.display(),
                confining()
            )),
            "{stderr}"
        );
        assert!(
            !env.repo.join(".factory/runs").exists()
                || fs::read_dir(env.repo.join(".factory/runs"))
                    .unwrap()
                    .count()
                    == 0,
            "nothing is written"
        );
        settings["sandbox"] = json!({ "enabled": false });
        fs::write(&file, settings.to_string()).unwrap();
    }
    // Off, the run starts; and unconfined the setting is Claude Code's own business.
    let (code, stderr) = start(confining());
    assert_eq!(code, 0, "{stderr}");
    let local = claude.join("settings.local.json");
    fs::write(
        &local,
        json!({ "sandbox": { "enabled": true } }).to_string(),
    )
    .unwrap();
    let (code, stderr) = start("none");
    assert_eq!(code, 0, "{stderr}");
}

// ---- analysers

/// A JaCoCo report of `shop/price/Price.kt`: lines 12-14 and 20 did not run.
const REPORT: &str = include_str!("../../analyse/tests/fixtures/unit.xml");
const REQUIRE: &str =
    "require: { checks: [{ orf: { tagBelow: { id: untested, value: 0.5 } } }], onFail: build }";

/// `coverage` over the reports in `reports/`, which the product ignores as build output.
fn coverage_command() -> String {
    format!(
        "{} analyse coverage --jacoco 'reports/**/*.xml'",
        env!("CARGO_BIN_EXE_factory")
    )
}

/// `Price.kt` as a new file of 22 lines, so the report's lines are all added ones.
fn price(note: &str) -> String {
    let mut text = format!("// {note}\n");
    for line in 2..=22 {
        text.push_str(&format!("val line{line} = {line}\n"));
    }
    text
}

fn build_play(note: &str, report: &str) -> Value {
    json!({ "write": { "src/shop/price/Price.kt": price(note), "status.txt": "ok\n",
                       "reports/unit.xml": report } })
}

impl Env {
    /// The factory's `risk` stage runs these analysers, given as `x-analysers` entries, with
    /// this `require`; and the product ignores `reports/`.
    fn analysing(&self, analysers: &[Value], require: &str) {
        let yaml = self.factory.join("factory.yaml");
        let text = fs::read_to_string(&yaml).unwrap();
        let ids: Vec<&str> = analysers
            .iter()
            .map(|a| a["id"].as_str().unwrap())
            .collect();
        let declared = format!("x-version: \"2.0.0\"\nx-analysers: {}\n", json!(analysers));
        let prompt = "      prompt: { file: stages/risk.md }\n";
        let sep = if require.is_empty() { "" } else { ", " };
        let stage = format!(
            "{prompt}      x-analyse: {{ analysers: {}{sep}{require} }}\n",
            json!(ids)
        );
        assert!(text.contains("x-version: \"2.0.0\"\n") && text.contains(prompt));
        let text = text.replacen("x-version: \"2.0.0\"\n", &declared, 1);
        fs::write(&yaml, text.replacen(prompt, &stage, 1)).unwrap();
        fs::write(self.repo.join(".gitignore"), "/reports/\n").unwrap();
        self.git(&["add", "."]);
        self.git(&["commit", "-q", "-m", "ignore reports"]);
    }
}

#[test]
fn coverage_of_the_changed_lines_decides_whether_the_worker_starts() {
    let env = Env::new("analyse-coverage");
    let fixed = r#"cat > /dev/null; echo '{"hunks":[{"id":"h1","tags":[{"id":"attention","reason":"Always look here."}]}]}'"#;
    env.analysing(
        &[
            json!({ "id": "coverage", "run": coverage_command(), "tags": ["untested"], "timeout": 60 }),
            json!({ "id": "pointer", "run": fixed, "tags": ["attention"] }),
        ],
        REQUIRE,
    );
    let mut first = build_play("first", REPORT);
    first["orf"] = json!([{ "type": "tag", "target": "diff",
                            "tag": { "id": "untested", "value": 0.0, "reason": "All fine." } }]);
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [first, build_play("second", &REPORT.replace("ci=\"0\"", "ci=\"1\""))],
        "risk": risk(0.8),
    }));
    let run = env.start(&[]);
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    // The builder may not write what the analyser measures.
    let refused = &env.calls("orf:build")[0];
    assert_eq!(refused["code"], 1, "{refused}");
    assert!(
        refused["stderr"]
            .as_str()
            .unwrap()
            .contains("the tag `untested` is the analyser `coverage`'s alone"),
        "{refused}"
    );

    let log = env.review(&run);
    let by = |name: &str| -> Vec<&Value> {
        let events = log.iter();
        events.filter(|e| e["actor"]["name"] == name).collect()
    };
    // A reader finds in the log what each tag means, also one the factory did not define.
    for (id, meaning) in [
        ("untested", "No test covers this"),
        ("attention", "How much a reviewer should look at this"),
    ] {
        let defined = log.iter().filter(|e| e["type"] == "define_tag");
        let defined: Vec<_> = defined.filter(|e| e["tag"]["id"] == id).collect();
        assert_eq!(defined.len(), 1, "{id}");
        assert_eq!(defined[0]["tag"]["description"], meaning);
    }
    let coverage = by("coverage");
    assert_eq!(coverage.len(), 4, "one hunk and the diff, at two heads");
    let head = coverage[0]["comment"]["tags"][0]["head"].as_str().unwrap();
    assert_eq!(
        coverage[0]["actor"],
        json!({ "name": "coverage", "type": "agent", "version": "2.0.0" })
    );
    let comment = &coverage[0]["comment"];
    assert_eq!(comment["path"], "src/shop/price/Price.kt");
    assert_eq!(
        (&comment["side"], &comment["line"]),
        (&json!("RIGHT"), &json!(1))
    );
    assert_eq!(comment["body"], "");
    assert_eq!(
        comment["tags"][0],
        json!({ "id": "untested", "value": 4.0 / 7.0, "reason": "no test ran lines 12-14, 20",
                "x_lines": 7, "x_uncovered": 4, "head": head, "by": "coverage@2.0.0" })
    );
    assert_eq!(coverage[1]["target"], "diff");
    assert_eq!(coverage[1]["tag"]["x_uncounted"], 1, "status.txt");
    assert_eq!(coverage[3]["tag"]["value"], json!(0.0));
    assert_ne!(coverage[3]["tag"]["head"], head);
    assert_eq!(by("pointer").len(), 2);

    // Round 1 had no worker and sent the builder back with the lines; round 2 went through.
    let risk = env.calls("risk");
    assert_eq!(risk.len(), 1);
    assert_eq!(risk[0]["round"], 2);
    let build = env.calls("build");
    assert_eq!(build.len(), 2);
    let input = build[1]["input"].as_str().unwrap();
    let from = input.find("## What sent the run here").unwrap();
    let to = from + input[from..].find("\n## The change so far").unwrap();
    assert!(
        input[from..to].contains(&format!(
            "- src/shop/price/Price.kt:1, in `{}`: not below 0.5: `untested` 0.5714285714285714 \
             by coverage@2.0.0: no test ran lines 12-14, 20\n",
            comment["id"].as_str().unwrap()
        )),
        "{input}"
    );
    for line in [
        "analysers-ran risk round 1 at ",
        ": coverage tagged 1 hunks; pointer tagged 1 hunks\n",
        "require-evaluated risk round 1: orf: tag-below untested 0.5 failed\n",
        "stage-failed risk round 1, next build\n",
        "require-evaluated risk round 2: orf: tag-below untested 0.5 passed\n",
    ] {
        assert!(drove.stdout.contains(line), "{line}\n{}", drove.stdout);
    }
    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    assert!(
        result
            .contains("- `risk`, round 1, before its worker: `orf: tag-below untested 0.5` failed"),
        "{result}"
    );
}

/// An analyser that never ends, and one without a report: neither starts the worker, and the
/// stage's rounds run out.
#[test]
fn an_analyser_that_fails_or_never_ends_never_starts_the_worker() {
    let env = Env::new("analyse-fails");
    env.analysing(
        &[
            json!({ "id": "coverage", "run": coverage_command(), "tags": ["untested"] }),
            json!({ "id": "slow", "run": "sleep 30", "tags": ["attention"], "timeout": 1 }),
        ],
        "",
    );
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [{ "write": { "status.txt": "ok\n" } }],
    }));
    let run = env.start(&[]);
    let drove = env.drive("drive", &run, &["--no-wait"]);
    assert_eq!(drove.code, 4, "{}\n{}", drove.stdout, drove.stderr);
    let open = env.questions(&run);
    assert_eq!(open[0]["kind"], "escalation");
    assert_eq!(open[0]["stage"], "risk");
    assert_eq!(env.calls("risk").len(), 0);

    let ran = env.of(&run, "analysers-ran");
    assert_eq!(ran.len(), 3);
    let detail = |n: usize| ran[0]["analysers"][n]["detail"].as_str().unwrap();
    assert!(
        detail(0).contains("factory analyse coverage: no coverage report: no file in ")
            && detail(0).contains(" matches reports/**/*.xml"),
        "{}",
        detail(0)
    );
    assert!(detail(1).contains("timed out after 1 s"), "{}", detail(1));
}

#[test]
fn an_analyser_runs_confined_as_a_check_does() {
    if !can_confine("an_analyser_runs_confined_as_a_check_does") {
        return;
    }
    let env = Env::confined("confined-analyser");
    let probe = env.probe();
    let script = env.shared().join("analyse.sh");
    fs::write(
        &script,
        format!("{probe} > \"$SHARED/seen.txt\"\n{}\n", coverage_command()),
    )
    .unwrap();
    env.analysing(
        &[json!({ "id": "coverage", "run": format!("sh {}", script.display()), "tags": ["untested"] })],
        REQUIRE,
    );
    let mut build = build_play("covered", &REPORT.replace("ci=\"0\"", "ci=\"1\""));
    build["orf"] = json!([{ "type": "tag", "target": "diff", "tag": { "id": "untested" } }]);
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [build],
        "risk": risk(0.8),
    }));
    let run = env.start_confined(confining());
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);

    let seen = fs::read_to_string(env.shared().join("seen.txt")).unwrap();
    assert_eq!(
        lines(&seen)[..7],
        [
            "run-dir refused",
            "state refused",
            "home refused",
            "claude-settings refused",
            "worktree writable",
            "shared writable",
            "GH_TOKEN=unset GITHUB_TOKEN=unset EXTRA=extra",
        ],
        "{seen}"
    );
    let log = env.review(&run);
    let written = log.iter().filter(|e| e["actor"]["name"] == "coverage");
    assert_eq!(written.count(), 2);
    // Refused through the outbox as it is without confinement.
    let refused = &env.calls("orf:build")[0];
    assert_eq!(refused["code"], 1, "{refused}");
}

// ---- classifying findings

impl Env {
    /// `review-full` gives verdicts, and between `verify-findings` and the merge gate the worker
    /// `retro` classifies what was fixed.
    fn classifying(&self) {
        let yaml = self.factory.join("factory.yaml");
        let mut text = fs::read_to_string(&yaml).unwrap();
        let review = "      prompt: { file: stages/review-full.md }\n";
        for (from, to) in [
            (
                review.to_string(),
                format!("{review}      x-review: true\n"),
            ),
            (
                "      to: merge\n\n    merge:\n".to_string(),
                "      to: classify\n\n    classify:\n      worker: retro\n      \
                 prompt: Say what could have caught each finding.\n      x-classify: true\n      \
                 to: merge\n\n    merge:\n"
                    .to_string(),
            ),
            // The reviewer alone may close its blocking finding, so the run must get to it.
            (
                "a blocking ORF issue with steps for every bug.\n      x-check:\n        \
                 checks: [{ orf: no-open-blocking }]\n        onFail: build\n"
                    .to_string(),
                "an ORF issue for every bug.\n".to_string(),
            ),
        ] {
            assert_eq!(text.matches(&from).count(), 1, "{from}");
            text = text.replacen(&from, &to, 1);
        }
        fs::write(&yaml, text).unwrap();
    }
}

/// A finding the reviewer raises, the builder fixes and the reviewer resolves; the classifying
/// worker forgets it once. The builder tries the tag itself first.
fn one_finding_fixed_and_classified() -> Value {
    let lint = json!({ "type": "tag", "target": "comment:f-1", "tag": {
        "id": "catcher/lint", "reason": "A price of type Int can be negative.",
        "x_rule": { "rule": "UseUnsignedPrice", "file": "config/detekt.yml" } } });
    let verdict = |id: &str, verdict: &str| json!({ "type": "review", "review": { "id": id, "verdict": verdict } });
    json!({
        "choice:start": choice("prepare"),
        "build": [
            { "write": { "src/Price.kt": "fun price(): Int = -1\n", "status.txt": "ok\n" } },
            { "write": { "src/Price.kt": "fun price(): UInt = 1u\n" }, "orf": [lint] },
        ],
        "risk": risk(0.8),
        "review-full": [
            { "orf": [
                { "type": "comment", "comment": { "id": "f-1", "kind": "issue", "blocking": true,
                    "path": "src/Price.kt", "side": "RIGHT", "line": 1,
                    "body": "The price is negative." } },
                verdict("reviewer-r1", "REJECT"),
            ] },
            { "orf": [
                { "type": "status", "comment": "f-1", "status": "resolved" },
                verdict("reviewer-r2", "APPROVE"),
            ] },
        ],
        "classify": [{}, { "orf": [lint] }],
    })
}

fn classifies(env: &Env, run: &str) {
    let drove = deliver_to_the_end(env, run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    let refused = &env.calls("orf:build")[0];
    assert_eq!(refused["code"], 1, "{refused}");
    let why = refused["stderr"].as_str().unwrap();
    assert!(
        why.contains("`catcher/lint` is for the worker of a stage with `x-classify`"),
        "{why}"
    );
    assert_eq!(env.calls("orf:classify")[0]["code"], 0);

    let starts = env.calls("classify");
    assert_eq!(starts.len(), 2);
    let input = starts[0]["input"].as_str().unwrap();
    // git's own diff between the two heads.
    assert!(
        input.contains("\n-fun price(): Int = -1\n+fun price(): UInt = 1u\n```\n"),
        "{input}"
    );
    for line in [
        "findings-counted classify round 1 at ",
        ": 1 fixed to classify\n",
        "worker-exited classify round 1: failed: `classify` has `x-classify`, and its worker `retro` ended with 1 of 1 fixed findings not classified",
        "stage-failed classify round 1, next classify\n",
        "worker-exited classify round 2: done",
    ] {
        assert!(drove.stdout.contains(line), "{line}\n{}", drove.stdout);
    }
    let result = fs::read_to_string(env.run_dir(run).join("result.md")).unwrap();
    for part in [
        "Findings during the run: 1 raised, 1 fixed (`Price.kt` 1), 0 open\n",
        "- lint: `UseUnsignedPrice` in `config/detekt.yml`, for `f-1` at `src/Price.kt:1`\n",
    ] {
        assert!(result.contains(part), "{part}\n{result}");
    }
    let again = starts[1]["input"].as_str().unwrap();
    assert!(
        again.contains("- `f-1`: it has no `catcher/*` tag of yours.\n"),
        "{again}"
    );
}

#[test]
fn a_fixed_finding_is_classified_before_the_run_goes_on() {
    let env = Env::new("classify");
    env.classifying();
    env.plays(one_finding_fixed_and_classified());
    let run = env.start(&[]);
    classifies(&env, &run);
}

/// The tag then goes through the start's outbox, and the driver says the same.
#[test]
fn a_fixed_finding_is_classified_by_a_confined_worker() {
    if !can_confine("a_fixed_finding_is_classified_by_a_confined_worker") {
        return;
    }
    let env = Env::confined("classify-confined");
    env.classifying();
    env.plays(one_finding_fixed_and_classified());
    let run = env.start_confined(confining());
    classifies(&env, &run);
}

#[test]
fn a_run_without_a_finding_passes_over_the_classifying_stage() {
    let env = Env::new("classify-none");
    env.classifying();
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [{ "write": { "status.txt": "ok\n" } }],
        "risk": risk(0.8),
        "review-full": [{ "orf": [{ "type": "review", "review": { "id": "reviewer-r1", "verdict": "APPROVE" } }] }],
    }));
    let run = env.start(&[]);
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    assert!(env.calls("classify").is_empty());
    let line =
        "stage-skipped classify round 1: no finding was fixed, so there is nothing to classify\n";
    assert!(drove.stdout.contains(line), "{}", drove.stdout);
    let result = fs::read_to_string(env.run_dir(&run).join("result.md")).unwrap();
    assert!(
        result
            .contains("### `classify`, round 1\n\nThe worker did not start: no finding was fixed"),
        "{result}"
    );
}

// ---- watch

impl Env {
    /// `watch` as a second process, its output in files.
    fn watch(&self, args: &[&str]) -> Background {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let (out, err) = (
            self.root.join(format!("watch-{n}.out")),
            self.root.join(format!("watch-{n}.err")),
        );
        let args: Vec<&str> = ["watch"].iter().chain(args).copied().collect();
        let child = self
            .factory_command(&self.repo, &args)
            // As the control room's session starts it.
            .env("CLAUDECODE", "1")
            .stdout(File::create(&out).unwrap())
            .stderr(File::create(&err).unwrap())
            .spawn()
            .unwrap();
        Background {
            child: common::Spawned(child),
            out,
            err,
        }
    }
}

impl Background {
    fn wait_out(&self, expected: &str) -> String {
        wait_for(&format!("{expected:?} in the output"), || {
            let text = fs::read_to_string(&self.out).unwrap();
            text.contains(expected).then_some(text)
        })
    }
}

/// The calls an agent's watch leads to, over a whole run: it waits for a run nobody drove yet,
/// ends at the questions, passes what was put off, and says when nobody drives and how it ended.
#[test]
fn until_waiting_exits_for_what_needs_a_person_and_says_nothing_before() {
    let env = Env::new("watch-agent");
    let none = env.run(&["watch", "--until-waiting"]);
    assert_eq!(none.code, 2);
    assert!(none.stderr.contains("no unfinished run"), "{}", none.stderr);

    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [
            asks(json!([{ "question": "Which stores?", "suggested": "Dutch stores" }, "Which tax?"])),
            done("tickets written")
        ],
    }));
    let run = env.start(&[]);
    let mut watch = env.watch(&["--until-waiting"]);
    sleep(Duration::from_millis(1500));
    assert!(
        watch.child.try_wait().unwrap().is_none(),
        "a run never driven is waited for"
    );
    assert_eq!(fs::read_to_string(&watch.out).unwrap(), "");

    let driver = env.spawn("drive", &run, &[]);
    let waiting = watch.wait();
    assert_eq!(waiting.code, 0, "{}", waiting.stderr);
    assert_eq!(waiting.stderr, "");
    let (one, two) = (format!("{run}.1"), format!("{run}.2"));
    assert!(
        waiting.stdout.starts_with(&format!(
            "run {run}: waiting\n{one}  question of ticket, round 1\n  Which stores?\n  suggested: \
             Dutch stores\n"
        )),
        "{}",
        waiting.stdout
    );
    // The call to make, ready to use: ids and nothing a model could get wrong.
    let call: Value = waiting
        .stdout
        .lines()
        .find(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .unwrap();
    let asked: Vec<&str> = call["questions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| q["question"].as_str().unwrap())
        .collect();
    assert_eq!(asked, [&one, &two]);

    // What is put off is passed over, what is not is reported.
    let rest = env.run(&["watch", &run, "--until-waiting", "--skip", &one]);
    assert_eq!(rest.code, 0);
    assert!(!rest.stdout.contains("Which stores?"), "{}", rest.stdout);
    let mut patient = env.watch(&[&run, "--until-waiting", "--skip", &one, &two]);
    sleep(Duration::from_millis(1500));
    assert!(patient.child.try_wait().unwrap().is_none());
    driver.kill();
    let gone = patient.wait();
    assert_eq!(gone.code, 0, "{}", gone.stdout);
    for expected in [
        format!("`factory run resume {run}` in a terminal"),
        format!("`factory watch {run} --until-waiting --skip {one} {two}`"),
    ] {
        assert!(
            gone.stdout.contains(&expected),
            "{expected}\n{}",
            gone.stdout
        );
    }

    env.answer(&one, "Dutch stores", None);
    env.answer(&two, "21%", None);
    let resumed = env.spawn("resume", &run, &[]);
    let gate = env.wait_item(&run, "gate", "ticket");
    let watch = env.watch(&[&run, "--until-waiting"]).wait();
    assert_eq!(watch.code, 0);
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    let ended = env.watch(&[&run, "--until-waiting"]).wait();
    assert_eq!(ended.code, 0, "{}", ended.stdout);
    assert!(
        ended.stdout.starts_with(&format!("run {run}: done")),
        "{}",
        ended.stdout
    );
    assert_eq!(resumed.wait().code, 0);
}

#[test]
fn until_waiting_tells_a_failed_run_and_puts_what_waits_first() {
    let env = Env::new("watch-failed");
    let bad = json!({ "exit": 1 });
    env.plays(json!({ "choice:start": choice("ticket"), "ticket": [bad] }));
    let run = env.start(&[]);
    assert_eq!(env.drive("drive", &run, &["--no-wait"]).code, 4);
    let other = asked(&env, json!(["Which stores?"]));
    let both = env.run(&["watch", "--until-waiting"]);
    assert_eq!(both.code, 0, "{}", both.stdout);
    for id in [&run, &other] {
        assert!(
            both.stdout.contains(&format!("{id}.1  ")),
            "{}",
            both.stdout
        );
    }
    env.answer(&format!("{run}.1"), "stop", None);
    assert_eq!(env.drive("resume", &run, &[]).code, 1);
    let failed = env.run(&["watch", &run, "--until-waiting"]);
    assert_eq!(failed.code, 0, "{}", failed.stdout);
    assert!(failed.stdout.contains("failure: "), "{}", failed.stdout);
    assert!(failed.stdout.contains("result.md"), "{}", failed.stdout);
    // A run that was over before the watch is none of the runs here.
    let left = env.run(&["watch", "--until-waiting"]);
    assert_eq!(left.code, 0);
    // With the colon: a run started in the same second is named like it, with `-2` after.
    assert!(
        !left.stdout.contains(&format!("run {run}: ")),
        "{}",
        left.stdout
    );
}

#[test]
fn watch_for_a_person_follows_a_run_to_its_end() {
    let env = Env::new("watch-person");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [asks(json!(["Which \u{1b}]52;c;x\u{7} stores?"])), done("tickets written")],
    }));
    let run = env.start(&[]);
    let watch = env.watch(&[&run]);
    watch.wait_out(&format!("run {run}: created, no driver is running"));
    let driver = env.spawn("drive", &run, &[]);
    let text = watch.wait_out(&format!(
        "answer with: factory run answer {run}.1 \"<answer>\"\n"
    ));
    assert!(text.contains("stage-started ticket round 1"), "{text}");
    // A worker's words can't drive the person's terminal, and a file is no terminal to ring at.
    assert!(!text.contains(['\u{1b}', '\u{7}']), "{text:?}");

    // An append seen half way breaks nothing, and its line is shown once it is whole.
    let log = env.run_dir(&run).join("events.jsonl");
    let whole = fs::read(&log).unwrap();
    let mut torn = whole.clone();
    torn.extend(b"{\"at\":\"t\",\"type\":\"start-all\xc3");
    fs::write(&log, torn).unwrap();
    sleep(Duration::from_millis(1500));
    fs::write(&log, &whole).unwrap();

    env.answer(&format!("{run}.1"), "all", None);
    let gate = env.wait_item(&run, "gate", "ticket");
    let id = gate["id"].as_str().unwrap();
    watch.wait_out(&format!(
        "answer with: factory run answer {id} <approved|revise> [notes]\n"
    ));
    env.answer(id, "approved", None);
    assert_eq!(driver.wait().code, 0);
    let ended = watch.wait();
    assert_eq!(ended.code, 0, "{}", ended.stderr);
    assert_eq!(
        ended.stdout.matches(" stage-started ticket ").count(),
        2,
        "each event once:\n{}",
        ended.stdout
    );
    assert!(ended.stdout.contains(" run-done\n"), "{}", ended.stdout);
    let after = env.run(&["watch", &run]);
    assert_eq!(after.code, 0);
    assert!(after.stdout.starts_with(&format!("run {run}: done")));
}

/// The list beside a run: what waits, what ended, and nothing written to a pipe but text.
#[test]
fn flow_shows_where_a_run_is_and_changes_nothing() {
    let env = Env::new("flow");
    let none = env.run(&["flow"]);
    assert_eq!(none.code, 2);
    assert!(none.stderr.contains("--factory"), "{}", none.stderr);
    let stages = env.ok(&["flow", "--factory", env.factory.to_str().unwrap()]);
    assert!(stages.contains("· ticket"), "{stages}");

    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [asks(json!(["Which \u{1b}]52;c;x\u{7} stores?"])), done("tickets written")],
    }));
    let run = env.start(&[]);
    let created = env.ok(&["flow", &run]);
    assert!(created.contains("no driver is running"), "{created}");

    let driver = env.spawn("drive", &run, &[]);
    env.wait_item(&run, "question", "ticket");
    let before = fs::read(env.run_dir(&run).join("events.jsonl")).unwrap();
    let asked = env.ok(&["flow"]);
    assert!(asked.contains("? ticket"), "{asked}");
    assert!(asked.contains("needs you: a question"), "{asked}");
    assert!(
        asked.contains(&format!("factory run answer {run}.1 ")),
        "{asked}"
    );
    assert!(!asked.contains(['\u{1b}', '\u{7}']), "{asked:?}");
    let after = fs::read(env.run_dir(&run).join("events.jsonl")).unwrap();
    assert_eq!(before, after);

    env.answer(&format!("{run}.1"), "all", None);
    let gate = env.wait_item(&run, "gate", "ticket");
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    assert_eq!(driver.wait().code, 0);
    let done = env.ok(&["flow", &run]);
    assert!(done.contains("✓ ticket"), "{done}");
    assert!(done.contains("   done   "), "{done}");
    let timeline = env.ok(&["flow", &run, "--timeline"]);
    assert!(timeline.contains('▏'), "{timeline}");
}

#[test]
fn watch_without_a_run_picks_up_new_ones() {
    let env = Env::new("watch-all");
    let watch = env.watch(&[]);
    watch.wait_out("no unfinished run yet");
    let run = asked(&env, json!(["Which stores?"]));
    let text = watch.wait_out(&format!("factory run answer {run}.1 "));
    assert!(text.contains(&format!("[{run}] ")), "{text}");
}

/// On a terminal, which `script` gives, something new rings the bell and shows a notification;
/// the worker's words reach the program as they are, as one argument.
#[test]
fn on_a_terminal_a_new_question_rings_and_notifies() {
    let mac = cfg!(target_os = "macos");
    let env = Env::new("watch-bell");
    let question = "`touch pwned` $(touch pwned) \"; touch pwned";
    env.plays(json!({
        "choice:start": choice("ticket"), "ticket": [asks(json!([question]))],
    }));
    let notified = env.root.join("notified");
    let program = env.bin.join(if mac { "osascript" } else { "notify-send" });
    let write = |text: &str| {
        use std::os::unix::fs::PermissionsExt;
        fs::write(&program, text).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    };
    write(&format!(
        "#!/bin/sh\nfor last; do :; done\nprintf '%s\\n' \"$last\" >> '{}'\necho noise; exit 1\n",
        notified.display()
    ));
    let run = env.start(&[]);
    let out = env.root.join("terminal.out");
    let factory = env!("CARGO_BIN_EXE_factory");
    let mut command = env.command("script", &env.repo);
    if mac {
        command.args(["-q", "/dev/null", factory, "watch", &run]);
    } else {
        command.args(["-qfec", &format!("{factory} watch {run}"), "/dev/null"]);
    }
    let child = command
        .stdin(Stdio::piped())
        .stdout(File::create(&out).unwrap())
        .stderr(Stdio::null())
        .spawn();
    let Ok(child) = child else {
        eprintln!("skipped: no `script` here to give a terminal");
        return;
    };
    let _watch = common::Spawned(child);
    let screen = || fs::read_to_string(&out).unwrap_or_default();
    wait_for("the first look", || {
        screen().contains("created").then_some(())
    });
    assert!(!screen().contains('\u{7}'));
    assert_eq!(env.drive("drive", &run, &["--no-wait"]).code, 4);
    wait_for("the bell", || screen().contains('\u{7}').then_some(()));
    let text = wait_for("the notification", || {
        fs::read_to_string(&notified)
            .ok()
            .filter(|t| t.ends_with('\n'))
    });
    assert_eq!(text, format!("run {run} waits for you: {question}\n"));
    assert!(!screen().contains("noise"), "{}", screen());
    assert!(!env.repo.join("pwned").exists());
}

// ---- the size of a ticket (profile §16)

/// The factory copy with at most two examples a ticket, and the check on its `ticket` stage.
fn limit_tickets(env: &Env) {
    let yaml = env.factory.join("factory.yaml");
    let mut text = fs::read_to_string(&yaml).unwrap();
    for (after, added) in [
        (
            "x-version: \"2.0.0\"\n",
            "x-tickets: { files: \"docs/tickets/*.md\", maxExamples: 2 }\n",
        ),
        (
            "      x-questions: true\n",
            "      x-check: { checks: [{ tickets: sized }] }\n",
        ),
    ] {
        assert_eq!(text.matches(after).count(), 1);
        text = text.replace(after, &format!("{after}{added}"));
    }
    fs::write(&yaml, text).unwrap();
}

fn ticket(examples: usize) -> String {
    format!(
        "# Prices\n\n**Examples**\n{}",
        "- **One.** Given.\n".repeat(examples)
    )
}

#[test]
fn start_with_a_ticket_key_refuses_an_input_without_examples_or_with_too_many() {
    let env = Env::new("tickets-start");
    limit_tickets(&env);
    let factory = env.factory.to_str().unwrap();
    let start = |input: &str, extra: &[&str]| {
        let mut args = vec!["run", "start", factory, "--idea", input];
        args.extend_from_slice(extra);
        env.run(&args)
    };
    for (examples, said) in [
        (3, "ticket PRICE-1: 3 examples, at most 2: split it"),
        (0, "ticket PRICE-1: 0 examples, at least 1 and at most 2: "),
    ] {
        let refused = start(&ticket(examples), &["--ticket", "PRICE-1"]);
        assert_eq!(refused.code, 1, "{}", refused.stderr);
        assert!(refused.stderr.contains(said), "{}", refused.stderr);
        assert_eq!(refused.stdout, "");
    }
    assert!(!env.repo.join(".factory/runs").exists());

    let fits = start(&ticket(2), &["--ticket", "PRICE-1"]);
    assert_eq!(fits.code, 0, "{}", fits.stderr);
    // Without a key the input is an idea, not a ticket.
    let idea = start(&ticket(3), &[]);
    assert_eq!(idea.code, 0, "{}", idea.stderr);
}

#[test]
fn the_tickets_a_run_adds_or_changes_are_counted_and_no_others() {
    let env = Env::new("tickets-check");
    limit_tickets(&env);
    let big = ticket(3);
    env.commit_files(&[
        ("docs/tickets/untouched.md", &big),
        ("docs/tickets/deleted.md", &big),
        ("docs/tickets/changed.md", &ticket(1)),
        (
            "docs/tickets/moved.md",
            &format!("{}{}", ticket(3), "Text.\n".repeat(20)),
        ),
    ]);
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [
            {
                "write": {
                    "docs/tickets/new.md": big,
                    "docs/tickets/naïve plan.md": big,
                    "docs/tickets/changed.md": big,
                    "docs/tickets/deleted.md": null,
                    "docs/notes.md": big,
                },
                "shell": "git mv docs/tickets/moved.md docs/tickets/renamed.md",
            },
            { "write": {
                "docs/tickets/new.md": ticket(2),
                "docs/tickets/naïve plan.md": ticket(1),
                "docs/tickets/changed.md": ticket(2),
                "docs/tickets/renamed.md": null,
            } },
        ],
    }));
    let run = env.start(&[]);
    let drove = env.drive("drive", &run, &["--no-wait"]);
    assert_eq!(drove.code, 4, "{}\n{}", drove.stdout, drove.stderr);
    env.wait_item(&run, "gate", "ticket");

    let checked = env.of(&run, "checks-evaluated");
    let details: Vec<&str> = checked
        .iter()
        .map(|e| e["results"][0]["detail"].as_str().unwrap())
        .collect();
    assert_eq!(details.len(), 2);
    let mut lines: Vec<&str> = details[0].lines().collect();
    lines.sort();
    assert_eq!(
        lines,
        ["changed", "naïve plan", "new", "renamed"]
            .map(|name| format!("docs/tickets/{name}.md: 3 examples, at most 2: split it"))
    );
    assert_eq!(details[1], "");
    let second = env.calls("ticket")[1]["input"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(second.contains(details[0]), "{second}");
}

// ---- run again

/// Every file under `dir` with its bytes.
fn files_in(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.append(&mut files_in(&path));
        } else {
            let bytes = fs::read(&path).unwrap();
            found.insert(path, bytes);
        }
    }
    found
}

/// Everything of a run that a rerun must leave as it is.
#[derive(PartialEq, Debug)]
struct Untouched {
    files: std::collections::BTreeMap<PathBuf, Vec<u8>>,
    refs: String,
}

impl Env {
    fn untouched(&self, run: &str) -> Untouched {
        let refs = self.git(&["for-each-ref", "--format=%(objectname) %(refname)"]);
        Untouched {
            files: files_in(&self.run_dir(run)),
            refs: refs.lines().filter(|l| l.contains(run)).collect(),
        }
    }

    /// `run again` and the id of the run it made.
    fn again(&self, run: &str, stage: &str, extra: &[&str]) -> (Output, String) {
        let mut args = vec![stage];
        args.extend_from_slice(extra);
        let output = self.drive("again", run, &args);
        let id = output.stdout.lines().next().unwrap_or_default().to_string();
        (output, id)
    }

    /// Refused with exit 2, and no run, branch or review was made.
    fn again_refused(&self, run: &str, stage: &str, extra: &[&str]) -> String {
        let there = || {
            let runs = fs::read_dir(self.repo.join(".factory/runs")).unwrap();
            let mut runs: Vec<_> = runs.map(|run| run.unwrap().file_name()).collect();
            runs.sort();
            (
                runs,
                self.git(&["for-each-ref"]),
                self.git(&["worktree", "list"]),
            )
        };
        let before = there();
        let (output, _) = self.again(run, stage, extra);
        assert_eq!(output.code, 2, "{}\n{}", output.stdout, output.stderr);
        assert_eq!(output.stdout, "");
        assert_eq!(there(), before);
        output.stderr
    }

    /// The input of a stage's start, with `run`'s id in place of the own one.
    fn input_as(&self, own: &str, run: &str, start: &str) -> String {
        let file = self
            .run_dir(own)
            .join("workers")
            .join(start)
            .join("input.md");
        fs::read_to_string(file).unwrap().replace(own, run)
    }

    /// The stages that started in the run itself, not in the one it began with.
    fn started_here(&self, run: &str) -> Vec<String> {
        let events = self.events(run);
        let from = events.iter().rposition(|e| e["type"] == "again").unwrap();
        events[from..]
            .iter()
            .filter(|e| e["type"] == "stage-started")
            .map(|e| format!("{}-{}", e["stage"].as_str().unwrap(), e["round"]))
            .collect()
    }
}

fn note(id: &str) -> Value {
    json!({ "type": "comment", "comment": { "id": id, "kind": "note", "body": format!("From {id}.") } })
}

/// A delivery whose first build fails its check, and where four stages write to the review.
fn delivered(env: &Env) -> String {
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [
            { "write": { "src/Price.kt": "fun price() = 1\n", "status.txt": "fail\n" }, "orf": [note("b-1")] },
            { "write": { "src/Price.kt": "fun price() = 2\n", "status.txt": "ok\n" }, "orf": [note("b-2")] },
        ],
        "risk": risk(0.8),
        "qa-run": [{ "orf": [note("q-1")] }],
        "review-full": [{ "orf": [note("r-1")] }],
    }));
    let run = env.start(&["--ticket", "PRICE-7"]);
    let drove = deliver_to_the_end(env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    run
}

#[test]
fn a_stage_done_again_begins_as_it_did_and_is_all_that_runs() {
    let env = Env::new("again");
    let origin = env.origin();
    let run = delivered(&env);
    let before = env.untouched(&run);
    let remote = env.git_in(&origin, &["for-each-ref"]);
    let (gh, reviewed) = (env.gh_calls().len(), env.calls("review-full").len());
    env.plays(json!({
        "qa-run": [{ "orf": [
            note("q-new"),
            { "type": "comment", "comment": { "id": "q-bug", "kind": "issue", "blocking": true, "body": "No." } },
            { "type": "status", "comment": "q-bug", "status": "resolved" },
        ] }],
    }));

    let (output, id) = env.again(&run, "qa-run", &[]);
    assert_eq!(output.code, 0, "{}\n{}", output.stdout, output.stderr);
    assert_ne!(id, run);

    // The factory is the same, so the worker is told the same.
    assert_eq!(
        env.input_as(&id, &run, "qa-run-1"),
        env.input_as(&run, &run, "qa-run-1")
    );
    // The review as of then: what the builder and the risk worker wrote, not qa or the reviewer.
    let (old, new) = (env.review(&run), env.review(&id));
    let ids = |log: &[Value]| -> Vec<String> {
        log.iter()
            .filter_map(|e| e["comment"]["id"].as_str().map(str::to_string))
            .collect()
    };
    assert_eq!(ids(&old), ["b-1", "b-2", "c-cache", "q-1", "r-1"]);
    assert_eq!(ids(&new), ["b-1", "b-2", "c-cache", "q-new", "q-bug"]);
    let then = old
        .iter()
        .position(|e| e["comment"]["id"] == "q-1")
        .unwrap();
    assert_eq!(new[..then], old[..then]);

    // That stage alone, no gate, no edge, nothing published.
    assert_eq!(env.started_here(&id), ["qa-run-1"]);
    assert_eq!(env.calls("review-full").len(), reviewed);
    assert!(env.calls("choice:qa-run").is_empty());
    assert!(env.of(&id, "item-opened").is_empty());
    assert_eq!(env.git_in(&origin, &["for-each-ref"]), remote);
    assert_eq!(env.gh_calls().len(), gh);
    assert_eq!(env.untouched(&run), before);
    // It changed nothing, so its branch went with the worktree; its review stays to be read.
    assert!(
        env.git(&["branch", "--list", &format!("factory/{id}")])
            .is_empty()
    );
    assert!(!env.run_dir(&id).join("worktree").exists());

    // The two next to each other.
    let result = fs::read_to_string(env.run_dir(&id).join("result.md")).unwrap();
    for row in [
        format!("# `qa-run`, round 1 of run {run}, again\n"),
        format!("| Run | {run} | {id} |\n"),
        "| Factory | flock-factory 2.0.0 | flock-factory 2.0.0 |\n".into(),
        "| Outcome | passed | passed |\n".into(),
        "| Cost (USD) | 0.01 | 0.01 |\n".into(),
        "| Turns | 1 | 1 |\n".into(),
        "| Denied tool calls | 0 | 0 |\n".into(),
        "| Checks | 1 passed, 0 failed | 1 passed, 0 failed |\n".into(),
        "| Findings raised | 1, 0 blocking | 2, 1 blocking |\n".into(),
        format!(
            "| Input | {} | {} |\n",
            env.run_dir(&run)
                .join("workers/qa-run-1/input.md")
                .display(),
            env.run_dir(&id).join("workers/qa-run-1/input.md").display()
        ),
    ] {
        assert!(result.contains(&row), "{row}\n{result}");
        assert!(output.stdout.contains(&row), "{row}\n{}", output.stdout);
    }
    // Its own cost, not the whole of the other run's.
    assert!(result.contains("\nCost: 0.01 USD, 1 turn\n"), "{result}");

    // Recognisable, and nobody goes on with it.
    assert_eq!(
        env.state(&id)["again"],
        json!({ "run": run, "stage": "qa-run", "round": 1, "head": env.state(&run)["head"] })
    );
    let status = env.ok(&["run", "status", &id]);
    assert!(
        status.contains(&format!("  rerun of {run}: qa-run, round 1\n")),
        "{status}"
    );
    assert!(!status.contains("stage-started build"), "{status}");
    for command in ["drive", "resume", "publish"] {
        let refused = env.run(&["run", command, &id]);
        assert_ne!(refused.code, 0, "{command}");
        assert!(
            refused.stderr.contains(&format!("is a rerun of {run}"))
                && refused
                    .stderr
                    .contains(&format!("factory run again {run} qa-run --round 1")),
            "{command}: {}",
            refused.stderr
        );
    }
    assert_eq!(env.git_in(&origin, &["for-each-ref"]), remote);
    // Who names no run means the one that delivered.
    let last = env.ok(&["run", "status"]);
    assert!(last.starts_with(&format!("run {run}: done\n")), "{last}");
}

#[test]
fn a_round_done_again_has_the_code_and_the_failed_check_of_its_start() {
    let env = Env::new("again-round");
    let run = delivered(&env);
    let before = env.untouched(&run);
    let commits = env.git(&["rev-list", "--reverse", &format!("main..factory/{run}")]);
    let first = commits.lines().next().unwrap();
    env.plays(json!({ "build": [{
        "shell": "cat src/Price.kt status.txt",
        "write": { "src/New.kt": "fun new() = 1\n" },
    }] }));

    // The last round: at the first commit, with what sent the run back.
    let (output, id) = env.again(&run, "build", &[]);
    assert_eq!(output.code, 0, "{}\n{}", output.stdout, output.stderr);
    let input = env.input_as(&id, &run, "build-2");
    assert!(input.contains("status is fail"), "{input}");
    assert_eq!(input, env.input_as(&run, &run, "build-2"));
    let seen = &env.calls("shell:build")[0]["stdout"];
    assert_eq!(seen, "fun price() = 1\nfail\n");
    assert_eq!(env.state(&id)["again"]["head"], first);
    // Its work is on its own branch, on top of that commit.
    let branch = format!("factory/{id}");
    assert_eq!(env.git(&["rev-parse", &format!("{branch}^")]).trim(), first);
    assert_eq!(
        env.git(&["diff", "--name-only", first, &branch]).trim(),
        "src/New.kt"
    );
    assert_eq!(env.started_here(&id), ["build-2"]);

    // The first round started next to another stage and before any code.
    env.plays(json!({ "build": [{ "shell": "ls" }] }));
    let (output, id) = env.again(&run, "build", &["--round", "1"]);
    assert_eq!(output.code, 0, "{}\n{}", output.stdout, output.stderr);
    assert_eq!(env.calls("shell:build")[1]["stdout"], "README.md\n");
    assert_eq!(env.started_here(&id), ["build-1"]);
    let (old, new) = (
        env.input_as(&run, &run, "build-1"),
        env.input_as(&id, &run, "build-1"),
    );
    assert!(old.contains("acceptance-tests"), "{old}");
    assert_ne!(old, new, "nobody works alongside it now");
    let lines: Vec<&str> = old.lines().collect();
    assert!(new.lines().all(|line| lines.contains(&line)), "{new}");
    assert_eq!(env.untouched(&run), before);

    // A rerun can itself be done again, by the same rules.
    env.plays(json!({}));
    let (output, third) = env.again(&id, "build", &[]);
    assert_eq!(output.code, 0, "{}\n{}", output.stdout, output.stderr);
    assert_eq!(env.input_as(&third, &run, "build-1"), new);
}

#[test]
fn a_stage_done_again_is_judged_by_todays_factory() {
    let env = Env::new("again-check");
    let run = delivered(&env);
    let before = env.untouched(&run);
    let builds = env.calls("build").len();
    let yaml = env.factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    let text = text
        .replace("x-version: \"2.0.0\"", "x-version: \"2.1.0\"")
        .replace(&json!(CHECK).to_string(), "\"echo too slow; exit 1\"")
        .replace("Summarise what changed", "Say in one line what changed");
    fs::write(&yaml, text).unwrap();
    env.plays(json!({}));

    let (output, id) = env.again(&run, "verify-build", &[]);
    assert_eq!(output.code, 1, "{}\n{}", output.stdout, output.stderr);
    let input = env.input_as(&id, &run, "verify-build-2");
    assert!(input.contains("Say in one line what changed"), "{input}");
    // `onFail` is not followed.
    assert_eq!(env.started_here(&id), ["verify-build-2"]);
    assert_eq!(env.calls("build").len(), builds);
    assert!(
        output.stdout.contains(
            "| Factory | flock-factory 2.0.0 | flock-factory 2.1.0 |\n\
         | Outcome | passed | failed: `run: echo too slow; exit 1` failed |\n"
        ),
        "{}",
        output.stdout
    );
    assert!(
        output.stdout.contains(
            "| 1 passed, 0 failed | 0 passed, 1 failed: `run: echo too slow; exit 1` |\n"
        ),
        "{}",
        output.stdout
    );
    assert!(
        env.ok(&["run", "status", &id]).contains("    too slow\n"),
        "the output is in the status"
    );
    assert_eq!(env.untouched(&run), before);
}

#[test]
fn a_stage_done_again_is_told_the_add_ons_of_now() {
    let env = Env::with_addons("again-addons");
    let run = delivered(&env);
    let before = env.untouched(&run);
    env.plays(json!({}));
    let lesson = "factory/stages/qa-run/lesson-01-other-version.md";
    env.commit_files(&[
        (
            lesson,
            &addon("accepted", &format!("run: {run}\n"), "Try another version."),
        ),
        ("docs/later.md", "Written after the run.\n"),
    ]);

    let (output, id) = env.again(&run, "qa-run", &[]);
    assert_eq!(output.code, 0, "{}\n{}", output.stdout, output.stderr);
    let input = env.input_as(&id, &run, "qa-run-1");
    assert!(input.contains("Try another version."), "{input}");
    let old = env.input_as(&run, &run, "qa-run-1");
    assert!(!old.contains("Try another version."), "{old}");
    assert!(env.run_dir(&id).join("addons").join(lesson).is_file());
    // The code is that of then: neither the lesson's file nor anything else came with it.
    assert_eq!(env.state(&id)["again"]["head"], env.state(&run)["head"]);
    assert_eq!(env.untouched(&run), before);

    env.commit_files(&[(lesson, "no header\n")]);
    let refused = env.again_refused(&run, "qa-run", &[]);
    assert!(refused.contains(lesson), "{refused}");
}

#[test]
fn a_stage_done_again_measures_the_code_anew() {
    let env = Env::new("again-analyse");
    env.analysing(
        &[json!({ "id": "coverage", "run": coverage_command(), "tags": ["untested"], "timeout": 60 })],
        REQUIRE,
    );
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [build_play("first", REPORT),
                  build_play("second", &REPORT.replace("ci=\"0\"", "ci=\"1\""))],
        "risk": risk(0.8),
    }));
    let run = env.start(&[]);
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    let before = env.untouched(&run);
    let by_coverage = |run: &str| {
        let log = env.review(run);
        log.iter()
            .filter(|e| e["actor"]["name"] == "coverage")
            .count()
    };
    assert_eq!(by_coverage(&run), 4);

    // What git ignores is not in a rerun's worktree: the report is made anew.
    let report = env.root.join("report.xml");
    fs::write(&report, REPORT).unwrap();
    let yaml = env.factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    let made = format!(
        "mkdir -p reports && cp {} reports/ && {}",
        report.display(),
        coverage_command()
    );
    let text = text.replace(json!(coverage_command()).as_str().unwrap(), &made);
    fs::write(&yaml, text).unwrap();
    let (output, id) = env.again(&run, "risk", &["--round", "1"]);
    assert_eq!(output.code, 1, "{}\n{}", output.stdout, output.stderr);
    assert_eq!(by_coverage(&id), 2, "its own, and none of the old run's");
    assert!(env.started_here(&id).is_empty());
    let same = "failed: the worker did not start: `orf: tag-below untested 0.5` failed";
    assert!(
        output
            .stdout
            .contains(&format!("| Outcome | {same} | {same} |\n"))
            && output
                .stdout
                .contains("| none: no worker started | none: no worker started |\n"),
        "{}",
        output.stdout
    );
    assert_eq!(env.untouched(&run), before);
}

#[test]
fn questions_and_an_interrupt_end_a_stage_done_again() {
    let env = Env::new("again-asks");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [asks(json!(["Which currency?"])), done("tickets written")],
    }));
    let run = env.start(&[]);
    let driver = env.spawn("drive", &run, &[]);
    let question = env.wait_item(&run, "question", "ticket");
    // It has not ended: its session goes on with the answer.
    let refused = env.again_refused(&run, "ticket", &[]);
    assert!(
        refused.contains("`ticket` has not ended round 1"),
        "{refused}"
    );
    env.answer(question["id"].as_str().unwrap(), "Euros", None);
    let gate = env.wait_item(&run, "gate", "ticket");

    // At its gate the stage has ended, though the run goes on.
    env.plays(json!({ "ticket": [asks(json!(["Which currency?", "Which country?"]))] }));
    let (output, id) = env.again(&run, "ticket", &[]);
    assert_eq!(output.code, 1, "{}\n{}", output.stdout, output.stderr);
    assert!(
        output
            .stdout
            .contains("| Outcome | passed, in 2 starts | asked 2 questions |\n"),
        "{}",
        output.stdout
    );
    assert!(env.questions(&id).is_empty());
    assert!(
        env.state(&id)["failure"]
            .as_str()
            .unwrap()
            .contains("Which country?"),
        "{}",
        env.state(&id)["failure"]
    );
    assert_eq!(
        env.input_as(&id, &run, "ticket-1"),
        env.input_as(&run, &run, "ticket-1")
    );
    env.plays(json!({ "ticket": [{ "exit": 143 }] }));
    let (output, id) = env.again(&run, "ticket", &[]);
    assert_eq!(output.code, 3, "{}\n{}", output.stdout, output.stderr);
    assert!(
        output
            .stderr
            .contains(&format!("factory run again {run} ticket --round 1")),
        "{}",
        output.stderr
    );
    assert!(
        env.run(&["run", "resume", &id])
            .stderr
            .contains("is a rerun of")
    );

    // The run it was made from never noticed.
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    assert_eq!(driver.wait().code, 0);
}

#[test]
fn a_stage_that_cannot_be_done_again_is_refused_before_anything_is_made() {
    let env = Env::new("again-refused");
    let run = delivered(&env);
    let says = |why: String, part: &str| assert!(why.contains(part), "{part}\n{why}");
    says(
        env.again_refused("20200101-000000", "build", &[]),
        "no run 20200101-000000",
    );
    says(
        env.again_refused(&run, "nowhere", &[]),
        "no stage `nowhere` started",
    );
    // A stage of the factory that this run went past.
    says(
        env.again_refused(&run, "review-light", &[]),
        "no stage `review-light` started",
    );
    says(
        env.again_refused(&run, "build", &["--round", "3"]),
        "never started in round 3",
    );

    let yaml = env.factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    let renamed = text.replace("qa-run", "qa-check");
    fs::write(
        &yaml,
        renamed.replace("stages/qa-check.md", "stages/qa-run.md"),
    )
    .unwrap();
    says(
        env.again_refused(&run, "qa-run", &[]),
        "flock-factory 2.0.0 has no stage `qa-run`",
    );
    fs::write(&yaml, text).unwrap();

    let inside = env
        .factory_command(&env.repo, &["run", "again", &run, "build"])
        .env("CLAUDECODE", "1")
        .output()
        .unwrap();
    assert_eq!(inside.status.code(), Some(2));
    says(
        String::from_utf8(inside.stderr).unwrap(),
        "CLAUDECODE is set",
    );
    // Without a stand-in it needs a sync, as every run does.
    let unsynced = env.run(&["run", "again", &run, "build"]);
    assert_eq!(unsynced.code, 2);
    says(unsynced.stderr, "never synced");
    assert_eq!(
        fs::read_dir(env.repo.join(".factory/runs"))
            .unwrap()
            .count(),
        1
    );

    let review = format!("refs/orf/{run}");
    let log = env.git(&["rev-parse", &review]);
    env.git(&["update-ref", "-d", &review]);
    says(env.again_refused(&run, "build", &[]), "review of run");
    env.git(&["update-ref", &review, log.trim()]);

    env.git(&["branch", "-q", "-D", &format!("factory/{run}")]);
    env.git(&["reflog", "expire", "--expire=now", "--all"]);
    env.git(&["gc", "-q", "--prune=now"]);
    says(
        env.again_refused(&run, "qa-run", &[]),
        "is gone from the repository",
    );
}

/// A build daemon goes out of its process group, and must not outlive its check: it would go on
/// writing in the next stage's worktree.
#[test]
fn what_a_confined_check_leaves_running_ends_with_it() {
    if !can_confine("what_a_confined_check_leaves_running_ends_with_it") {
        return;
    }
    let env = Env::confined("daemon");
    let beat = env.shared().join("beat");
    let daemon = format!(
        "perl -MPOSIX -e 'fork and exit; POSIX::setsid(); open(STDOUT, \">/dev/null\"); open(STDERR, \">/dev/null\"); while (1) {{ open(F, \">>{0}\"); print F \"x\"; close F; select(undef, undef, undef, 0.05) }}'\nsleep 0.5\ntest -s {0}",
        beat.display()
    );
    fs::write(
        env.shared().join("check.sh"),
        format!("{daemon} || exit 1\n{CHECK}\n"),
    )
    .unwrap();
    env.plays(deliver_plays());
    let run = env.start_confined(confining());
    let drove = deliver_to_the_end(&env, &run);
    assert_eq!(drove.code, 0, "{}\n{}", drove.stdout, drove.stderr);
    let size = || fs::metadata(&beat).unwrap().len();
    let ended = size();
    sleep(Duration::from_millis(400));
    assert_eq!(size(), ended, "the daemon still runs");
}
