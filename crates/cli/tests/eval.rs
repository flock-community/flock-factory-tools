//! `factory eval` (DESIGN §7) end to end, with `factory-test-worker` playing `claude`: two
//! versions of a fixture factory in a git repository, trials in clones of a product repository,
//! hidden tests, kept results and the verdict.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

/// A temp directory with a product repository, the fixture factory in a git repository of its
/// own, and the fake `claude` first on a `PATH` without `factory`.
struct Env {
    root: PathBuf,
    product: PathBuf,
    factory: PathBuf,
    bin: PathBuf,
    script: PathBuf,
    calls: PathBuf,
    out: PathBuf,
    /// The product's commit the task starts from.
    start: String,
}

impl Drop for Env {
    fn drop(&mut self) {
        common::clean_up(&self.root);
    }
}

/// The product's own check, as `./gradlew check` is: it runs whatever tests are there, the
/// hidden ones once they are copied in. `EVAL_TEST_BROKEN` plays a machine it can't build on.
const PRODUCT_CHECK: &str = r#"if [ -n "${EVAL_TEST_BROKEN-}" ]; then
  echo "> Task :frontend:yarn"
  echo "error Error: EACCES: permission denied, open '/root/.npmrc'"
  exit 1
fi
for test in hidden/*.sh; do
  [ -e "$test" ] || continue
  sh "$test" || exit 1
done
"#;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/eval-factory")
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

impl Env {
    fn new(name: &str) -> Env {
        Env::with_format(name, None)
    }

    fn with_format(name: &str, format: Option<&str>) -> Env {
        let root = common::temp_root("factory-eval", name);
        let mut env = Env {
            product: root.join("product"),
            factory: root.join("factory"),
            bin: root.join("bin"),
            script: root.join("bin/script.json"),
            calls: root.join("calls.jsonl"),
            out: root.join("out"),
            start: String::new(),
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
        fs::create_dir_all(env.product.join("src")).unwrap();
        let mut init = vec!["init", "-q", "-b", "main"];
        let flag;
        if let Some(format) = format {
            flag = format!("--object-format={format}");
            init.push(&flag);
        }
        env.git(&env.product, &init);
        env.git(&env.product, &["config", "user.name", "Product Owner"]);
        env.git(&env.product, &["config", "user.email", "owner@example.com"]);
        fs::write(env.product.join("README.md"), "A product.\n").unwrap();
        fs::write(env.product.join("src/main.txt"), "main\n").unwrap();
        fs::write(env.product.join(".gitignore"), "build/\n").unwrap();
        fs::write(env.product.join("check.sh"), PRODUCT_CHECK).unwrap();
        env.git(&env.product, &["add", "."]);
        env.git(&env.product, &["commit", "-q", "-m", "first"]);
        env.start = env
            .git(&env.product, &["rev-parse", "HEAD"])
            .trim()
            .to_string();
        // A later commit, so the task's commit is not the product's HEAD.
        fs::write(env.product.join("src/later.txt"), "later\n").unwrap();
        env.git(&env.product, &["add", "."]);
        env.git(&env.product, &["commit", "-q", "-m", "later"]);

        copy_tree(&fixture(), &env.factory);
        env.edit(
            "benchmarks/core/tasks/one.yaml",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            &env.start.clone(),
        );
        // Profile §11: the short form with a SHA-1 commit is OFS's own list.
        if env.start.len() == 40 {
            env.edit(
                "benchmarks/core/tasks/one.yaml",
                "x-starting-repo-refs:",
                "startingRepoRefs:",
            );
        }
        env.git(&env.factory, &["init", "-q", "-b", "main"]);
        env.git(&env.factory, &["config", "user.name", "Factory Owner"]);
        env.git(
            &env.factory,
            &["config", "user.email", "factory@example.com"],
        );
        env.plays(json!({}));
        env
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

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.command("git", dir).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn edit(&self, file: &str, from: &str, to: &str) {
        let path = self.factory.join(file);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{file} has no {from:?}");
        fs::write(&path, text.replace(from, to)).unwrap();
    }

    /// Commits the factory as it is; the commit.
    fn commit(&self, message: &str) -> String {
        self.git(&self.factory, &["add", "-A"]);
        self.git(&self.factory, &["commit", "-q", "-m", message]);
        self.git(&self.factory, &["rev-parse", "HEAD"])
            .trim()
            .to_string()
    }

    fn plays(&self, plays: Value) {
        let script = json!({ "plays": plays, "factory": "factory", "calls": self.calls });
        fs::write(&self.script, script.to_string()).unwrap();
    }

    /// How often a worker was started.
    fn starts(&self, worker: &str) -> usize {
        fs::read_to_string(&self.calls)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|call| call["key"] == worker)
            .count()
    }

    /// `factory eval` of the factory with `--repo` and `--out`, and `args`.
    fn eval(&self, args: &[&str]) -> (i32, String, String) {
        self.eval_as(&["--isolation", "none"], args)
    }

    /// `eval`, confined as `isolation` says.
    fn eval_as(&self, isolation: &[&str], args: &[&str]) -> (i32, String, String) {
        let repo = format!("example/product={}", self.product.display());
        let output = self
            .command(env!("CARGO_BIN_EXE_factory"), &self.root)
            .arg("eval")
            .args(isolation)
            .arg(&self.factory)
            .args(["--repo", &repo, "--out"])
            .arg(&self.out)
            .args(args)
            .output()
            .unwrap();
        (
            output.status.code().expect("exited"),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    fn report(&self) -> Value {
        serde_json::from_str(&fs::read_to_string(self.out.join("report.json")).unwrap()).unwrap()
    }

    fn results(&self) -> Vec<Value> {
        let Ok(entries) = fs::read_dir(self.out.join("trials")) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .map(|e| serde_json::from_str(&fs::read_to_string(e.path()).unwrap()).unwrap())
            .collect()
    }

    /// The builder writes the file the hidden test looks for.
    fn builds(&self) {
        self.plays(json!({ "builder": [ { "write": { "src/built.txt": "built\n" } } ] }));
    }

    /// The factory's reviewer has a verdict to give, and its writer says what could have caught
    /// what the reviewer found and saw fixed: five a trial, four a checker's.
    fn classifies(&self) {
        self.edit(
            "factory.yaml",
            "with `factory review append`.\n      to: end\n",
            "with `factory review append`.\n      x-review: true\n      to: classify\n\n    \
             classify:\n      worker: writer\n      prompt: Say what could have caught each \
             finding.\n      x-classify: true\n      to: end\n",
        );
        let mut found = Vec::new();
        let mut tags = Vec::new();
        for n in 1..=5 {
            let id = format!("f-{n}");
            found.push(
                json!({ "type": "comment", "comment": { "id": id, "kind": "issue",
                "blocking": false, "path": "src/built.txt", "side": "RIGHT", "line": 1,
                "body": "Wrong." } }),
            );
            found.push(json!({ "type": "status", "comment": id, "status": "resolved" }));
            let tag = match n {
                5 => json!({ "id": "catcher/test", "reason": "An empty file." }),
                4 => json!({ "id": "catcher/architecture-test", "reason": "Why.",
                             "x_rule": { "rule": "no-cycle", "file": "Arch.kt" } }),
                _ => json!({ "id": "catcher/lint", "reason": "Why.",
                             "x_rule": { "rule": "NoWrong", "file": "lint.yml" } }),
            };
            tags.push(json!({ "type": "tag", "target": format!("comment:{id}"), "tag": tag }));
        }
        found.push(json!({ "type": "review", "review": { "id": "r-1", "verdict": "APPROVE" } }));
        self.plays(json!({
            "builder": [ { "write": { "src/built.txt": "built\n" } } ],
            "reviewer": [ { "orf": found } ],
            "writer": [ { "orf": tags } ],
        }));
    }

    /// Two versions: `1.0.0`, and `1.1.0` with another builder prompt.
    fn two_versions(&self) -> (String, String) {
        let base = self.commit("1.0.0");
        self.edit(
            "workers/builder/worker.md",
            "Do your stage's work and nothing else.",
            "Do your stage's work, test it, and nothing else.",
        );
        self.edit(
            "factory.yaml",
            "x-version: \"1.0.0\"",
            "x-version: \"1.1.0\"",
        );
        let head = self.commit("1.1.0");
        (base, head)
    }
}

fn ok(result: &(i32, String, String)) {
    assert_eq!(result.0, 0, "stdout:\n{}\nstderr:\n{}", result.1, result.2);
}

#[test]
fn a_passing_eval_holds_and_its_results_are_kept_and_reused() {
    let env = Env::new("reuse");
    let (base, head) = env.two_versions();
    env.builds();

    let first = env.eval(&["--base", &base, "--head", &head]);
    ok(&first);
    // `x-learning.accept` says 2 runs: two trials per version.
    assert_eq!(env.starts("builder"), 4);
    assert!(
        first.1.contains("**Verdict: `no-regression` holds**"),
        "{}",
        first.1
    );
    assert!(
        first.1.contains("| one | base | 2/2 (1.00) |"),
        "{}",
        first.1
    );
    assert!(
        first.1.contains("| one | head | 2/2 (1.00) |"),
        "{}",
        first.1
    );
    assert!(
        first.1.contains(
            "Trials run now: 4. Reused from an earlier eval: 0. Shared by base and head (the same tree): 0."
        ),
        "{}",
        first.1
    );
    assert_eq!(
        fs::read_to_string(env.out.join("report.md")).unwrap(),
        first.1
    );
    let report = env.report();
    assert_eq!(report["verdict"]["holds"], true);
    assert_eq!(report["suite"], "core");
    assert_eq!(report["stage"], "build");
    assert_eq!(report["base"]["commit"], base.as_str());
    assert_eq!(report["head"]["factory"], "eval-factory 1.1.0");
    assert_eq!(env.results().len(), 4);
    let result = &env.results()[0];
    assert_eq!(result["passed"], true);
    assert_eq!(result["ending"], "done");
    assert_eq!(result["checks"][0]["check"], "sh check.sh");
    assert_eq!(result["isolation"]["kind"], "none");
    // The fake reports 0.02 USD, 2 turns and 1.5 s per start: build and review.
    assert_eq!(result["turns"], 4);
    assert_eq!(result["addons"][0]["stage"], "build");

    // Kept: nothing runs again.
    let second = env.eval(&["--base", &base, "--head", &head]);
    ok(&second);
    assert_eq!(env.starts("builder"), 4);
    assert!(
        second.1.contains("Trials run now: 0. Reused from an earlier eval: 4 (base `one` #1, head `one` #1, base `one` #2, head `one` #2). Shared by base and head (the same tree): 0."),
        "{}",
        second.1
    );
    assert!(
        second.2.contains("base one #1: kept, not run again"),
        "{}",
        second.2
    );

    // --fresh runs everything again.
    ok(&env.eval(&["--base", &base, "--head", &head, "--fresh", "--runs", "1"]));
    assert_eq!(env.starts("builder"), 6);
}

#[test]
fn the_identity_follows_what_a_run_reads_and_the_task_for_both_versions() {
    let env = Env::new("identity");
    let (base, head) = env.two_versions();
    env.builds();

    // One version against itself: the second trial is the first one's result, run once.
    let same = env.eval(&["--base", &base, "--head", &base, "--runs", "1"]);
    ok(&same);
    assert_eq!(env.starts("builder"), 1);
    assert_eq!(env.results().len(), 1);
    assert_eq!(env.report()["trials"][1]["reused"], false);
    assert_eq!(env.report()["trials"][1]["shared"], true);
    assert!(
        same.1.contains(
            "Trials run now: 1. Reused from an earlier eval: 0. Shared by base and head (the same tree): 1."
        ),
        "{}",
        same.1
    );
    let again = env.eval(&["--base", &base, "--head", &base, "--runs", "1"]);
    ok(&again);
    assert!(
        again.1.contains(
            "Trials run now: 0. Reused from an earlier eval: 1 (base `one` #1). Shared by base and head (the same tree): 1."
        ),
        "{}",
        again.1
    );

    // Another worker prompt is another identity.
    ok(&env.eval(&["--base", &base, "--head", &head, "--runs", "1"]));
    assert_eq!(env.starts("builder"), 2);

    // A changelog, a root readme and a file under benchmarks/ change no run.
    fs::write(
        env.factory.join("CHANGELOG.md"),
        "# Changelog\n\n## 1.1.1\n",
    )
    .unwrap();
    fs::write(env.factory.join("README.md"), "The factory.\n").unwrap();
    fs::write(env.factory.join("benchmarks/notes.txt"), "notes\n").unwrap();
    let wording = env.commit("1.1.0, wording");
    ok(&env.eval(&["--base", &head, "--head", &wording, "--runs", "1"]));
    assert_eq!(env.starts("builder"), 2);

    // The working tree as it is: the same files, the same identity.
    ok(&env.eval(&["--base", &head, "--head", "WORKTREE", "--runs", "1"]));
    assert_eq!(env.starts("builder"), 2);
    assert_eq!(env.report()["head"]["ref"], "WORKTREE");
    assert!(env.report()["head"].get("commit").is_none());

    // The task is read from head for both versions: a change to it is new for both.
    env.edit(
        "benchmarks/core/tasks/one.yaml",
        "title: Build it",
        "title: Build it well",
    );
    let task = env.commit("task changed");
    ok(&env.eval(&["--base", &base, "--head", &task, "--runs", "1"]));
    assert_eq!(env.starts("builder"), 4);

    // So is a change to its hidden tests.
    fs::write(
        env.factory.join("benchmarks/core/hidden/one/more.txt"),
        "more\n",
    )
    .unwrap();
    let hidden = env.commit("hidden tests changed");
    ok(&env.eval(&["--base", &base, "--head", &hidden, "--runs", "1"]));
    assert_eq!(env.starts("builder"), 6);
}

#[test]
fn an_eval_cut_off_goes_on_where_it_stopped() {
    let env = Env::new("cut-off");
    let (base, head) = env.two_versions();
    env.builds();
    ok(&env.eval(&["--base", &base, "--head", &head]));
    assert_eq!(env.starts("builder"), 4);

    // As if it had stopped before the second round of trials.
    let report = env.report();
    for trial in report["trials"].as_array().unwrap() {
        if trial["result"]["trial"] == 2 {
            let id = trial["result"]["identity"].as_str().unwrap();
            fs::remove_file(env.out.join(format!("trials/{id}.json"))).unwrap();
        }
    }
    let again = env.eval(&["--base", &base, "--head", &head]);
    ok(&again);
    assert_eq!(env.starts("builder"), 6);
    assert!(
        again
            .1
            .contains("Trials run now: 2. Reused from an earlier eval: 2 ("),
        "{}",
        again.1
    );
}

#[test]
fn a_trial_that_could_not_run_stops_the_eval_and_leaves_no_result() {
    let env = Env::new("could-not-run");
    let (base, head) = env.two_versions();
    env.builds();
    // The product has no git identity, so neither has its clone: the sync can't be committed.
    env.git(&env.product, &["config", "--unset", "user.name"]);
    env.git(&env.product, &["config", "--unset", "user.email"]);

    let (code, stdout, stderr) = env.eval(&["--base", &base, "--head", &head]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains("factory eval: trial base one #1 could not run, so it has no result and runs again next time:"),
        "{stderr}"
    );
    assert!(env.results().is_empty());
    assert!(stdout.is_empty(), "{stdout}");

    env.git(&env.product, &["config", "user.name", "Product Owner"]);
    env.git(&env.product, &["config", "user.email", "owner@example.com"]);
    ok(&env.eval(&["--base", &base, "--head", &head]));
    assert_eq!(env.results().len(), 4);
}

#[test]
fn a_worse_head_does_not_hold_and_names_the_task_with_the_failing_check() {
    let env = Env::new("worse");
    let (base, head) = env.two_versions();
    // Trials run base, then head: base builds, head doesn't.
    env.plays(json!({ "builder": [
        { "write": { "src/built.txt": "built\n" } },
        {},
    ] }));

    let (code, stdout, stderr) = env.eval(&["--base", &base, "--head", &head, "--runs", "1"]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(
        stdout.contains("**Verdict: `no-regression` does not hold**: worse on `one` (1.00 → 0.00)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("- head `one` #1: check `sh check.sh` failed."),
        "{stdout}"
    );
    assert!(
        stdout.contains("  checking for src/built.txt\n"),
        "{stdout}"
    );
    let report = env.report();
    assert_eq!(report["verdict"]["worse"], json!(["one"]));
    let head_trial = &report["trials"][1]["result"];
    assert_eq!(head_trial["ending"], "done");
    assert_eq!(head_trial["passed"], false);
    assert_eq!(head_trial["checks"][0]["passed"], false);
    assert!(
        head_trial["checks"][0]["output"]
            .as_str()
            .unwrap()
            .contains("checking for src/built.txt"),
        "{head_trial}"
    );

    // The worker never saw the hidden tests: they come in after the run.
    let calls = fs::read_to_string(&env.calls).unwrap();
    assert!(!calls.contains("check.sh"), "{calls}");
}

#[test]
fn improves_needs_a_higher_mean_and_a_tie_does_not_hold() {
    let env = Env::new("improves");
    env.edit("factory.yaml", "rule: no-regression", "rule: improves");
    let (base, head) = env.two_versions();
    env.builds();
    let (code, stdout, _) = env.eval(&["--base", &base, "--head", &head, "--runs", "1"]);
    assert_eq!(code, 1, "{stdout}");
    assert!(
        stdout.contains("**Verdict: `improves` does not hold**: no task got worse, but the mean pass rate did not rise (mean pass rate 1.00 → 1.00)."),
        "{stdout}"
    );

    // Head builds where base did not: the mean rises.
    env.plays(json!({ "builder": [ {}, { "write": { "src/built.txt": "built\n" } } ] }));
    let _ = fs::remove_file(&env.calls);
    let (code, stdout, _) = env.eval(&["--base", &base, "--head", &head, "--runs", "1", "--fresh"]);
    assert_eq!(code, 0, "{stdout}");
    assert!(
        stdout.contains("**Verdict: `improves` holds** (mean pass rate 0.00 → 1.00)."),
        "{stdout}"
    );
}

#[test]
fn a_run_that_waits_for_a_person_is_an_escalated_trial() {
    let env = Env::new("escalated");
    let (base, _) = env.two_versions();
    env.plays(json!({ "builder": [ { "exit": 1 } ] }));

    let (code, stdout, stderr) = env.eval(&["--base", &base, "--head", &base, "--runs", "1"]);
    // Both versions are the same trial and it did not pass: no task got worse.
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    // `x-max-rounds: 3`, then the escalation gate, which nobody answers.
    assert_eq!(env.starts("builder"), 3);
    assert_eq!(env.starts("reviewer"), 0);
    let result = &env.results()[0];
    assert_eq!(result["ending"], "escalated");
    assert_eq!(result["passed"], false);
    assert_eq!(result["escalations"], 1);
    assert_eq!(result["restarts"], 2);
    assert_eq!(result["checks"], json!([]));
    assert!(
        stdout.contains("- base `one` #1: run escalated: waits for the escalation gate."),
        "{stdout}"
    );
    // The run waits as it was left; nothing answered it.
    let run: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(result["run"].as_str().unwrap()).join("run.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(run["status"], "escalated");
}

#[test]
fn the_clone_has_no_remote_and_keeps_the_run_but_no_build_output() {
    let env = Env::new("clone");
    let (base, _) = env.two_versions();
    env.builds();
    ok(&env.eval(&["--base", &base, "--head", &base, "--runs", "1"]));

    let result = &env.results()[0];
    let clone = PathBuf::from(result["clone"].as_str().unwrap());
    assert_eq!(env.git(&clone, &["remote"]), "");
    // The check wrote build/out.bin and the hidden tests were copied in: both are gone.
    assert!(!clone.join("build").exists());
    assert!(!clone.join("hidden").exists());
    assert!(
        clone.join("src/built.txt").is_file(),
        "the run's branch is checked out"
    );
    let run = PathBuf::from(result["run"].as_str().unwrap());
    assert!(run.starts_with(clone.join(".factory/runs")));
    assert!(run.join("events.jsonl").is_file());
    assert!(run.join("result.md").is_file());
    // The history: the task's commit, the sync, the run's work.
    let log = env.git(&clone, &["log", "--format=%s"]);
    assert!(
        log.contains("factory sync eval-factory 1.0.0\nfirst\n"),
        "{log}"
    );
    assert!(!log.contains("later"), "{log}");
    // Nothing was published.
    let events = fs::read_to_string(run.join("events.jsonl")).unwrap();
    assert!(
        events.contains("the run was told not to publish"),
        "{events}"
    );
    assert!(!env.root.join("gh.jsonl").exists());
}

#[test]
fn a_sha256_product_repository_clones_and_runs() {
    let env = Env::with_format("sha256", Some("sha256"));
    assert_eq!(env.start.len(), 64);
    let (base, _) = env.two_versions();
    env.builds();
    ok(&env.eval(&["--base", &base, "--head", &base, "--runs", "1"]));
    let result = &env.results()[0];
    assert_eq!(result["passed"], true);
    let clone = PathBuf::from(result["clone"].as_str().unwrap());
    assert_eq!(
        env.git(&clone, &["rev-parse", "--show-object-format"])
            .trim(),
        "sha256"
    );
}

#[test]
fn a_task_whose_repository_has_no_repo_fails_before_any_trial() {
    let env = Env::new("no-repo");
    let (base, head) = env.two_versions();
    let output = env
        .command(env!("CARGO_BIN_EXE_factory"), &env.root)
        .arg("eval")
        .args(["--isolation", "none"])
        .arg(&env.factory)
        .args(["--base", &base, "--head", &head, "--out"])
        .arg(&env.out)
        .args([
            "--repo",
            &format!("example/other={}", env.product.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(
            "task `one` starts from example/product, which has no --repo example/product=<path>"
        ),
        "{stderr}"
    );
    assert_eq!(env.starts("builder"), 0);
    assert!(!env.out.join("clones").exists());
}

#[test]
fn what_the_eval_cannot_run_is_exit_2_before_any_trial() {
    let env = Env::new("refused");
    let base = env.commit("1.0.0");
    let cases: Vec<(&str, &str, &str, &str)> = vec![
        (
            "benchmarks/core/suite.yaml",
            "stage: build",
            "worker: builder",
            "suite `core` runs the worker `builder` alone; these tools run only suites that enter at a stage",
        ),
        (
            "benchmarks/core/suite.yaml",
            "stage: build",
            "scopeMode: task",
            "suite `core` runs scope mode `task`; these tools run only suites that enter at a stage",
        ),
        (
            "benchmarks/core/suite.yaml",
            "tasks: [one]",
            "tasks: [one]\nconfigurations:\n  - name: cheap\n    workers:\n      - { worker: builder, harness: { type: claude-code, model: haiku } }",
            "suite `core` has configurations; these tools do not run them",
        ),
        (
            "factory.yaml",
            "x-learning:\n  sources: [retro]\n  proposer: foreman\n  routes: { broken-convention: agents-md }\n  humanOnly: [factory.yaml]\n  accept: { suite: core, runs: 2, rule: no-regression }\n",
            "",
            "give --suite: the factory at head has no x-learning.accept to name one",
        ),
    ];
    for (file, from, to, message) in cases {
        let before = fs::read_to_string(env.factory.join(file)).unwrap();
        env.edit(file, from, to);
        let head = env.commit("changed");
        let (code, stdout, stderr) = env.eval(&["--base", &base, "--head", &head]);
        assert_eq!(code, 2, "{message}: {stdout}\n{stderr}");
        assert!(stderr.contains(message), "{message}: {stderr}");
        fs::write(env.factory.join(file), before).unwrap();
        env.commit("back");
    }
    // An unknown task and a commit the product lacks.
    let (code, _, stderr) = env.eval(&["--base", &base, "--head", &base, "--task", "nope"]);
    assert_eq!(code, 2);
    assert!(
        stderr.contains("suite `core` has no task `nope`"),
        "{stderr}"
    );
    env.edit(
        "benchmarks/core/tasks/one.yaml",
        &env.start,
        &"ab".repeat(20),
    );
    let head = env.commit("unknown commit");
    let (code, _, stderr) = env.eval(&["--base", &base, "--head", &head]);
    assert_eq!(code, 2);
    assert!(stderr.contains("which "), "{stderr}");
    assert!(stderr.contains("does not have"), "{stderr}");
    assert_eq!(env.starts("builder"), 0);
    assert!(!env.out.join("clones").exists());
}

#[test]
fn a_version_that_does_not_validate_fails_before_any_trial() {
    let env = Env::new("invalid");
    let head = env.commit("1.0.0");
    env.edit("factory.yaml", "worker: builder", "worker: nobody");
    let base = env.commit("broken");
    let (code, stdout, stderr) = env.eval(&["--base", &base, "--head", &head]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(
        stderr.contains(&format!("the factory at base ({base}) does not validate:")),
        "{stderr}"
    );
    assert_eq!(env.starts("builder"), 0);
    assert!(!env.out.join("clones").exists());

    let (code, _, stderr) = env.eval(&["--base", "no-such-ref", "--head", &head]);
    assert_eq!(code, 2);
    assert!(
        stderr.contains("`no-such-ref` is not a commit of"),
        "{stderr}"
    );
}

#[test]
fn an_eval_confines_its_trials_and_its_hidden_check_as_told() {
    if runtime::find_bwrap().is_none() {
        eprintln!(
            "skipped an_eval_confines_its_trials_and_its_hidden_check_as_told: `bwrap` is not on the PATH"
        );
        return;
    }
    let mut env = Env::new("confined");
    // The calls file is the one thing outside a clone the fake worker writes.
    let shared = env.root.join("shared");
    fs::create_dir_all(&shared).unwrap();
    env.calls = shared.join("calls.jsonl");
    // The hidden check passes only where it can't see the driver's token nor write $HOME.
    env.edit(
        "benchmarks/core/hidden/one/check.sh",
        "test -f src/built.txt",
        "if [ -n \"${GH_TOKEN+x}\" ]; then echo \"GH_TOKEN is visible\"; exit 1; fi\nif (: >> \"$HOME/factory-probe\") 2>/dev/null; then echo \"HOME is writable\"; exit 1; fi\ntest -f src/built.txt",
    );
    let (base, _) = env.two_versions();
    env.builds();
    let eval = |isolation: &[&str], extra: &[&str]| {
        let output = env
            .command(env!("CARGO_BIN_EXE_factory"), &env.root)
            .env("GH_TOKEN", "dummy")
            .arg("eval")
            .args(isolation)
            .arg(&env.factory)
            .arg("--repo")
            .arg(format!("example/product={}", env.product.display()))
            .arg("--out")
            .arg(&env.out)
            .args(["--base", &base, "--head", &base, "--runs", "1"])
            .args(extra)
            .output()
            .unwrap();
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let writable = shared.to_str().unwrap();
    let confined = [
        "--isolation",
        "bwrap",
        "--env",
        "FACTORY_TEST_WORKER_SCRIPT",
        "--writable",
        writable,
    ];
    ok(&eval(&confined, &[]));
    assert_eq!(
        env.starts("builder"),
        1,
        "one trial: base and head are one version"
    );
    let result = &env.results()[0];
    assert_eq!(result["passed"], true, "{result}");
    let run = PathBuf::from(result["run"].as_str().unwrap());
    let state: Value =
        serde_json::from_str(&fs::read_to_string(run.join("run.json")).unwrap()).unwrap();
    assert_eq!(state["isolation"]["kind"], "bwrap");
    assert_eq!(state["isolation"]["writable"], json!([writable]));

    assert_eq!(result["isolation"]["kind"], "bwrap");
    assert_eq!(result["isolation"]["writable"], json!([writable]));
    // Kept for the same confinement, in any order of its options.
    let reordered = [
        "--isolation",
        "bwrap",
        "--writable",
        writable,
        "--env",
        "FACTORY_TEST_WORKER_SCRIPT",
    ];
    ok(&eval(&reordered, &[]));
    assert_eq!(env.starts("builder"), 1);

    // One option more is another confinement; kept again under that one.
    let registry = shared.join("registry");
    fs::create_dir_all(&registry).unwrap();
    let private = registry.to_str().unwrap();
    let mut with_private = confined.to_vec();
    with_private.extend(["--private", private]);
    let ran = eval(&with_private, &[]);
    ok(&ran);
    assert_eq!(env.starts("builder"), 2);
    assert!(
        ran.2.contains(&format!(
            "base one #1: kept from another confinement (bwrap, writable: {writable}, env: FACTORY_TEST_WORKER_SCRIPT), run again"
        )),
        "{}",
        ran.2
    );
    assert_eq!(env.results()[0]["isolation"]["private"], json!([private]));
    ok(&eval(&with_private, &[]));
    assert_eq!(env.starts("builder"), 2);

    // The same check, unconfined, sees the token: another confinement runs again, no --fresh.
    let (code, stdout, stderr) = eval(
        &["--isolation", "none", "--env", "FACTORY_TEST_WORKER_SCRIPT"],
        &[],
    );
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert_eq!(env.starts("builder"), 3);
    assert!(
        stderr.contains(&format!(
            "base one #1: kept from another confinement (bwrap, writable: {writable}, private: {private}, env: FACTORY_TEST_WORKER_SCRIPT), run again"
        )),
        "{stderr}"
    );
    let result = &env.results()[0];
    assert_eq!(result["isolation"]["kind"], "none");
    assert_eq!(result["passed"], false, "{result}");
    let checked = result["checks"][0]["output"].as_str().unwrap();
    assert!(checked.contains("GH_TOKEN is visible"), "{checked}");
}

#[test]
fn a_task_that_does_not_pass_its_checks_at_its_start_stops_the_eval_before_any_worker() {
    let env = Env::new("ground");
    let (base, head) = env.two_versions();
    env.builds();
    let broken = |args: &[&str]| {
        let repo = format!("example/product={}", env.product.display());
        let output = env
            .command(env!("CARGO_BIN_EXE_factory"), &env.root)
            .env("EVAL_TEST_BROKEN", "1")
            .arg("eval")
            .args(["--isolation", "none", "--env", "EVAL_TEST_BROKEN"])
            .arg(&env.factory)
            .args(["--repo", &repo, "--out"])
            .arg(&env.out)
            .args(args)
            .output()
            .unwrap();
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };

    let (code, stdout, stderr) = broken(&["--base", &base, "--head", &head]);
    assert_eq!(code, 2, "{stdout}\n{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    let start = &env.start;
    let clone = fs::canonicalize(&env.out).unwrap().join("ground");
    for expected in [
        format!(
            "factory eval: task `one` does not pass its own checks at its starting commit {start}, before any worker ran: the fault is in this environment or in the task, not in the factory, so no trial was run.\nCheck `sh check.sh` failed in {}/",
            clone.display()
        ),
        "; the end of its output:\n  | > Task :frontend:yarn\n  | error Error: EACCES: permission denied, open '/root/.npmrc'\nIsolation: none.\nGive the build what it needs (`--writable`, `--env`) or fix the task, then run the eval again.\n".to_string(),
    ] {
        assert!(stderr.contains(&expected), "{expected}\n---\n{stderr}");
    }
    assert_eq!(env.starts("builder"), 0, "no worker ran");
    assert!(env.results().is_empty());
    assert!(!env.out.join("clones").exists(), "no trial was cloned");
    let kept: Vec<_> = fs::read_dir(env.out.join("ground"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .collect();
    assert!(kept.is_empty(), "a failed ground is not kept");

    // The machine fixed: the ground passes once, then is kept while nothing it depends on
    // changes; its clone keeps no build output.
    let first = env.eval(&["--base", &base, "--head", &head, "--runs", "1"]);
    ok(&first);
    assert!(
        first
            .2
            .contains("one: checking the ground (its checks at its starting commit)"),
        "{}",
        first.2
    );
    let grounds: Vec<PathBuf> = fs::read_dir(env.out.join("ground"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    assert_eq!(grounds.len(), 1);
    let ground: Value = serde_json::from_str(&fs::read_to_string(&grounds[0]).unwrap()).unwrap();
    assert_eq!(ground["task"], "one");
    assert_eq!(ground["commit"], start.as_str());
    assert_eq!(ground["checks"], json!(["sh check.sh"]));
    assert_eq!(ground["isolation"]["kind"], "none");
    let ground_clone = grounds[0].with_extension("");
    assert!(ground_clone.join("check.sh").is_file());
    assert_eq!(
        env.git(&ground_clone, &["status", "--porcelain", "--ignored"]),
        "",
        "no build output is left"
    );

    // Another trial of the same task: the ground is kept, not checked again.
    let second = env.eval(&["--base", &base, "--head", &head, "--runs", "2"]);
    ok(&second);
    assert!(
        second.2.contains("one: ground kept, not checked again"),
        "{}",
        second.2
    );
    // Everything kept: nothing spends, so the ground is not looked at.
    let third = env.eval(&["--base", &base, "--head", &head, "--runs", "2"]);
    ok(&third);
    assert!(!third.2.contains("ground"), "{}", third.2);
    // --fresh checks it again, and so does another confinement.
    let fresh = env.eval(&["--base", &base, "--head", &head, "--runs", "1", "--fresh"]);
    ok(&fresh);
    assert!(fresh.2.contains("one: checking the ground"), "{}", fresh.2);
    let other = env.eval_as(
        &["--isolation", "none", "--env", "FACTORY_TEST_WORKER_SCRIPT"],
        &["--base", &base, "--head", &head, "--runs", "1"],
    );
    ok(&other);
    assert!(other.2.contains("one: checking the ground"), "{}", other.2);
}

#[test]
fn a_result_kept_from_another_confinement_is_run_again() {
    let env = Env::new("other-confinement");
    let (base, head) = env.two_versions();
    env.builds();
    ok(&env.eval(&["--base", &base, "--head", &head, "--runs", "1"]));
    assert_eq!(env.starts("builder"), 2);
    let with_env = env.eval_as(
        &["--isolation", "none", "--env", "FACTORY_TEST_WORKER_SCRIPT"],
        &["--base", &base, "--head", &head, "--runs", "1"],
    );
    ok(&with_env);
    assert_eq!(env.starts("builder"), 4, "no --fresh needed");
    assert!(
        with_env
            .2
            .contains("base one #1: kept from another confinement (none), run again"),
        "{}",
        with_env.2
    );
    assert_eq!(
        env.results()[0]["isolation"]["env"],
        json!(["FACTORY_TEST_WORKER_SCRIPT"])
    );
    // A result from before the confinement was recorded is not taken for this one.
    for file in fs::read_dir(env.out.join("trials")).unwrap().flatten() {
        let mut result: Value =
            serde_json::from_str(&fs::read_to_string(file.path()).unwrap()).unwrap();
        result.as_object_mut().unwrap().remove("isolation");
        fs::write(file.path(), result.to_string()).unwrap();
    }
    let old = env.eval(&["--base", &base, "--head", &head, "--runs", "1"]);
    ok(&old);
    assert_eq!(env.starts("builder"), 6);
    assert!(
        old.2
            .contains("kept from another confinement (not recorded), run again"),
        "{}",
        old.2
    );
}

#[test]
fn the_report_counts_what_was_found_and_what_could_have_caught_it() {
    let env = Env::new("findings");
    env.classifies();
    let (base, head) = env.two_versions();
    let first = env.eval(&["--base", &base, "--head", &head]);
    ok(&first);
    assert!(
        first.1.contains(
            "| 5.0/5.0/0.0 |\n\n## Findings\n\n\
             - base: 10 raised, 10 fixed, 0 open. Fixed by catcher: lint 6, architecture-test 2, \
             test 2. **Checkable share 0.80** (8 of 10). The gate comes before the reviewers: add \
             these checks first.\n  \
             - lint: `NoWrong` in `lint.yml`, for 6 findings\n  \
             - architecture-test: `no-cycle` in `Arch.kt`, for 2 findings\n\
             - head: 10 raised, "
        ),
        "{}",
        first.1
    );
    for result in env.results() {
        assert_eq!(result["findings"]["raised"], 5);
        assert_eq!(result["findings"]["fixed"], 5);
        assert_eq!(result["findings"]["open"], 0);
        assert_eq!(
            result["findings"]["catchers"],
            json!({ "architecture-test": 1, "lint": 3, "test": 1 })
        );
    }
    assert_eq!(env.report()["findings"]["head"]["checkable_share"], 0.8);

    // A result kept from before this was counted is still one: it is said, and nothing runs.
    let starts = env.starts("builder");
    let verdict = env.report()["verdict"].clone();
    for file in fs::read_dir(env.out.join("trials")).unwrap().flatten() {
        let mut result: Value =
            serde_json::from_str(&fs::read_to_string(file.path()).unwrap()).unwrap();
        if result["trial"] == 2 {
            result.as_object_mut().unwrap().remove("findings");
            fs::write(file.path(), result.to_string()).unwrap();
        }
    }
    let old = env.eval(&["--base", &base, "--head", &head]);
    ok(&old);
    assert_eq!(env.starts("builder"), starts);
    assert!(
        old.1.contains(
            "(4 of 5). Too few to tell whether the gate comes before the reviewers: that takes 10 \
             fixed findings with a catcher. Not in these numbers: 1 trial kept from before \
             findings were counted.\n"
        ),
        "{}",
        old.1
    );
    assert_eq!(verdict, env.report()["verdict"]);
}
