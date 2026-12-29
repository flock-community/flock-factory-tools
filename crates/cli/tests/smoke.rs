//! One real run with the real Claude Code: a builder writes a file, a reviewer appends a comment
//! and its review (`x-review`).
//! It costs money, so it is ignored; run it with
//! `cargo test -p factory-cli --test smoke -- --ignored --nocapture`, logged in to Claude Code
//! 2.1.352 and outside a Claude Code session (or with `CLAUDECODE` unset).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

/// What `drive` gets per stage start: haiku needs a few turns and cents.
const MAX_TURNS: &str = "8";
const MAX_BUDGET_USD: &str = "0.5";

struct Smoke {
    repo: PathBuf,
    cache: PathBuf,
}

impl Smoke {
    /// Every variable that would make `factory` think it runs inside a Claude Code tool call
    /// is gone; the machine's git settings (signing, hooks) are too.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_CACHE_HOME", &self.cache)
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("CLAUDE_PID")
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

    fn factory(&self, args: &[&str]) -> String {
        let output = self
            .command(env!("CARGO_BIN_EXE_factory"))
            .args(args)
            .output()
            .unwrap();
        let (stdout, stderr) = (
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        println!("$ factory {}\n{stdout}{stderr}", args.join(" "));
        assert!(output.status.success(), "factory {args:?} failed");
        stdout.into_owned()
    }
}

#[test]
#[ignore = "runs the real Claude Code and spends up to 1 USD"]
fn a_real_two_stage_run_ends_done_with_the_file_and_the_review() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("smoke-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let smoke = Smoke {
        repo: root.join("product"),
        cache: root.join("cache"),
    };
    fs::create_dir_all(&smoke.repo).unwrap();
    // The synced control-room hooks run `factory hook …` before every tool call of every
    // worker; without that command each call is blocked.
    let hook = smoke
        .command(env!("CARGO_BIN_EXE_factory"))
        .args(["hook", "--help"])
        .output()
        .unwrap();
    assert!(
        hook.status.success(),
        "this `factory` has no `hook` command; the control-room hooks would block every worker"
    );

    smoke.git(&["init", "-q", "-b", "main"]);
    smoke.git(&["config", "user.name", "Smoke Test"]);
    smoke.git(&["config", "user.email", "smoke@example.com"]);
    fs::write(smoke.repo.join("README.md"), "A smoke test product.\n").unwrap();
    smoke.git(&["add", "."]);
    smoke.git(&["commit", "-q", "-m", "first"]);

    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/smoke-factory");
    let fixture = fixture.to_str().unwrap();
    smoke.factory(&["sync", fixture]);
    smoke.git(&["add", ".claude"]);
    smoke.git(&["commit", "-q", "-m", "factory sync"]);
    // No factory named: the one `sync` recorded.
    let run = smoke
        .factory(&["run", "start", "--idea", "Say hello."])
        .trim()
        .to_string();
    // `factory review append` in the reviewer is this binary: the launcher puts its directory
    // first on the workers' PATH.
    smoke.factory(&[
        "run",
        "drive",
        &run,
        "--max-turns",
        MAX_TURNS,
        "--max-budget-usd",
        MAX_BUDGET_USD,
        "--worker-timeout",
        "600",
    ]);

    let dir = smoke.repo.join(".factory/runs").join(&run);
    let state: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(state["status"], "done");
    // Where bubblewrap is, the run is confined, and the reviewer's events came through its
    // outbox.
    if state["isolation"]["kind"] == "bwrap" {
        assert!(dir.join("outbox").is_dir());
    }
    let branch = format!("factory/{run}");
    assert_eq!(
        smoke
            .git(&["show", &format!("{branch}:src/hello.txt")])
            .trim(),
        "hello from the factory"
    );
    let review: Vec<Value> = smoke
        .git(&["show", &format!("refs/orf/{run}:review.jsonl")])
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let comments: Vec<&Value> = review.iter().filter(|e| e["type"] == "comment").collect();
    assert_eq!(comments.len(), 1, "{review:?}");
    assert_eq!(comments[0]["actor"]["name"], "reviewer");
    assert_eq!(comments[0]["actor"]["type"], "agent");
    // `x-review`: the verdict is in the log, at the head the reviewer saw.
    let verdicts: Vec<&Value> = review.iter().filter(|e| e["type"] == "review").collect();
    assert_eq!(verdicts.len(), 1, "{review:?}");
    assert_eq!(verdicts[0]["actor"]["name"], "reviewer");
    assert_eq!(verdicts[0]["review"]["verdict"], "APPROVE");
    let head = smoke.git(&["rev-parse", &branch]).trim().to_string();
    assert_eq!(verdicts[0]["review"]["head"], head.as_str());

    // The result is written and named; the done run's worktree is gone, its branch stays.
    let result = dir.join("result.md");
    let published: Vec<Value> = fs::read_to_string(dir.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|e| e["type"] == "published")
        .collect();
    assert_eq!(published[0]["result"], serde_json::json!(result));
    println!("--- result.md\n{}---", fs::read_to_string(&result).unwrap());
    assert!(!dir.join("worktree").exists());
    println!(
        "--- review input\n{}---",
        fs::read_to_string(dir.join("workers/review-1/input.md")).unwrap()
    );
    println!(
        "--- build input\n{}---",
        fs::read_to_string(dir.join("workers/build-1/input.md")).unwrap()
    );

    let events: Vec<Value> = fs::read_to_string(dir.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let exits: Vec<&Value> = events
        .iter()
        .filter(|e| e["type"] == "worker-exited")
        .collect();
    assert_eq!(exits.len(), 2, "{exits:?}");
    let mut cost = 0.0;
    for exit in &exits {
        assert!(exit["cost_usd"].as_f64().is_some_and(|c| c > 0.0), "{exit}");
        assert!(exit["turns"].as_u64().is_some_and(|t| t > 0), "{exit}");
        cost += exit["cost_usd"].as_f64().unwrap();
        println!("{exit}");
    }
    // What its workers printed is kept, and its tokens are in the events.
    for exit in &exits {
        assert!(
            exit["tokens"]["output"].as_u64().is_some_and(|t| t > 0),
            "{exit}"
        );
        let stage = exit["stage"].as_str().unwrap();
        let shown = smoke.factory(&["logs", &run, stage]);
        assert!(shown.contains("── ended: success"), "{shown}");
        assert!(shown.contains("→ "), "{shown}");
    }
    smoke.factory(&["stats", &run]);
    smoke.factory(&["flow", &run]);
    println!("smoke run {run}: done, {cost:.4} USD");
    fs::remove_dir_all(&root).unwrap();
}
