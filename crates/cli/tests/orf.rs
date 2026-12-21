//! `factory orf …` end to end: the real binary, its output and its exit codes.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;

use serde_json::{Value, json};

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run_binary(binary: &Path, args: &[&str]) -> Output {
    let output = Command::new(binary)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("{}: {e}", binary.display()));
    Output {
        code: output.status.code().expect("exited, not killed"),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

fn factory_orf(args: &[&str]) -> Output {
    let mut all = vec!["orf"];
    all.extend_from_slice(args);
    run_binary(Path::new(env!("CARGO_BIN_EXE_factory")), &all)
}

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../orf/spec/open-review-format/examples")
}

fn example(file: &str) -> String {
    examples().join(file).to_str().unwrap().to_string()
}

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap()
}

fn scratch(name: &str) -> common::Scratch {
    common::Scratch::new("cli", name)
}

/// A log file in a scratch directory of its own, which goes when the log does.
struct Log {
    _dir: common::Scratch,
    file: PathBuf,
}

impl std::ops::Deref for Log {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.file
    }
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn line(event: &Value) -> String {
    format!("{}\n", serde_json::to_string(event).unwrap())
}

fn human() -> Value {
    json!({ "name": "sjors", "type": "human" })
}

fn diff_event() -> Value {
    json!({ "eid": "e1", "type": "diff", "at": "2026-12-18T10:00:00+01:00", "actor": human(),
            "diff": { "base": "main", "head": "abc" } })
}

fn comment_event(eid: &str, id: &str, actor: Value, extra: Value) -> Value {
    let mut comment = json!({ "id": id, "body": "A finding." });
    comment
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    json!({ "eid": eid, "type": "comment", "at": "2026-12-18T10:01:00+01:00", "actor": actor,
            "comment": comment })
}

/// A log file in a fresh directory holding these lines verbatim.
fn log_with(name: &str, text: &str) -> Log {
    let dir = scratch(name);
    let file = dir.join("r.review.jsonl");
    fs::write(&file, text).unwrap();
    Log { _dir: dir, file }
}

fn invalid_log() -> Log {
    let c1 = comment_event("e2", "c1", human(), json!({}));
    let again = comment_event("e3", "c1", human(), json!({}));
    log_with(
        "invalid",
        &format!("{}{}{}", line(&diff_event()), line(&c1), line(&again)),
    )
}

fn incomplete_log() -> Log {
    log_with(
        "incomplete",
        &line(&comment_event("e2", "c1", human(), json!({}))),
    )
}

// --- view ---

#[test]
fn view_prints_each_example_view_byte_for_byte() {
    for name in ["minimal", "full", "rework"] {
        let out = factory_orf(&["view", &example(&format!("{name}.review.jsonl"))]);
        assert_eq!(out.code, 0, "{name}: {}", out.stderr);
        assert_eq!(
            out.stdout,
            read(&example(&format!("{name}.review.json"))),
            "{name}"
        );
        let warnings: Vec<&str> = out.stderr.lines().collect();
        if name == "rework" {
            assert_eq!(warnings.len(), 2, "{warnings:?}");
            assert!(
                warnings
                    .iter()
                    .all(|w| w.starts_with("warning[stale-review] ")),
                "{warnings:?}"
            );
        } else {
            assert!(warnings.is_empty(), "{name}: {warnings:?}");
        }
    }
}

#[test]
fn view_with_diff_checks_anchors() {
    for name in ["full", "rework"] {
        let out = factory_orf(&[
            "view",
            &example(&format!("{name}.review.jsonl")),
            "--diff",
            &example(&format!("{name}.diff")),
        ]);
        assert_eq!(out.code, 0, "{name}: {}", out.stderr);
        assert_eq!(out.stdout, read(&example(&format!("{name}.review.json"))));
    }

    let outside = comment_event(
        "e99",
        "c99",
        human(),
        json!({ "path": "src/main/kotlin/Elsewhere.kt", "side": "RIGHT", "line": 3 }),
    );
    let log = log_with(
        "outside",
        &format!("{}{}", read(&example("full.review.jsonl")), line(&outside)),
    );
    let out = factory_orf(&["view", path(&log), "--diff", &example("full.diff")]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert!(
        out.stderr.contains("error[path-not-in-diff] "),
        "{}",
        out.stderr
    );
    // Without --diff the same log is a valid view, and it is the one printed with the error.
    let plain = factory_orf(&["view", path(&log)]);
    assert_eq!(plain.code, 0);
    assert_eq!(
        out.stdout, plain.stdout,
        "the view is printed also with errors"
    );
}

#[test]
fn view_exits_1_on_errors_and_prints_the_view_without_what_was_left_out() {
    let out = factory_orf(&["view", path(&invalid_log())]);
    assert_eq!(out.code, 1);
    let view: serde_json::Value = serde_json::from_str(&out.stdout).expect("the view");
    assert_eq!(view["format"], "open-review-format");
    assert!(
        out.stderr.starts_with("error[duplicate-comment-id] "),
        "{}",
        out.stderr
    );
}

#[test]
fn view_exits_2_on_usage_and_io_problems() {
    let dir = scratch("missing");
    let missing = dir.join("absent.review.jsonl");
    for args in [
        vec!["view", path(&missing)],
        vec!["view"],
        vec![
            "view",
            &example("full.review.jsonl"),
            "--diff",
            path(&missing),
        ],
    ] {
        let out = factory_orf(&args);
        assert_eq!(out.code, 2, "{args:?}: {}", out.stderr);
        assert_eq!(out.stdout, "", "{args:?}");
    }
    let bad_dir = scratch("baddiff");
    let bad_diff = bad_dir.join("bad.diff");
    fs::write(&bad_diff, "--- a/x.kt\n+++ b/x.kt\n@@ not a hunk header\n").unwrap();
    let out = factory_orf(&[
        "view",
        &example("full.review.jsonl"),
        "--diff",
        path(&bad_diff),
    ]);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert_eq!(out.stdout, "");
}

#[test]
fn view_exits_3_when_the_log_has_no_diff_event() {
    let out = factory_orf(&["view", path(&incomplete_log())]);
    assert_eq!(out.code, 3, "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert!(out.stderr.contains("no `diff` event"), "{}", out.stderr);
}

// --- check ---

#[test]
fn check_passes_with_exit_0() {
    for name in ["minimal", "rework"] {
        let log = example(&format!("{name}.review.jsonl"));
        assert_eq!(factory_orf(&["check", &log, "no-open-blocking"]).code, 0);
    }
    // `full`'s `noise` 0.1 is on an open thread; `rework`'s `attention` is stale or closed.
    let full = example("full.review.jsonl");
    assert_eq!(
        factory_orf(&["check", &full, "tag-below", "noise", "0.7"]).code,
        0
    );
}

#[test]
fn tag_below_fails_when_the_tag_has_no_value() {
    let minimal = example("minimal.review.jsonl");
    let out = factory_orf(&["check", &minimal, "tag-below", "attention", "0.7"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "tag-below: attention has no value of this head on the diff or an annotation, nor on an open thread\n"
    );
}

#[test]
fn has_tag_passes_through_to_orf() {
    let full = example("full.review.jsonl");
    let out = factory_orf(&["check", &full, "has-tag", "noise"]);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    let rework = example("rework.review.jsonl");
    let out = factory_orf(&["check", &rework, "has-tag", "noise"]);
    assert_eq!(out.code, 1);
    assert!(
        out.stderr
            .ends_with("\nhas-tag: noise has no value of this head on the diff or an annotation, nor on an open thread\n"),
        "{}",
        out.stderr
    );
}

#[test]
fn failed_checks_exit_1_and_list_the_failures() {
    let full = example("full.review.jsonl");
    let out = factory_orf(&["check", &full, "no-open-blocking"]);
    assert_eq!(out.code, 1);
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "no-open-blocking: thread c4 is blocking and open\n\
         no-open-blocking: thread c5 is blocking and open\n"
    );

    let out = factory_orf(&["check", &full, "tag-below", "attention", "0.7"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "tag-below: attention by coding-agent@0.3 on comment:c1 is 0.8, not below 0.7\n"
    );
}

#[test]
fn check_exits_1_on_an_invalid_log() {
    let out = factory_orf(&["check", path(&invalid_log()), "no-open-blocking"]);
    assert_eq!(out.code, 1);
    assert!(
        out.stderr.starts_with("error[duplicate-comment-id] "),
        "{}",
        out.stderr
    );
}

#[test]
fn check_exits_2_on_usage_and_io_problems() {
    let full = example("full.review.jsonl");
    let dir = scratch("missing");
    let missing = dir.join("absent.review.jsonl");
    for args in [
        vec!["check", path(&missing), "no-open-blocking"],
        vec!["check", &full],
        vec!["check", &full, "everything-fine"],
        vec!["check", &full, "tag-below", "attention"],
        vec!["check", &full, "tag-below", "attention", "high"],
        vec!["check", &full, "tag-below", "attention", "1.5"],
        vec!["check", &full, "tag-below", "attention", "-0.1"],
        vec!["check", &full, "tag-below", "attention", "NaN"],
        vec!["check", &full, "has-tag"],
    ] {
        let out = factory_orf(&args);
        assert_eq!(out.code, 2, "{args:?}: {}", out.stderr);
        assert_eq!(out.stdout, "", "{args:?}");
    }
    // Both ends are valid thresholds: everything is at least 0, nothing reaches 1.
    assert_eq!(
        factory_orf(&["check", &full, "tag-below", "attention", "0"]).code,
        1
    );
    assert_eq!(
        factory_orf(&["check", &full, "tag-below", "attention", "1"]).code,
        0
    );
}

#[test]
fn check_exits_3_when_the_log_has_no_diff_event() {
    let log = incomplete_log();
    assert_eq!(
        factory_orf(&["check", path(&log), "no-open-blocking"]).code,
        3
    );
    assert_eq!(
        factory_orf(&["check", path(&log), "tag-below", "risk", "0.5"]).code,
        3
    );
}

// --- append ---

fn event_file(dir: &Path, name: &str, event: &Value) -> PathBuf {
    let file = dir.join(name);
    fs::write(&file, serde_json::to_string_pretty(event).unwrap()).unwrap();
    file
}

#[test]
fn append_prints_nothing_and_writes_one_line() {
    let dir = scratch("append");
    let log = dir.join("r.review.jsonl");
    let event = event_file(&dir, "diff.json", &diff_event());
    let out = factory_orf(&["append", path(&log), path(&event)]);
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "", "")
    );
    assert_eq!(read(path(&log)), line(&diff_event()));
    // The same event again is already there: still exit 0, nothing written.
    assert_eq!(factory_orf(&["append", path(&log), path(&event)]).code, 0);
    assert_eq!(read(path(&log)), line(&diff_event()));
}

#[test]
fn a_refused_append_exits_1_names_the_rule_and_leaves_the_file_unchanged() {
    let dir = scratch("refused");
    let agent = |name: &str| json!({ "name": name, "type": "agent" });
    let root = comment_event(
        "e2",
        "c1",
        agent("security-review"),
        json!({ "blocking": true }),
    );
    let log = dir.join("r.review.jsonl");
    let before = format!("{}{}", line(&diff_event()), line(&root));
    fs::write(&log, &before).unwrap();
    let close = json!({ "eid": "e3", "type": "status", "at": "2026-12-18T10:02:00+01:00",
                        "actor": agent("coding-agent"), "comment": "c1", "status": "resolved" });
    let event = event_file(&dir, "close.json", &close);
    let out = factory_orf(&["append", path(&log), path(&event)]);
    assert_eq!(out.code, 1);
    assert_eq!(out.stdout, "");
    assert!(
        out.stderr
            .starts_with("error[close-not-allowed] event e3: "),
        "{}",
        out.stderr
    );
    assert_eq!(read(path(&log)), before);
}

#[test]
fn append_exits_2_on_usage_and_io_problems() {
    let dir = scratch("append-io");
    let log = dir.join("r.review.jsonl");
    let good = event_file(&dir, "diff.json", &diff_event());
    let not_json = dir.join("not.json");
    fs::write(&not_json, "{ not json").unwrap();
    let two = dir.join("two.json");
    fs::write(
        &two,
        format!("{}{}", line(&diff_event()), line(&diff_event())),
    )
    .unwrap();
    let no_dir = dir.join("missing").join("r.review.jsonl");
    for args in [
        vec!["append", path(&log), path(&dir.join("absent.json"))],
        vec!["append", path(&log), path(&not_json)],
        vec!["append", path(&log), path(&two)],
        vec!["append", path(&no_dir), path(&good)],
        vec!["append", path(&log)],
    ] {
        let out = factory_orf(&args);
        assert_eq!(out.code, 2, "{args:?}: {}", out.stderr);
        assert_eq!(out.stdout, "", "{args:?}");
    }
    assert!(!log.exists(), "nothing was appended");
}

#[test]
fn append_never_exits_3_a_log_without_diff_takes_only_a_diff() {
    let dir = scratch("append-incomplete");
    let log = dir.join("r.review.jsonl");
    let event = event_file(
        &dir,
        "c1.json",
        &comment_event("e2", "c1", human(), json!({})),
    );
    let out = factory_orf(&["append", path(&log), path(&event)]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert!(
        out.stderr.contains("error[target-missing] "),
        "{}",
        out.stderr
    );
    assert_eq!(factory_orf(&["view", path(&log)]).code, 3);
    let diff = event_file(&dir, "diff.json", &diff_event());
    assert_eq!(factory_orf(&["append", path(&log), path(&diff)]).code, 0);
    assert_eq!(factory_orf(&["append", path(&log), path(&event)]).code, 0);
    assert_eq!(factory_orf(&["view", path(&log)]).code, 0);
}

#[test]
fn concurrent_appends_from_processes_never_interleave() {
    const PROCESSES: usize = 8;
    const EACH: usize = 10;
    let dir = scratch("processes");
    let log = dir.join("r.review.jsonl");
    fs::write(&log, line(&diff_event())).unwrap();
    thread::scope(|scope| {
        for p in 0..PROCESSES {
            let (dir, log) = (&dir, &log);
            scope.spawn(move || {
                for i in 0..EACH {
                    let actor = json!({ "name": format!("worker-{p}"), "type": "agent" });
                    let event = comment_event(
                        &format!("p{p}-{i}"),
                        &format!("c{p}-{i}"),
                        actor,
                        json!({ "body": "x".repeat(500) }),
                    );
                    let file = event_file(dir, &format!("p{p}-{i}.json"), &event);
                    let out = factory_orf(&["append", path(log), path(&file)]);
                    assert_eq!(out.code, 0, "{}", out.stderr);
                }
            });
        }
    });
    let text = read(path(&log));
    let mut eids: Vec<String> = text
        .lines()
        .map(|l| {
            let event: Value = serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}"));
            event["eid"].as_str().unwrap().to_string()
        })
        .filter(|eid| eid != "e1")
        .collect();
    eids.sort();
    let mut expected: Vec<String> = (0..PROCESSES)
        .flat_map(|p| (0..EACH).map(move |i| format!("p{p}-{i}")))
        .collect();
    expected.sort();
    assert_eq!(eids, expected);
    let out = factory_orf(&["view", path(&log)]);
    assert_eq!(out.code, 0, "{}", out.stderr);
}

// --- the two front ends ---

/// The same expectations as `orf`'s own test in crates/orf-cli/tests/orf.rs, so both front
/// ends give this exact output.
#[test]
fn factory_orf_gives_the_same_output_as_orf() {
    let out = factory_orf(&["check", &example("full.review.jsonl"), "no-open-blocking"]);
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (
            1,
            "",
            "no-open-blocking: thread c4 is blocking and open\n\
             no-open-blocking: thread c5 is blocking and open\n"
        )
    );
}

// --- a log under a git ref ---

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn factory_orf_passes_ref_logs_through() {
    let repo = common::Scratch::new("factory-orf", "ref");
    git(&repo, &["init", "-q"]);
    let dir = path(&repo);
    let text = read(&example("full.review.jsonl"));
    for (i, event) in text.lines().enumerate() {
        let file = repo.join(format!("{i}.json"));
        fs::write(&file, event).unwrap();
        let out = factory_orf(&[
            "append",
            "--ref",
            "refs/orf/demo",
            "--repo",
            dir,
            path(&file),
        ]);
        assert_eq!(out.code, 0, "{}", out.stderr);
    }
    let out = factory_orf(&["view", "--ref", "refs/orf/demo", "--repo", dir]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, read(&example("full.review.json")));
    assert_eq!(
        git(&repo, &["rev-list", "--count", "refs/orf/demo"]),
        format!("{}\n", text.lines().count())
    );
    let out = factory_orf(&[
        "check",
        "--ref",
        "refs/orf/demo",
        "--repo",
        dir,
        "no-open-blocking",
    ]);
    assert_eq!(out.code, 1);
    assert_eq!(
        factory_orf(&["view", "--ref", "refs/orf/none", "--repo", dir]).code,
        3
    );
    for args in [
        vec!["view", "--ref", "refs/heads/main", "--repo", dir],
        vec![
            "view",
            &example("full.review.jsonl"),
            "--ref",
            "refs/orf/demo",
        ],
        vec!["append", "--ref", "refs/orf/demo"],
    ] {
        assert_eq!(factory_orf(&args).code, 2, "{args:?}");
    }
}
