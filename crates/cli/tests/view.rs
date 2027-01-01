//! `factory view`: a run's review page while it runs and after it ended, with the scripted
//! worker program `factory-test-worker` as in `run.rs`.

mod common;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const DEADLINE: Duration = Duration::from_secs(60);

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

/// A product repository with one commit and a copy of the fixture factory beside it whose
/// check passes when the worker wrote `ok` into `status.txt`.
struct Env {
    root: PathBuf,
    repo: PathBuf,
    factory: PathBuf,
    script: PathBuf,
    bin: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        common::clean_up(&self.root);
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

impl Env {
    fn new(name: &str) -> Env {
        let root = common::temp_root("factory-view", name);
        let env = Env {
            repo: root.join("product"),
            factory: root.join("factory"),
            script: root.join("script.json"),
            bin: root.join("bin"),
            root,
        };
        fs::create_dir_all(&env.bin).unwrap();
        std::os::unix::fs::symlink(
            env!("CARGO_BIN_EXE_factory-test-worker"),
            env.bin.join("gh"),
        )
        .unwrap();
        copy_tree(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../profile/spec/open-factory-profile/examples/flock-factory"),
            &env.factory,
        );
        let yaml = env.factory.join("factory.yaml");
        let text = fs::read_to_string(&yaml).unwrap();
        let original = r#"checks: [{ run: "./gradlew check", timeout: 1800 }]"#;
        assert!(text.contains(original));
        let check = json!("grep -qx ok status.txt");
        fs::write(
            &yaml,
            text.replace(
                original,
                &format!("checks: [{{ run: {check}, timeout: 1800 }}]"),
            ),
        )
        .unwrap();
        fs::create_dir_all(&env.repo).unwrap();
        env.git(&["init", "-q", "-b", "main"]);
        env.git(&["config", "user.name", "Product Owner"]);
        env.git(&["config", "user.email", "owner@example.com"]);
        fs::write(env.repo.join("README.md"), "A price service.\n").unwrap();
        env.git(&["add", "."]);
        env.git(&["commit", "-q", "-m", "first"]);
        env
    }

    /// Nothing may depend on this machine's git settings or `gh`, nor on the tests' own
    /// Claude Code session.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        let mut dirs = vec![self.bin.clone()];
        dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        command
            .current_dir(&self.repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .env("FACTORY_TEST_WORKER_SCRIPT", &self.script)
            .env("FACTORY_TEST_GH_LOG", self.root.join("gh.jsonl"))
            // Nor wait for this machine's real checks.
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("PATH", std::env::join_paths(dirs).unwrap())
            .env_remove("CLAUDECODE")
            .stdin(Stdio::null());
        command
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.command("git").args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn plays(&self, plays: Value) {
        let script = json!({
            "factory": env!("CARGO_BIN_EXE_factory"),
            "calls": self.root.join("calls.jsonl"),
            "plays": plays,
        });
        fs::write(&self.script, script.to_string()).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        let output = self
            .command(env!("CARGO_BIN_EXE_factory"))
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
        let output = self.run(args);
        assert_eq!(output.code, 0, "{args:?}: {}", output.stderr);
        output.stdout
    }

    fn start(&self) -> String {
        let factory = self.factory.to_str().unwrap();
        self.ok(&["run", "start", factory, "--idea", "Add a price endpoint."])
            .trim()
            .to_string()
    }

    /// `drive` as a second process, as in its own terminal.
    fn spawn_drive(&self, run: &str) -> common::Spawned {
        let child = self
            .command(env!("CARGO_BIN_EXE_factory"))
            .args(["run", "drive", run, "--launcher"])
            .arg(env!("CARGO_BIN_EXE_factory-test-worker"))
            .stdout(File::create(self.root.join("drive.out")).unwrap())
            .stderr(File::create(self.root.join("drive.err")).unwrap())
            .spawn()
            .unwrap();
        common::Spawned(child)
    }

    /// The id of the one open gate of `stage`, once there is one.
    fn wait_gate(&self, run: &str, stage: &str) -> String {
        let start = Instant::now();
        loop {
            let text = self.ok(&["run", "questions", run, "--json"]);
            let open: Vec<Value> = serde_json::from_str(&text).unwrap();
            if let [item] = open.as_slice()
                && item["kind"] == "gate"
                && item["stage"] == stage
            {
                return item["id"].as_str().unwrap().to_string();
            }
            assert!(start.elapsed() < DEADLINE, "timed out waiting for {stage}");
            sleep(Duration::from_millis(20));
        }
    }

    fn state(&self, run: &str) -> Value {
        let path = self.repo.join(".factory/runs").join(run).join("run.json");
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    fn page(&self, args: &[&str]) -> String {
        let out = self.root.join("page.html");
        let _ = fs::remove_file(&out);
        let mut all = vec!["view"];
        all.extend_from_slice(args);
        all.extend(["--out", out.to_str().unwrap()]);
        let output = self.run(&all);
        assert_eq!(output.code, 0, "{}", output.stderr);
        assert_eq!(output.stdout, "");
        fs::read_to_string(out).unwrap()
    }
}

fn wait_exit(mut driver: common::Spawned) -> i32 {
    let start = Instant::now();
    loop {
        if let Some(status) = driver.try_wait().unwrap() {
            return status.code().unwrap();
        }
        assert!(start.elapsed() < DEADLINE, "the driver did not end");
        sleep(Duration::from_millis(20));
    }
}

fn choice(stage: &str) -> Value {
    json!([{ "result": { "structured_output": { "choice": stage } } }])
}

#[test]
fn view_shows_the_run_while_it_runs_and_after_it_ended() {
    let env = Env::new("deliver");
    env.plays(json!({
        "choice:start": choice("prepare"),
        "build": [{ "write": { "src/Price.kt": "fun price() = 1\n", "status.txt": "ok\n" } }],
        "risk": [{ "orf": [
            { "type": "tag", "target": "diff", "tag": { "id": "risk", "by": "risk@1.0.0", "value": 0.8,
                                                         "reason": "A <new> endpoint." } },
            { "type": "comment", "comment": { "id": "c-cache", "kind": "note", "body": "Consider a cache." } }
        ] }],
    }));
    let run = env.start();
    let base = env.git(&["rev-parse", "HEAD"]).trim().to_string();
    let driver = env.spawn_drive(&run);
    let gate = env.wait_gate(&run, "merge");

    // Running: the run is named, or found as the only unfinished one.
    let running = env.page(&[&run]);
    assert_eq!(running, env.page(&[]));
    let head = env.state(&run)["head"].as_str().unwrap().to_string();
    for text in [
        format!("<dd>{base}</dd>"),
        format!("<dd>{head}</dd>"),
        format!("<dd>{run}</dd>"),
        "src/Price.kt".into(),
        "fun price() = 1".into(),
        "status.txt".into(),
        "A &lt;new&gt; endpoint.".into(),
        "Consider a cache.".into(),
        "class=\"hunk\"".into(),
    ] {
        assert!(running.contains(&text), "{text} not on the page");
    }

    env.ok(&["run", "answer", &gate, "merge"]);
    assert_eq!(wait_exit(driver), 0);
    assert_eq!(env.state(&run)["status"], "done");
    assert!(
        !env.repo
            .join(".factory/runs")
            .join(&run)
            .join("worktree")
            .exists()
    );

    // Ended: the worktree is gone, the page is the same change; the last run is the default.
    let ended = env.page(&[]);
    assert_eq!(ended, env.page(&[&run]));
    assert!(ended.contains("fun price() = 1") && ended.contains("Consider a cache."));
    assert_eq!(
        ended.matches("class=\"hunk\"").count(),
        running.matches("class=\"hunk\"").count()
    );
}

#[test]
fn view_of_a_run_whose_empty_branch_and_review_were_removed_has_no_view() {
    let env = Env::new("tickets");
    env.plays(json!({ "choice:start": choice("ticket") }));
    let run = env.start();
    let driver = env.spawn_drive(&run);
    let gate = env.wait_gate(&run, "ticket");
    env.ok(&["run", "answer", &gate, "approved"]);
    assert_eq!(wait_exit(driver), 0);

    let out = env.root.join("page.html");
    let output = env.run(&["view", &run, "--out", out.to_str().unwrap()]);
    assert_eq!(output.code, 3, "{}", output.stderr);
    assert!(
        output.stderr.contains("no `diff` event"),
        "{}",
        output.stderr
    );
    assert!(!out.exists());
}

#[test]
fn view_without_a_run_or_with_an_unknown_one_exits_2() {
    let env = Env::new("none");
    let output = env.run(&["view", "--out", "-"]);
    assert_eq!(output.code, 2);
    assert!(output.stderr.contains("no run yet"), "{}", output.stderr);
    assert_eq!(env.run(&["view", "20990101-000000", "--out", "-"]).code, 2);
}
