//! The ref store: a log under a git ref, one commit per appended event.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use orf::{AppendError, Appended, RefError, RefLog, Rule, Severity, fold, parse_log, to_pretty};
use serde_json::{Value, json};

fn example(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("spec/open-review-format/examples")
        .join(file);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn example_events(name: &str) -> Vec<Value> {
    let (events, diagnostics) = parse_log(&example(&format!("{name}.review.jsonl")));
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    events
}

/// A fresh directory outside any repository, removed when dropped.
///
/// It lives in the system temp directory, not under `target/`: in a checkout `target/` is inside
/// a git repository, so "not a repository" could not be tested there.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "orf-refstore-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    /// A new repository with one commit on `main`, so there is a branch that must not move.
    fn repo(name: &str, format: &str) -> Scratch {
        let scratch = Scratch::new(name);
        git(
            &scratch.0,
            &["init", "-q", "-b", "main", "--object-format", format],
        );
        fs::write(scratch.0.join("README"), "hello\n").unwrap();
        git(&scratch.0, &["add", "README"]);
        git(
            &scratch.0,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        );
        scratch
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

/// Everything outside `refs/orf/`, and the work tree and index, as git reports them.
fn untouched_state(dir: &Path) -> (String, String, String) {
    (
        git(
            dir,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/heads",
                "refs/tags",
            ],
        ),
        git(dir, &["symbolic-ref", "HEAD"]),
        git(dir, &["status", "--porcelain", "--untracked-files=all"]),
    )
}

fn log(repo: &Scratch, name: &str) -> RefLog {
    RefLog::new(&repo.0, name).unwrap_or_else(|e| panic!("{e}"))
}

fn append_ok(log: &RefLog, event: &Value) -> Appended {
    log.append(event).unwrap_or_else(|e| panic!("{e}"))
}

fn human() -> Value {
    json!({ "name": "sjors", "type": "human" })
}

fn diff_event() -> Value {
    json!({ "eid": "e-diff", "type": "diff", "at": "2026-12-18T10:00:00+01:00", "actor": human(),
            "diff": { "base": "main", "head": "abc" } })
}

fn comment(eid: &str, payload: Value) -> Value {
    json!({ "eid": eid, "type": "comment", "at": "2026-12-18T10:01:00+01:00", "actor": human(),
            "comment": payload })
}

/// Check the chain under the ref: one root commit, then one parent each; every tree holds only
/// `review.jsonl`, each commit's log is its parent's plus one line; returns the logs, oldest first.
fn history(dir: &Path, name: &str) -> Vec<String> {
    let commits = lines(&git(dir, &["rev-list", "--reverse", "--parents", name]));
    let mut texts: Vec<String> = Vec::new();
    for (index, line) in commits.iter().enumerate() {
        let ids: Vec<&str> = line.split(' ').collect();
        let parents = &ids[1..];
        match texts.last() {
            None => assert!(parents.is_empty(), "the first commit has no parent: {line}"),
            Some(_) => {
                let previous = commits[index - 1].split(' ').next().unwrap();
                assert_eq!(parents, [previous], "linear history");
            }
        }
        let commit = ids[0];
        assert_eq!(
            git(dir, &["ls-tree", "-r", "--name-only", commit]),
            "review.jsonl\n"
        );
        let text = git(
            dir,
            &["cat-file", "blob", &format!("{commit}:review.jsonl")],
        );
        let before = texts.last().map_or("", String::as_str);
        let added = text
            .strip_prefix(before)
            .unwrap_or_else(|| panic!("commit {commit} rewrote the log"));
        assert_eq!(added.lines().count(), 1, "one event per commit: {added}");
        let event: Value = serde_json::from_str(added).unwrap();
        assert_eq!(
            git(dir, &["log", "-1", "--format=%s", commit]),
            format!(
                "{} {}\n",
                event["type"].as_str().unwrap(),
                event["eid"].as_str().unwrap()
            )
        );
        texts.push(text);
    }
    texts
}

fn replay_examples(format: &str) {
    for name in ["minimal", "full", "rework", "graded"] {
        let repo = Scratch::repo(&format!("{name}-{format}"), format);
        let before = untouched_state(&repo.0);
        let reference = format!("refs/orf/{name}");
        let store = log(&repo, &reference);
        assert_eq!(store.read().unwrap(), None, "no log yet");
        let events = example_events(name);
        for event in &events {
            assert_eq!(
                append_ok(&store, event),
                Appended::Written,
                "{name} {}",
                event["eid"]
            );
        }
        let snapshot = store.read().unwrap().expect("a log");
        let text = example(&format!("{name}.review.jsonl"));
        assert_eq!(snapshot.text, text, "{name}");
        assert_eq!(
            snapshot.commit,
            git(&repo.0, &["rev-parse", &reference]).trim(),
            "{name}"
        );
        assert_eq!(history(&repo.0, &reference).len(), events.len(), "{name}");

        let (events, diagnostics) = parse_log(&snapshot.text);
        assert!(diagnostics.is_empty(), "{name}");
        let folded = fold(&events);
        assert!(
            folded
                .diagnostics
                .iter()
                .all(|d| d.severity() == Severity::Warning),
            "{name}: {:?}",
            folded.diagnostics
        );
        assert_eq!(
            to_pretty(&folded.view.unwrap()),
            example(&format!("{name}.review.json")),
            "{name}"
        );
        assert_eq!(untouched_state(&repo.0), before, "{name}");
    }
}

#[test]
fn replaying_each_example_gives_its_log_view_and_one_commit_per_event() {
    replay_examples("sha1");
}

#[test]
fn the_same_in_a_sha256_repository() {
    replay_examples("sha256");
    let repo = Scratch::repo("sha256-check", "sha256");
    assert_eq!(
        git(&repo.0, &["rev-parse", "--show-object-format"]),
        "sha256\n"
    );
    let store = log(&repo, "refs/orf/x");
    append_ok(&store, &diff_event());
    assert_eq!(store.read().unwrap().unwrap().commit.len(), 64);
}

#[test]
fn commits_carry_the_synthetic_identity_not_the_users() {
    let repo = Scratch::repo("identity", "sha1");
    let store = log(&repo, "refs/orf/x");
    append_ok(&store, &diff_event());
    assert_eq!(
        git(
            &repo.0,
            &[
                "log",
                "-1",
                "--format=%an <%ae>|%cn <%ce>|%G?",
                "refs/orf/x"
            ]
        ),
        "orf <orf@orf.invalid>|orf <orf@orf.invalid>|N\n"
    );
}

#[test]
fn a_refused_event_leaves_the_ref_unchanged() {
    let repo = Scratch::repo("refused", "sha1");
    let store = log(&repo, "refs/orf/x");
    append_ok(&store, &diff_event());
    let before = store.read().unwrap();
    let orphan = comment(
        "e2",
        json!({ "id": "c2", "reply_to": "c1", "body": "Reply." }),
    );
    match store.append(&orphan) {
        Err(AppendError::Refused(diagnostics)) => {
            assert!(
                diagnostics.iter().all(|d| d.rule == Rule::TargetMissing),
                "{diagnostics:?}"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(store.read().unwrap(), before);
    assert_eq!(history(&repo.0, "refs/orf/x").len(), 1);
}

#[test]
fn a_refused_first_event_creates_no_ref() {
    let repo = Scratch::repo("refused-first", "sha1");
    let store = log(&repo, "refs/orf/x");
    let bad = json!({ "eid": "e1", "type": "diff" });
    assert!(matches!(store.append(&bad), Err(AppendError::Refused(_))));
    assert_eq!(store.read().unwrap(), None);
    assert_eq!(git(&repo.0, &["for-each-ref", "refs/orf"]), "");
}

#[test]
fn the_same_event_twice_is_one_commit_and_already_present() {
    let repo = Scratch::repo("twice", "sha1");
    let store = log(&repo, "refs/orf/x");
    assert_eq!(append_ok(&store, &diff_event()), Appended::Written);
    let before = store.read().unwrap();
    assert_eq!(append_ok(&store, &diff_event()), Appended::AlreadyPresent);
    assert_eq!(store.read().unwrap(), before);
    assert_eq!(history(&repo.0, "refs/orf/x").len(), 1);
}

#[test]
fn separate_refs_are_separate_logs() {
    let repo = Scratch::repo("separate", "sha1");
    let a = log(&repo, "refs/orf/a");
    let b = log(&repo, "refs/orf/run/b");
    append_ok(&a, &diff_event());
    assert_eq!(b.read().unwrap(), None);
    // A log takes its `diff` event first; `a`'s does not count for `b`.
    let comment_in_b = comment("e2", json!({ "id": "c1", "body": "Only in b." }));
    assert!(matches!(
        b.append(&comment_in_b),
        Err(AppendError::Refused(_))
    ));
    append_ok(&b, &diff_event());
    append_ok(&b, &comment_in_b);
    assert_eq!(history(&repo.0, "refs/orf/a").len(), 1);
    assert_eq!(history(&repo.0, "refs/orf/run/b").len(), 2);
}

#[test]
fn concurrent_appends_from_threads_lose_nothing() {
    const THREADS: usize = 6;
    const EACH: usize = 5;
    let repo = Scratch::repo("threads", "sha1");
    let before = untouched_state(&repo.0);
    append_ok(&log(&repo, "refs/orf/x"), &diff_event());
    thread::scope(|scope| {
        for t in 0..THREADS {
            let repo = &repo;
            scope.spawn(move || {
                let store = log(repo, "refs/orf/x");
                for i in 0..EACH {
                    let event = comment(
                        &format!("t{t}-{i}"),
                        json!({ "id": format!("c{t}-{i}"), "body": "A finding." }),
                    );
                    assert_eq!(append_ok(&store, &event), Appended::Written);
                }
            });
        }
    });
    let texts = history(&repo.0, "refs/orf/x");
    assert_eq!(texts.len(), 1 + THREADS * EACH);
    let mut eids: Vec<String> = texts
        .last()
        .unwrap()
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["eid"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .filter(|eid| eid != "e-diff")
        .collect();
    eids.sort();
    let mut expected: Vec<String> = (0..THREADS)
        .flat_map(|t| (0..EACH).map(move |i| format!("t{t}-{i}")))
        .collect();
    expected.sort();
    assert_eq!(eids, expected);
    assert_eq!(untouched_state(&repo.0), before);
}

#[test]
fn ref_names_must_be_valid_and_not_a_branch_or_tag() {
    let repo = Scratch::repo("names", "sha1");
    for good in ["refs/orf/x", "refs/orf/run-1/review", "refs/reviews/42"] {
        assert!(RefLog::new(&repo.0, good).is_ok(), "{good}");
    }
    for bad in [
        "orf/x",
        "HEAD",
        "refs/heads/main",
        "refs/heads/orf/x",
        "refs/heads",
        "refs/tags/v1",
        "refs/orf/a..b",
        "refs/orf/x.lock",
        "refs/orf/x y",
        "refs/orf/",
        "refs/orf/*",
        "",
    ] {
        match RefLog::new(&repo.0, bad) {
            Err(RefError::BadName { name, .. }) => assert_eq!(name, bad),
            other => panic!("{bad:?}: expected BadName, got {other:?}"),
        }
    }
    assert_eq!(git(&repo.0, &["for-each-ref", "refs/orf"]), "");
}

#[test]
fn a_directory_outside_any_repository_is_refused() {
    let dir = Scratch::new("plain");
    let inside = Command::new("git")
        .arg("-C")
        .arg(&dir.0)
        .args(["rev-parse", "--git-dir"])
        .output()
        .unwrap();
    assert!(
        !inside.status.success(),
        "precondition: the temp directory is not inside a repository"
    );
    match RefLog::new(&dir.0, "refs/orf/x") {
        Err(error @ RefError::NotARepository { .. }) => {
            assert!(error.to_string().contains("git init"), "{error}");
        }
        other => panic!("expected NotARepository, got {other:?}"),
    }
    let missing = dir.0.join("absent");
    assert!(matches!(
        RefLog::new(&missing, "refs/orf/x"),
        Err(RefError::NotARepository { .. })
    ));
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0, "nothing written");
}

#[test]
fn a_bare_repository_works_too() {
    let dir = Scratch::new("bare");
    git(&dir.0, &["init", "-q", "--bare"]);
    let store = log(&dir, "refs/orf/x");
    append_ok(&store, &diff_event());
    assert_eq!(history(&dir.0, "refs/orf/x").len(), 1);
}

#[test]
fn a_ref_store_error_reads_as_what_to_do() {
    let error = AppendError::Ref(RefError::Contended {
        reference: "refs/orf/x".into(),
        attempts: 10,
        detail: "cannot lock ref".into(),
    });
    let text = error.to_string();
    assert!(text.contains("refs/orf/x") && text.contains("10"), "{text}");
}

/// A batch is one commit, and holds every event or none.
#[test]
fn a_batch_is_one_commit_or_nothing() {
    let repo = Scratch::repo("batch", "sha1");
    let log = log(&repo, "refs/orf/batch");
    append_ok(&log, &diff_event());
    let commits = || {
        lines(&git(
            &repo.0,
            &["log", "--format=%s", "--reverse", "refs/orf/batch"],
        ))
    };
    let note = |n: usize| {
        comment(
            &format!("e-{n}"),
            json!({ "id": format!("c-{n}"), "body": "Look." }),
        )
    };
    // The reply is to a comment of the same batch.
    let reply = comment(
        "e-3",
        json!({ "id": "c-3", "body": "Yes.", "reply_to": "c-2" }),
    );
    let batch = [note(1), note(2), reply];
    assert_eq!(log.append_all(&batch).unwrap(), Appended::Written);
    let before = commits();
    assert_eq!(before, ["diff e-diff", "comment e-1 and 2 more"]);
    assert_eq!(parse_log(&log.read().unwrap().unwrap().text).0.len(), 4);

    let refused = log.append_all(&[
        note(4),
        note(5),
        comment("e-6", json!({ "id": "c-1", "body": "Twice." })),
    ]);
    match refused {
        Err(AppendError::Refused(found)) => assert_eq!(found[0].rule, Rule::DuplicateCommentId),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(commits(), before);

    assert_eq!(log.append_all(&batch).unwrap(), Appended::AlreadyPresent);
    assert_eq!(commits(), before);
}
