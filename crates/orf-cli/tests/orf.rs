//! The `orf` binary itself; `factory orf` is tested against the same output in crates/cli.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn orf(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_orf"))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn example(file: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../orf/spec/open-review-format/examples")
        .join(file)
        .to_str()
        .unwrap()
        .to_string()
}

#[test]
fn orf_gives_the_same_output_as_factory_orf() {
    let (code, stdout, stderr) = orf(&["check", &example("full.review.jsonl"), "no-open-blocking"]);
    assert_eq!(
        (code, stdout.as_str(), stderr.as_str()),
        (
            1,
            "",
            "no-open-blocking: thread c4 is blocking and open\n\
             no-open-blocking: thread c5 is blocking and open\n"
        )
    );
}

#[test]
fn orf_view_prints_the_example_view() {
    let (code, stdout, stderr) = orf(&["view", &example("rework.review.jsonl")]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        fs::read_to_string(example("rework.review.json")).unwrap()
    );
    assert_eq!(stderr.lines().count(), 2, "{stderr}");
}

#[test]
fn orf_view_folds_several_files_as_one_log() {
    let dir = Repo::new("several");
    let text = fs::read_to_string(example("full.review.jsonl")).unwrap();
    // Events of one instant keep their sources' order, which is by eid: split into a first and
    // a second half, so the halves sort as the log had them, whichever is named first.
    let lines: Vec<&str> = text.lines().collect();
    let (first, second) = lines.split_at(lines.len() / 2);
    let (a, b) = (dir.0.join("a.review.jsonl"), dir.0.join("b.review.jsonl"));
    fs::write(&a, first.join("\n") + "\n").unwrap();
    fs::write(&b, second.join("\n") + "\n").unwrap();
    let (code, stdout, stderr) = orf(&["view", b.to_str().unwrap(), a.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        fs::read_to_string(example("full.review.json")).unwrap()
    );
}

#[test]
fn orf_reads_past_a_line_that_is_not_utf_8() {
    let log = example("invalid/invalid-json-not-utf-8.review.jsonl");
    let view = fs::read_to_string(example("invalid/invalid-json-not-utf-8.review.json")).unwrap();
    let log = log.as_str();
    let dir = Repo::new("not-utf-8");
    let empty = dir.0.join("empty.review.jsonl");
    fs::write(&empty, "").unwrap();
    for args in [&["view", log][..], &["view", log, empty.to_str().unwrap()]] {
        let (code, stdout, stderr) = orf(args);
        assert_eq!(code, 1, "{stderr}");
        assert_eq!(stdout, view);
        assert!(stderr.contains("invalid-json"), "{stderr}");
        assert!(stderr.contains("line 2"), "{stderr}");
    }
}

#[test]
fn orf_view_prints_the_view_also_when_events_were_left_out() {
    let dir = Repo::new("left-out");
    let mut text = fs::read_to_string(example("minimal.review.jsonl")).unwrap();
    // The comment again under another eid: a duplicate id, left out of the view.
    let again = text
        .lines()
        .nth(1)
        .unwrap()
        .replace("\"m2\"", "\"m9\"")
        .replace("10:01", "10:09");
    text.push_str(&again);
    text.push('\n');
    let log = dir.0.join("x.review.jsonl");
    fs::write(&log, text).unwrap();
    let (code, stdout, stderr) = orf(&["view", log.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("error[duplicate-comment-id] event m9"),
        "{stderr}"
    );
    assert_eq!(
        stdout,
        fs::read_to_string(example("minimal.review.json")).unwrap()
    );
}

#[test]
fn tag_below_fails_when_the_tag_has_no_value() {
    // `minimal` carries no `attention` tag: nobody judged it, so the check does not pass.
    let (code, stdout, stderr) = orf(&[
        "check",
        &example("minimal.review.jsonl"),
        "tag-below",
        "attention",
        "0.7",
    ]);
    assert_eq!(
        (code, stdout.as_str(), stderr.as_str()),
        (
            1,
            "",
            "tag-below: attention has no value of this head on the diff or an annotation, nor on an open thread\n"
        )
    );
    // `rework`'s `attention` values are on the diff at the earlier head (stale) and on a
    // resolved thread: none counts. `full` has one that is not below.
    let rework = example("rework.review.jsonl");
    assert_eq!(
        orf(&["check", &rework, "tag-below", "attention", "0.7"]).0,
        1
    );
    let (code, _, stderr) = orf(&[
        "check",
        &example("full.review.jsonl"),
        "tag-below",
        "attention",
        "0.7",
    ]);
    assert_eq!(
        (code, stderr.as_str()),
        (
            1,
            "tag-below: attention by coding-agent@0.3 on comment:c1 is 0.8, not below 0.7\n"
        )
    );
}

#[test]
fn has_tag_passes_when_the_tag_has_a_value_on_the_diff_or_an_open_thread() {
    let (minimal, full, rework) = (
        example("minimal.review.jsonl"),
        example("full.review.jsonl"),
        example("rework.review.jsonl"),
    );
    // `rework` warns about stale reviews; only the check's own lines matter here.
    let check = |log: &str, id: &str| {
        let (code, stdout, stderr) = orf(&["check", log, "has-tag", id]);
        let own: String = stderr
            .lines()
            .filter(|l| !l.starts_with("warning["))
            .map(|l| format!("{l}\n"))
            .collect();
        (code, stdout, own)
    };
    // On the diff, on an open thread, or both.
    for (log, id) in [(&full, "noise"), (&full, "attention")] {
        assert_eq!(
            check(log, id),
            (0, String::new(), String::new()),
            "{log} {id}"
        );
    }
    // Nowhere; only on resolved threads (`rework`'s `noise`); only stale on the diff and on a
    // resolved thread (`rework`'s `attention`); or without a value (`assumption`).
    for (log, id) in [
        (&minimal, "attention"),
        (&rework, "noise"),
        (&rework, "attention"),
        (&full, "assumption"),
    ] {
        assert_eq!(
            check(log, id),
            (
                1,
                String::new(),
                format!(
                    "has-tag: {id} has no value of this head on the diff or an annotation, nor on an open thread\n"
                )
            ),
            "{log} {id}"
        );
    }
}

#[test]
fn every_hunk_names_each_hunk_without_a_grade() {
    let graded = example("graded.review.jsonl");
    let diff = example("graded.diff");
    assert_eq!(
        orf(&["check", &graded, "every-hunk", "risk", "--diff", &diff]),
        (
            1,
            String::new(),
            "every-hunk: src/main/resources/application.yaml @@ -4,3 +4,4 @@\n".to_string()
        )
    );
    // The `full` example has hunks and no `risk` at all.
    let (code, _, stderr) = orf(&[
        "check",
        &example("full.review.jsonl"),
        "every-hunk",
        "risk",
        "--diff",
        &example("full.diff"),
    ]);
    assert_eq!(code, 1);
    assert!(
        stderr.ends_with("every-hunk: risk has no value of this head on the diff\n"),
        "{stderr}"
    );
    // The diff is needed, and must be readable.
    assert_eq!(orf(&["check", &graded, "every-hunk", "risk"]).0, 2);
    assert_eq!(
        orf(&[
            "check",
            &graded,
            "every-hunk",
            "risk",
            "--diff",
            "no-such.diff"
        ])
        .0,
        2
    );
}

#[test]
fn orf_usage_errors_exit_2() {
    assert_eq!(orf(&[]).0, 2);
    assert_eq!(
        orf(&[
            "check",
            &example("full.review.jsonl"),
            "tag-below",
            "risk",
            "2"
        ])
        .0,
        2
    );
    let full = example("full.review.jsonl");
    assert_eq!(orf(&["check", &full, "has-tag"]).0, 2);
    assert_eq!(orf(&["check", &full, "has-tag", "risk", "0.5"]).0, 2);
}

// --- a log under a git ref ---

/// A fresh git repository in the system temp directory (not under `target/`, which sits
/// inside a repository in a checkout), removed when dropped.
struct Repo(PathBuf);

impl Repo {
    fn new(name: &str) -> Repo {
        let repo = Repo::plain(name);
        git(&repo.0, &["init", "-q", "-b", "main"]);
        repo
    }

    fn plain(name: &str) -> Repo {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "orf-cli-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Repo(dir)
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Repo {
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
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// `orf` with git's user and system configuration hidden, so nothing depends on them.
fn orf_in(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_orf"))
        .current_dir(dir)
        .args(args)
        .env("HOME", dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// Each line of the example as its own event file, in order.
fn event_files(repo: &Repo, name: &str) -> Vec<PathBuf> {
    let dir = repo.0.join(format!("events-{name}"));
    fs::create_dir_all(&dir).unwrap();
    fs::read_to_string(example(&format!("{name}.review.jsonl")))
        .unwrap()
        .lines()
        .enumerate()
        .map(|(i, line)| {
            let file = dir.join(format!("{i}.json"));
            fs::write(&file, line).unwrap();
            file
        })
        .collect()
}

#[test]
fn appending_each_example_to_a_ref_gives_its_view() {
    for name in ["minimal", "full", "rework"] {
        let repo = Repo::new(name);
        let events = event_files(&repo, name);
        for event in &events {
            let (code, stdout, stderr) = orf_in(
                &repo.0,
                &[
                    "append",
                    "--ref",
                    "refs/orf/demo",
                    "--repo",
                    repo.path(),
                    event.to_str().unwrap(),
                ],
            );
            assert_eq!(
                (code, stdout.as_str(), stderr.as_str()),
                (0, "", ""),
                "{name}"
            );
        }
        assert_eq!(
            git(&repo.0, &["rev-list", "--count", "refs/orf/demo"]),
            format!("{}\n", events.len())
        );
        let (code, stdout, _) = orf_in(&repo.0, &["view", "--ref", "refs/orf/demo"]);
        assert_eq!(code, 0, "{name}");
        assert_eq!(
            stdout,
            fs::read_to_string(example(&format!("{name}.review.json"))).unwrap()
        );

        let file = example(&format!("{name}.review.jsonl"));
        for check in [
            vec!["no-open-blocking"],
            vec!["tag-below", "attention", "0.7"],
            vec!["has-tag", "noise"],
        ] {
            let mut from_ref = vec!["check", "--ref", "refs/orf/demo"];
            from_ref.extend(&check);
            let mut from_file = vec!["check", file.as_str()];
            from_file.extend(&check);
            assert_eq!(
                orf_in(&repo.0, &from_ref),
                orf(&from_file),
                "{name} {check:?}"
            );
        }
    }
}

#[test]
fn the_files_and_the_index_are_left_alone() {
    let repo = Repo::new("untouched");
    let events = event_files(&repo, "minimal");
    let status = git(&repo.0, &["status", "--porcelain", "--untracked-files=all"]);
    for event in &events {
        orf_in(
            &repo.0,
            &["append", "--ref", "refs/orf/x", event.to_str().unwrap()],
        );
    }
    assert_eq!(
        git(&repo.0, &["status", "--porcelain", "--untracked-files=all"]),
        status
    );
    assert_eq!(
        git(&repo.0, &["for-each-ref", "--format=%(refname)"]),
        "refs/orf/x\n"
    );
}

#[test]
fn a_ref_that_does_not_exist_is_an_empty_log() {
    let repo = Repo::new("empty");
    for args in [
        vec!["view", "--ref", "refs/orf/none"],
        vec!["check", "--ref", "refs/orf/none", "no-open-blocking"],
    ] {
        let (code, stdout, stderr) = orf_in(&repo.0, &args);
        assert_eq!(code, 3, "{args:?}: {stderr}");
        assert_eq!(stdout, "");
    }
    assert_eq!(
        git(&repo.0, &["for-each-ref"]),
        "",
        "reading creates nothing"
    );
}

#[test]
fn a_refused_append_to_a_ref_exits_1_and_moves_nothing() {
    let repo = Repo::new("refused");
    let events = event_files(&repo, "full");
    let first = events[0].to_str().unwrap();
    assert_eq!(
        orf_in(&repo.0, &["append", "--ref", "refs/orf/x", first]).0,
        0
    );
    let before = git(&repo.0, &["rev-parse", "refs/orf/x"]);
    // The last event of `full` targets comments that are not in the log yet.
    let last = events.last().unwrap().to_str().unwrap();
    let (code, _, stderr) = orf_in(&repo.0, &["append", "--ref", "refs/orf/x", last]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.starts_with("error["), "{stderr}");
    // The same event twice: exit 0, no second commit.
    assert_eq!(
        orf_in(&repo.0, &["append", "--ref", "refs/orf/x", first]).0,
        0
    );
    assert_eq!(git(&repo.0, &["rev-parse", "refs/orf/x"]), before);
}

#[test]
fn ref_usage_errors_exit_2() {
    let repo = Repo::new("usage");
    let plain = Repo::plain("not-a-repo");
    let events = event_files(&repo, "minimal");
    let event = events[0].to_str().unwrap();
    let log = example("full.review.jsonl");
    for (args, says) in [
        (vec!["append", event], "--ref"),
        (
            vec!["append", &log, event, "--ref", "refs/orf/x"],
            "not both",
        ),
        (vec!["append", "--repo", repo.path(), &log, event], "--ref"),
        (vec!["view"], "--ref"),
        (
            vec!["view", &log, "--ref", "refs/orf/x"],
            "cannot be used with",
        ),
        (
            vec!["view", &log, "--repo", repo.path()],
            "--repo goes with --ref",
        ),
        (
            vec!["check", &log, "--ref", "refs/orf/x", "no-open-blocking"],
            "cannot be used with",
        ),
        (vec!["check", "--ref", "refs/orf/x"], "COMMAND"),
        (
            vec!["view", "--ref", "refs/heads/main"],
            "branches and tags",
        ),
        (
            vec!["append", "--ref", "refs/tags/v1", event],
            "branches and tags",
        ),
        (vec!["view", "--ref", "orf/x"], "refs/"),
        (vec!["view", "--ref", "refs/orf/a..b"], "check-ref-format"),
        (
            vec!["view", "--ref", "refs/orf/x", "--repo", plain.path()],
            "git init",
        ),
        (
            vec![
                "append",
                "--ref",
                "refs/orf/x",
                "--repo",
                plain.path(),
                event,
            ],
            "git init",
        ),
    ] {
        let (code, stdout, stderr) = orf_in(&repo.0, &args);
        assert_eq!(code, 2, "{args:?}: {stderr}");
        assert_eq!(stdout, "", "{args:?}");
        assert!(stderr.contains(says), "{args:?}: {stderr}");
    }
    assert_eq!(git(&repo.0, &["for-each-ref"]), "", "nothing was written");
    assert_eq!(
        fs::read_dir(&plain.0).unwrap().count(),
        0,
        "nothing was written"
    );
}

#[test]
fn without_git_the_ref_form_says_so_and_exits_2() {
    let repo = Repo::new("no-git");
    let output = Command::new(env!("CARGO_BIN_EXE_orf"))
        .args(["view", "--ref", "refs/orf/x", "--repo", repo.path()])
        .env("PATH", repo.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("install git"), "{stderr}");
}
