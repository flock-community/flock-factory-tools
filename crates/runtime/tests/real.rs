//! The real seams on real git and real processes, each where a run through the binary would
//! be too coarse to see it.

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use runtime::{
    CommandRequest, Commands, GitWorkspace, LaunchRequest, Launcher, Processes, ProgramLauncher,
    PsProcesses, Purpose, RefReview, Review, ShellCommands, Workspace, exclude_run_directory,
    product_repo,
};
use serde_json::{Value, json};

/// A repository with one commit, outside the build's own repository.
struct Repo(PathBuf);

impl Repo {
    fn new(name: &str) -> Repo {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "runtime-real-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let repo = Repo(dir.canonicalize().unwrap());
        repo.git(&["init", "-q", "-b", "main"]);
        // Local settings win over this machine's global ones, which sign commits.
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@example.com"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        fs::write(repo.0.join("README.md"), "product\n").unwrap();
        repo.git(&["add", "."]);
        repo.git(&["commit", "-q", "-m", "first"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.0, args)
    }

    fn worktree(&self) -> (PathBuf, GitWorkspace) {
        let worktree = self.0.join(".factory/runs/r1/worktree");
        fs::create_dir_all(worktree.parent().unwrap()).unwrap();
        let workspace = GitWorkspace::create(&self.0, "factory/r1", &worktree).unwrap();
        (worktree, workspace)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// Running and not a zombie: no init has to reap what a test ended.
fn alive(pid: u32) -> bool {
    let output = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&output.stdout).trim().to_string();
    !stat.is_empty() && !stat.starts_with('Z')
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---- workspace

#[test]
fn a_run_gets_its_branch_and_worktree_from_head() {
    let repo = Repo::new("create");
    let head = repo.git(&["rev-parse", "HEAD"]);
    let (worktree, workspace) = repo.worktree();
    assert_eq!(workspace.head().unwrap(), head.trim());
    assert_eq!(
        git(&worktree, &["branch", "--show-current"]).trim(),
        "factory/r1"
    );
    assert_eq!(repo.git(&["branch", "--show-current"]).trim(), "main");
    assert_eq!(product_repo(&worktree).unwrap(), repo.0);
    assert_eq!(product_repo(&repo.0.join(".factory")).unwrap(), repo.0);
}

#[test]
fn a_repository_without_a_commit_has_no_head_to_cut_from() {
    let repo = Repo::new("unborn");
    fs::remove_dir_all(repo.0.join(".git")).unwrap();
    repo.git(&["init", "-q"]);
    let worktree = repo.0.join(".factory/runs/r1/worktree");
    let refused = GitWorkspace::create(&repo.0, "factory/r1", &worktree)
        .err()
        .unwrap();
    assert!(refused.to_string().contains("no commit yet"), "{refused}");
}

const GUIDE: &str = "factory/workers/builder/guide-01-small-changes.md";

fn guide(text: &str) -> String {
    format!("---\nstatus: accepted\n---\n{text}\n")
}

/// The fixture factory with the add-on folder `factory`.
fn with_addons() -> profile::Factory {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../profile/spec/open-factory-profile/examples/flock-factory");
    let mut factory = profile::load(&dir).factory.unwrap();
    factory.addons = Some("factory".into());
    factory
}

#[test]
fn a_run_starts_at_a_named_commit_with_that_commits_add_ons() {
    let repo = Repo::new("start-at");
    let factory = with_addons();
    let commit = |text: &str| {
        fs::create_dir_all(repo.0.join(GUIDE).parent().unwrap()).unwrap();
        fs::write(repo.0.join(GUIDE), guide(text)).unwrap();
        fs::write(repo.0.join("README.md"), format!("{text}\n")).unwrap();
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", text]);
        repo.git(&["rev-parse", "HEAD"]).trim().to_string()
    };
    let first = commit("Keep each change small.");
    let head = commit("Make every change large.");
    assert_eq!(runtime::start_commit(&repo.0, None).unwrap(), head);
    let short = &first[..12];
    assert_eq!(runtime::start_commit(&repo.0, Some(short)).unwrap(), first);
    let refused = runtime::start_commit(&repo.0, Some("no-such-ref")).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "`no-such-ref` is not a commit of the product repository"
    );

    let keep = runtime::Keep {
        factory: factory.root.clone(),
        ..runtime::Keep::default()
    };
    let new = runtime::NewRun {
        id: "r1",
        factory: &factory,
        factory_ref: "examples/flock-factory",
        input: "An idea.",
        input_file: None,
        ticket: None,
        branch: "factory/r1",
        started_from: None,
        keep: Some(&keep),
        entry: None,
        isolation: None,
    };
    let runs = repo.0.join(".factory/runs");
    let store = runtime::start(&runs, &new, &repo.0, &first, &runtime::SystemClock).unwrap();
    assert_eq!(repo.git(&["rev-parse", "factory/r1"]).trim(), first);
    assert_eq!(
        fs::read_to_string(store.worktree().join("README.md")).unwrap(),
        "Keep each change small.\n"
    );
    assert_eq!(
        fs::read_to_string(store.addons_copy().join(GUIDE)).unwrap(),
        guide("Keep each change small.")
    );
    // The repository's own checkout stays where it was.
    assert_eq!(repo.git(&["rev-parse", "HEAD"]).trim(), head);
}

#[test]
fn a_run_whose_commit_has_broken_add_ons_is_not_created() {
    let repo = Repo::new("start-broken");
    let factory = with_addons();
    fs::create_dir_all(repo.0.join("factory/stages/nowhere")).unwrap();
    fs::write(
        repo.0.join("factory/stages/nowhere/guide-01-lost.md"),
        guide("Lost."),
    )
    .unwrap();
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "-m", "broken"]);
    let head = runtime::start_commit(&repo.0, None).unwrap();
    let keep = runtime::Keep {
        factory: factory.root.clone(),
        ..runtime::Keep::default()
    };
    let new = runtime::NewRun {
        id: "r1",
        factory: &factory,
        factory_ref: "examples/flock-factory",
        input: "An idea.",
        input_file: None,
        ticket: None,
        branch: "factory/r1",
        started_from: None,
        keep: Some(&keep),
        entry: None,
        isolation: None,
    };
    let runs = repo.0.join(".factory/runs");
    let refused = runtime::start(&runs, &new, &repo.0, &head, &runtime::SystemClock)
        .err()
        .unwrap()
        .to_string();
    assert!(
        refused.contains("- factory/stages/nowhere: a folder that names no stage of the factory"),
        "{refused}"
    );
    assert!(!runs.join("r1").exists());
    assert!(repo.git(&["branch", "--list", "factory/r1"]).is_empty());
}

#[test]
fn the_exclude_entry_is_written_once() {
    let repo = Repo::new("exclude");
    let file = repo.0.join(".git/info/exclude");
    fs::write(&file, "# local\n*.log").unwrap();
    exclude_run_directory(&repo.0).unwrap();
    exclude_run_directory(&repo.0).unwrap();
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "# local\n*.log\n.factory/\n"
    );
    let (worktree, _) = repo.worktree();
    exclude_run_directory(&worktree).unwrap();
    assert_eq!(
        fs::read_to_string(&file)
            .unwrap()
            .matches(".factory/")
            .count(),
        1
    );
    assert_eq!(
        repo.git(&["status", "--porcelain"]),
        "",
        "the run directory is no change"
    );
}

#[test]
fn commit_takes_everything_and_never_makes_an_empty_commit() {
    let repo = Repo::new("commit");
    let (worktree, workspace) = repo.worktree();
    let base = workspace.head().unwrap();
    assert_eq!(workspace.commit("nothing").unwrap(), base);
    assert_eq!(git(&worktree, &["rev-list", "--count", "HEAD"]).trim(), "1");

    fs::create_dir_all(worktree.join("src")).unwrap();
    fs::write(worktree.join("src/a.txt"), "a\n").unwrap();
    fs::write(worktree.join("README.md"), "changed\n").unwrap();
    let head = workspace.commit("build round 1").unwrap();
    assert_ne!(head, base);
    assert_eq!(
        git(&worktree, &["log", "-1", "--format=%s %an"]).trim(),
        "build round 1 Test"
    );
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "");
    assert_eq!(workspace.commit("again").unwrap(), head);
    assert_eq!(repo.git(&["rev-parse", "factory/r1"]).trim(), head);
}

#[test]
fn the_runs_diff_ignores_the_users_diff_settings_and_lists_changed_files() {
    let repo = Repo::new("diff");
    let (worktree, workspace) = repo.worktree();
    let base = workspace.head().unwrap();
    // Settings that would change what `everyHunk` reads.
    for (key, value) in [
        ("diff.noprefix", "true"),
        ("diff.context", "0"),
        ("color.diff", "always"),
    ] {
        repo.git(&["config", key, value]);
    }
    let lines: String = (1..=10).map(|n| format!("line {n}\n")).collect();
    fs::write(worktree.join("README.md"), &lines).unwrap();
    let middle = workspace.commit("ten lines").unwrap();
    fs::write(
        worktree.join("README.md"),
        lines.replace("line 5\n", "five\n"),
    )
    .unwrap();
    fs::write(worktree.join("logo.png"), [0u8, 159, 146, 150]).unwrap();
    let head = workspace.commit("one changed").unwrap();

    let diff = orf::parse_unified_diff(&workspace.diff(&middle, &head).unwrap()).unwrap();
    let readme = &diff.files[0];
    assert_eq!(readme.anchor_path(), Some("README.md"));
    assert_eq!(readme.hunks.len(), 1);
    assert_eq!(readme.hunks[0].header, "@@ -2,7 +2,7 @@ line 1");
    assert_eq!(diff.files[1].anchor_path(), Some("logo.png"));
    assert!(diff.files[1].hunks.is_empty());

    assert_eq!(
        workspace.changed_files(&base, &head).unwrap(),
        [
            runtime::ChangedFile {
                path: "README.md".into(),
                lines: Some((10, 1)),
            },
            runtime::ChangedFile {
                path: "logo.png".into(),
                lines: None,
            },
        ]
    );
    // Once the worktree is gone the commits are still read, from the main checkout.
    workspace.finish(false).unwrap();
    assert!(!worktree.exists());
    assert_eq!(workspace.changed_files(&middle, &head).unwrap().len(), 2);
}

#[test]
fn restore_goes_back_to_the_last_commit_and_removes_untracked_files() {
    let repo = Repo::new("restore");
    let (worktree, workspace) = repo.worktree();
    fs::write(worktree.join(".gitignore"), "build/\n").unwrap();
    let head = workspace.commit("ignore build").unwrap();
    fs::write(worktree.join("README.md"), "half done\n").unwrap();
    fs::create_dir_all(worktree.join("new/deep")).unwrap();
    fs::write(worktree.join("new/deep/file.txt"), "x").unwrap();
    fs::create_dir_all(worktree.join("build")).unwrap();
    fs::write(worktree.join("build/cache"), "x").unwrap();

    workspace.restore().unwrap();
    assert_eq!(
        fs::read_to_string(worktree.join("README.md")).unwrap(),
        "product\n"
    );
    assert!(!worktree.join("new").exists());
    assert!(worktree.join("build/cache").exists(), "ignored files stay");
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "");
    assert_eq!(workspace.head().unwrap(), head);
}

// ---- review

#[test]
fn the_review_lives_under_the_runs_ref() {
    let repo = Repo::new("review");
    let review = RefReview::new(&repo.0, "r1").unwrap();
    assert_eq!(review.read().unwrap(), "");
    let diff = json!({ "eid": "r1:diff:1", "type": "diff", "at": "2026-12-18T10:00:00Z",
        "actor": { "name": "factory", "type": "agent" }, "diff": { "base": "a", "head": "a" } });
    review.append(&diff).unwrap();
    review.append(&diff).unwrap();
    let text = review.read().unwrap();
    assert_eq!(text.lines().count(), 1);
    assert_eq!(
        repo.git(&["rev-list", "--count", "refs/orf/r1"]).trim(),
        "1"
    );
    let refused = review.append(&json!({ "eid": "x", "type": "comment" }));
    assert!(refused.is_err());
}

// ---- commands

fn check(worktree: &Path, command: &str, timeout: Option<u64>) -> runtime::CommandResult {
    ShellCommands
        .run(&CommandRequest {
            command: command.to_string(),
            timeout,
            worktree: worktree.to_path_buf(),
            ..CommandRequest::default()
        })
        .unwrap()
}

#[test]
fn a_check_runs_in_the_worktree_with_its_output() {
    let dir = Repo::new("check");
    fs::write(dir.0.join("status.txt"), "ok\n").unwrap();
    let passed = check(
        &dir.0,
        "echo out; echo err >&2; grep -qx ok status.txt",
        None,
    );
    assert!(passed.passed);
    assert_eq!(passed.output, "out\nerr\n");
    let failed = check(&dir.0, "echo nope; exit 3", None);
    assert!(!failed.passed);
    assert_eq!(failed.output, "nope\n");
}

#[test]
fn a_check_gets_the_variables_its_request_sets() {
    let dir = Repo::new("check-env");
    let result = ShellCommands
        .run(&CommandRequest {
            command: "printf '%s' \"$FACTORY_DIR\"".to_string(),
            timeout: None,
            worktree: dir.0.clone(),
            env: vec![("FACTORY_DIR".into(), "/the/factory".into())],
            ..CommandRequest::default()
        })
        .unwrap();
    assert!(result.passed);
    assert_eq!(result.output, "/the/factory");
}

/// An analyser's result is its stdout alone, and one that reads nothing of a long input still
/// ends on its own or at its timeout.
#[test]
fn a_command_with_an_input_reads_it_and_has_its_stdout_apart() {
    let dir = Repo::new("analyser");
    let run = |command: &str, timeout: Option<u64>| {
        ShellCommands
            .run(&CommandRequest {
                command: command.to_string(),
                timeout,
                worktree: dir.0.clone(),
                input: Some("x".repeat(1 << 20)),
                ..CommandRequest::default()
            })
            .unwrap()
    };
    let counted = run("echo counting >&2; wc -c | tr -d ' '", None);
    assert!(counted.passed);
    assert_eq!(counted.stdout, "1048576\n");
    assert_eq!(counted.output, "counting\n");
    let deaf = run("echo done", None);
    assert!(deaf.passed);
    assert_eq!(deaf.stdout, "done\n");
    let late = run("echo half; sleep 30", Some(1));
    assert!(!late.passed);
    assert_eq!(late.stdout, "half\n");
    assert_eq!(
        late.output,
        "timed out after 1 s; its process group was ended\n"
    );
}

#[test]
fn a_check_past_its_timeout_fails_and_its_process_group_ends() {
    let dir = Repo::new("check-timeout");
    let pid_file = dir.0.join("sleeper.pid");
    let started = Instant::now();
    let result = check(
        &dir.0,
        &format!(
            "echo started; sleep 30 & echo $! > {}; wait",
            pid_file.display()
        ),
        Some(1),
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(!result.passed);
    assert_eq!(
        result.output,
        "started\ntimed out after 1 s; its process group was ended\n"
    );
    let sleeper: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(!alive(sleeper));
}

#[test]
fn what_a_check_leaves_running_is_ended_with_it() {
    let dir = Repo::new("check-leftover");
    let pid_file = dir.0.join("sleeper.pid");
    let started = Instant::now();
    let result = check(
        &dir.0,
        &format!(
            "sleep 30 > /dev/null 2>&1 & echo $! > {}",
            pid_file.display()
        ),
        None,
    );
    assert!(result.passed);
    assert!(started.elapsed() < Duration::from_secs(10));
    let sleeper: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(!alive(sleeper));
}

// ---- processes

#[test]
fn ending_a_group_ends_every_process_in_it() {
    let dir = Repo::new("group");
    let pid_file = dir.0.join("inner.pid");
    let mut leader = Command::new("sh")
        .arg("-c")
        .arg(format!("sleep 30 & echo $! > {}; wait", pid_file.display()))
        .process_group(0)
        .spawn()
        .unwrap();
    wait_until("the inner process runs", || {
        fs::read_to_string(&pid_file).is_ok_and(|t| t.ends_with('\n'))
    });
    let inner: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let started = PsProcesses.start_time(leader.id()).unwrap();
    assert!(started.is_some());

    PsProcesses.end_tree(leader.id()).unwrap();
    leader.wait().unwrap();
    assert!(!alive(inner));
    // A group that is gone is no error.
    PsProcesses.end_tree(leader.id()).unwrap();
}

#[test]
fn ending_a_tree_ends_a_child_in_a_session_of_its_own() {
    let dir = Repo::new("tree");
    let pid_file = dir.0.join("inner.pid");
    let mut leader = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "setsid sleep 30 & echo $! > {}; wait",
            pid_file.display()
        ))
        .process_group(0)
        .spawn()
        .unwrap();
    wait_until("the inner process runs", || {
        fs::read_to_string(&pid_file).is_ok_and(|t| t.ends_with('\n'))
    });
    let inner: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    PsProcesses.end_tree(leader.id()).unwrap();
    leader.wait().unwrap();
    assert!(
        !alive(inner),
        "a child outside the worker's group is ended too"
    );
}

// ---- launcher

fn request(dir: &Path, worktree: &Path) -> LaunchRequest {
    LaunchRequest {
        purpose: Purpose::Stage,
        stage: Some("build".into()),
        worker: "builder".into(),
        round: 1,
        input: "Build it.".into(),
        dir: dir.to_path_buf(),
        worktree: worktree.to_path_buf(),
        session: "s-1".into(),
        resume: None,
        questions: false,
        solves: Vec::new(),
        outbox: None,
    }
}

#[test]
fn the_program_gets_the_request_on_stdin_and_its_stdout_is_the_result() {
    let dir = Repo::new("launch");
    let worker = dir.0.join("workers/build-1");
    let request = request(&worker, &dir.0);
    // `cat` answers with the request itself: a JSON object without the result's fields.
    let result = ProgramLauncher::new("cat", Duration::from_secs(10)).launch(&request);
    assert_eq!(result.exit_code, 0);
    assert!(!result.is_error && !result.timed_out);
    assert_eq!(result.structured_output, None);
    assert_eq!(result.command_line.as_deref(), Some("cat"));
    assert!(
        !request.pid_file().exists(),
        "removed once the worker ended"
    );

    let failed = ProgramLauncher::new("false", Duration::from_secs(10)).launch(&request);
    assert_eq!(failed.exit_code, 1);
    let missing = ProgramLauncher::new(dir.0.join("no-such-program"), Duration::from_secs(10))
        .launch(&request);
    assert_eq!(missing.exit_code, 127);
    assert!(missing.is_error);
    let log = fs::read_to_string(worker.join("stderr.log")).unwrap();
    assert!(log.contains("cannot start"), "{log}");
    let request_json: Value = serde_json::to_value(&request).unwrap();
    assert_eq!(request_json["session"], "s-1");
}

#[test]
fn a_worker_past_its_time_limit_gets_sigint_first_and_its_result_is_kept() {
    past_its_time_limit("sigint", runtime::IsolationKind::None);
}

/// Bubblewrap dies of a SIGINT without passing it on; the program inside must get it.
#[test]
fn a_confined_worker_past_its_time_limit_gets_sigint_first_too() {
    if runtime::find_bwrap().is_none() {
        eprintln!(
            "skipped a_confined_worker_past_its_time_limit_gets_sigint_first_too: `bwrap` is not on the PATH"
        );
        return;
    }
    past_its_time_limit("sigint-confined", runtime::IsolationKind::Bwrap);
}

fn past_its_time_limit(name: &str, kind: runtime::IsolationKind) {
    let dir = Repo::new(name);
    let worker = dir.0.join("workers/build-1");
    let script = dir.0.join("worker.sh");
    let left = dir.0.join("left.pid");
    // Like Claude Code: SIGINT still prints a result. Its background child ignores SIGINT
    // and is ended with the group. Its length tells this test's child from another's.
    let seconds = 30 + kind as u32;
    fs::write(
        &script,
        format!(
            "#!/bin/sh\ntrap 'echo \"{{\\\"is_error\\\":true,\\\"structured_output\\\":{{\\\"status\\\":\\\"done\\\",\\\"summary\\\":\\\"cut short\\\"}}}}\"; exit 0' INT\nsleep {seconds} &\necho $! > {}\nwait\n",
            left.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let started = Instant::now();
    let confinement = runtime::Confinement {
        isolation: runtime::Isolation {
            kind,
            ..Default::default()
        },
        ..Default::default()
    };
    let result = ProgramLauncher::new(&script, Duration::from_millis(500))
        .with_confinement(confinement)
        .launch(&request(&worker, &dir.0));
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    assert!(result.timed_out);
    assert_eq!(result.exit_code, 0);
    assert!(result.is_error);
    assert_eq!(
        result.structured_output,
        Some(json!({ "status": "done", "summary": "cut short" }))
    );
    if kind == runtime::IsolationKind::None {
        let pid: u32 = fs::read_to_string(&left).unwrap().trim().parse().unwrap();
        assert!(!alive(pid), "the group was ended after the result");
    } else {
        // Its pid is the sandbox's own, so it is looked for by what it runs.
        let ps = Command::new("ps")
            .args(["-A", "-o", "args="])
            .output()
            .unwrap();
        let running = String::from_utf8_lossy(&ps.stdout).into_owned();
        assert!(
            !running
                .lines()
                .any(|line| line.trim() == format!("sleep {seconds}")),
            "the sandbox was ended after the result"
        );
    }
}

// ---- the quiet point's view of the worktree

#[test]
fn changes_lists_every_kind_of_change_and_reset_undoes_a_workers_commit() {
    let repo = Repo::new("changes");
    let (worktree, workspace) = repo.worktree();
    fs::write(worktree.join("old.txt"), "old\n").unwrap();
    fs::write(worktree.join("gone.txt"), "gone\n").unwrap();
    fs::write(worktree.join(".gitignore"), "build/\n").unwrap();
    let base = workspace.commit("files").unwrap();
    assert_eq!(workspace.changes().unwrap(), Vec::<String>::new());

    fs::write(worktree.join("README.md"), "changed\n").unwrap();
    fs::remove_file(worktree.join("gone.txt")).unwrap();
    git(&worktree, &["mv", "old.txt", "new name.txt"]);
    fs::create_dir_all(worktree.join("src/deep")).unwrap();
    fs::write(worktree.join("src/deep/a.kt"), "a\n").unwrap();
    fs::create_dir_all(worktree.join("build")).unwrap();
    fs::write(worktree.join("build/cache"), "x").unwrap();
    assert_eq!(
        workspace.changes().unwrap(),
        [
            "README.md",
            "gone.txt",
            "new name.txt",
            "old.txt",
            "src/deep/a.kt"
        ]
    );

    // A worker commits: the head moves; reset puts branch and worktree back.
    git(&worktree, &["add", "--all"]);
    git(&worktree, &["commit", "-q", "-m", "mine"]);
    assert_ne!(workspace.head().unwrap(), base);
    workspace.reset(&base).unwrap();
    assert_eq!(workspace.head().unwrap(), base);
    assert_eq!(repo.git(&["rev-parse", "factory/r1"]).trim(), base);
    assert_eq!(workspace.changes().unwrap(), Vec::<String>::new());
    assert!(worktree.join("old.txt").exists());

    // A worker checks out another branch at the same commit: that is a moved head too.
    git(&worktree, &["checkout", "-q", "-b", "elsewhere"]);
    let head = workspace.head().unwrap();
    assert!(
        head.starts_with(&base) && head.contains("refs/heads/elsewhere"),
        "{head}"
    );
    workspace.reset(&base).unwrap();
    assert_eq!(workspace.head().unwrap(), base);
    git(&worktree, &["checkout", "-q", "--detach"]);
    assert!(workspace.head().unwrap().contains("detached"));
    workspace.reset(&base).unwrap();
    assert_eq!(
        git(&worktree, &["branch", "--show-current"]).trim(),
        "factory/r1"
    );
}
