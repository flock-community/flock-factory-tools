//! Gate checks over a view: `no_open_blocking`, `tag_below`, `has_tag` and `every_hunk` (PROFILE §2).

use std::fs;
use std::path::Path;

use orf::{Failure, HunkFailure, every_hunk, has_tag, no_open_blocking, tag_below};
use serde_json::{Value, json};

fn example_view(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("spec/open-review-format/examples")
        .join(format!("{name}.review.json"));
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn view(comments: Value, diff_tags: Value) -> Value {
    json!({
        "format": "open-review-format",
        "version": "0.1",
        "diff": { "base": "main", "head": "h1" },
        "reviews": [ { "id": "r1", "author": { "name": "a", "type": "agent" }, "head": "h1",
                       "verdict": "COMMENT", "tags": [ { "id": "risk", "by": "a@1", "value": 0.9 } ] } ],
        "tags": diff_tags,
        "comments": comments
    })
}

fn comment(id: &str, extra: Value) -> Value {
    let mut c = json!({ "id": id, "author": { "name": "a", "type": "agent" }, "body": "b" });
    c.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    c
}

fn risk(by: &str, value: f64) -> Value {
    json!({ "id": "risk", "by": by, "value": value })
}

fn failure(on: &str, by: &str, value: f64) -> Failure {
    Failure::NotBelow {
        on: on.into(),
        id: "risk".into(),
        by: by.into(),
        value,
    }
}

fn no_value(id: &str) -> Failure {
    Failure::NoValue { id: id.into() }
}

#[test]
fn full_example_has_two_open_blocking_threads_and_one_high_attention() {
    let full = example_view("full");
    assert_eq!(no_open_blocking(&full), ["c4", "c5"]);
    assert_eq!(
        tag_below(&full, "attention", 0.7),
        [Failure::NotBelow {
            on: "comment:c1".into(),
            id: "attention".into(),
            by: "coding-agent@0.3".into(),
            value: 0.8
        }]
    );
}

#[test]
fn minimal_and_rework_have_no_open_blocking_thread_and_rework_no_current_attention() {
    for name in ["minimal", "rework"] {
        assert!(no_open_blocking(&example_view(name)).is_empty(), "{name}");
    }
    // Its `attention` on the diff is of the earlier head, and the threads with one are closed.
    assert_eq!(
        tag_below(&example_view("rework"), "attention", 0.7),
        [no_value("attention")]
    );
}

#[test]
fn tag_below_fails_on_a_view_without_the_tag() {
    // `minimal` has no tag at all: nobody judged it, so nothing says it is below.
    let minimal = example_view("minimal");
    assert_eq!(
        tag_below(&minimal, "attention", 0.7),
        [no_value("attention")]
    );
    // `rework` has `attention` values, but none for `risk`.
    assert_eq!(
        tag_below(&example_view("rework"), "risk", 1.0),
        [no_value("risk")]
    );
}

#[test]
fn tag_below_needs_a_value_where_values_count() {
    // The tag without a value, and values only where they don't count: on a closed root, on a
    // reply, on a review (`view` puts 0.9 there), and under another id.
    let v = view(
        json!([
            comment(
                "novalue",
                json!({ "tags": [ { "id": "risk", "by": "a@1" } ] })
            ),
            comment(
                "resolved",
                json!({ "status": "resolved", "tags": [risk("a@1", 0.1)] })
            ),
            comment(
                "reply",
                json!({ "reply_to": "novalue", "tags": [risk("a@1", 0.1)] })
            ),
            comment(
                "other-id",
                json!({ "tags": [ { "id": "risk/x", "by": "a@1", "value": 0.1 } ] })
            )
        ]),
        json!([ { "id": "risk", "by": "d@1" } ]),
    );
    assert_eq!(tag_below(&v, "risk", 0.5), [no_value("risk")]);
    assert_eq!(tag_below(&v, "risk", 1.0), [no_value("risk")]);

    // One value that counts is enough, on the diff or on an open root.
    let on_diff = view(json!([]), json!([risk("d@1", 0.1)]));
    assert!(tag_below(&on_diff, "risk", 0.5).is_empty());
    let on_root = view(
        json!([comment("c1", json!({ "tags": [risk("a@1", 0.1)] }))]),
        json!([]),
    );
    assert!(tag_below(&on_root, "risk", 0.5).is_empty());
}

#[test]
fn no_open_blocking_counts_open_blocking_roots_only() {
    let v = view(
        json!([
            comment("absent", json!({ "blocking": true })),
            comment("open", json!({ "blocking": true, "status": "open" })),
            comment(
                "resolved",
                json!({ "blocking": true, "status": "resolved" })
            ),
            comment(
                "wontfix",
                json!({ "blocking": true, "status": "wontfix", "status_reason": "r" })
            ),
            comment(
                "orphaned",
                json!({ "blocking": true, "status": "orphaned" })
            ),
            comment("optional", json!({ "blocking": false })),
            comment("unstated", json!({})),
            // A reply can't carry `blocking`, but if a view did, the reply is still no thread.
            comment("reply", json!({ "reply_to": "unstated", "blocking": true })),
            comment("null-reply", json!({ "reply_to": null, "blocking": true }))
        ]),
        json!([]),
    );
    // An orphaned thread lost its place; it was not dealt with.
    assert_eq!(
        no_open_blocking(&v),
        ["absent", "open", "orphaned", "null-reply"]
    );
}

#[test]
fn tag_below_is_strict_and_counts_every_by_and_the_diff() {
    let v = view(
        json!([comment(
            "c1",
            json!({ "tags": [risk("a@1", 0.5), risk("b@1", 0.49), risk("c@1", 0.7)] })
        ),]),
        json!([risk("d@1", 0.5), risk("e@1", 0.1)]),
    );
    assert_eq!(
        tag_below(&v, "risk", 0.5),
        [
            failure("diff", "d@1", 0.5),
            failure("comment:c1", "a@1", 0.5),
            failure("comment:c1", "c@1", 0.7)
        ]
    );
    assert!(tag_below(&v, "risk", 0.71).is_empty());
}

#[test]
fn tag_below_ignores_what_does_not_count() {
    let v = view(
        json!([
            comment(
                "novalue",
                json!({ "tags": [ { "id": "risk", "by": "a@1" } ] })
            ),
            comment(
                "other-id",
                json!({ "tags": [ { "id": "risk/x", "by": "a@1", "value": 0.9 },
                                                   { "id": "security/risk", "by": "a@1", "value": 0.9 } ] })
            ),
            comment(
                "resolved",
                json!({ "status": "resolved", "tags": [risk("a@1", 0.9)] })
            ),
            comment(
                "wontfix",
                json!({ "status": "wontfix", "status_reason": "r", "tags": [risk("a@1", 0.9)] })
            ),
            comment(
                "stale-annotation",
                json!({ "body": "", "tags": [ { "id": "risk", "by": "a@1", "value": 0.9, "head": "h0" } ] })
            ),
            comment(
                "reply",
                json!({ "reply_to": "novalue", "tags": [risk("a@1", 0.9)] })
            ),
            comment(
                "open",
                json!({ "status": "open", "tags": [risk("a@1", 0.2)] })
            )
        ]),
        json!([
            { "id": "risk", "by": "d@1" },
            { "id": "risk", "by": "e@1", "value": 0.9, "head": "h0" }
        ]),
    );
    // The review in `view` carries risk 0.9 too: reviews don't count. Neither do grades of
    // an earlier head, on the diff or on an annotation.
    assert!(tag_below(&v, "risk", 0.5).is_empty());
    assert_eq!(
        tag_below(&v, "risk", 0.2),
        [failure("comment:open", "a@1", 0.2)]
    );
}

#[test]
fn tag_below_counts_current_annotations_and_orphaned_threads() {
    let v = view(
        json!([
            comment(
                "grade",
                json!({ "body": "", "tags": [ { "id": "risk", "by": "a@1", "value": 0.6, "head": "h1" } ] })
            ),
            comment("no-head", json!({ "body": "", "tags": [risk("b@1", 0.7)] })),
            comment(
                "orphaned",
                json!({ "status": "orphaned", "tags": [risk("c@1", 0.8)] })
            )
        ]),
        json!([]),
    );
    assert_eq!(
        tag_below(&v, "risk", 0.5),
        [
            failure("comment:grade", "a@1", 0.6),
            failure("comment:no-head", "b@1", 0.7),
            failure("comment:orphaned", "c@1", 0.8)
        ]
    );
    // An annotation is no thread, so it is never an open blocking one.
    assert!(no_open_blocking(&v).is_empty());
}

#[test]
fn a_view_without_tags_or_comments_has_no_open_thread_and_no_value() {
    let v = json!({ "format": "open-review-format", "version": "0.1",
                    "diff": { "base": "main", "head": "h1" }, "comments": [] });
    assert!(no_open_blocking(&v).is_empty());
    assert_eq!(tag_below(&v, "risk", 0.0), [no_value("risk")]);
    assert_eq!(tag_below(&v, "risk", 1.0), [no_value("risk")]);
}

#[test]
fn failure_says_where_by_whom_and_what() {
    assert_eq!(
        failure("comment:c1", "a@1", 0.7).to_string(),
        "risk by a@1 on comment:c1 is 0.7"
    );
    assert_eq!(
        no_value("risk").to_string(),
        "risk has no value of this head on the diff or an annotation, nor on an open thread"
    );
}

#[test]
fn has_tag_needs_one_value_where_tag_below_reads_them() {
    // Values only where they don't count, as in `tag_below_needs_a_value_where_values_count`.
    let none = view(
        json!([
            comment(
                "novalue",
                json!({ "tags": [ { "id": "risk", "by": "a@1" } ] })
            ),
            comment(
                "resolved",
                json!({ "status": "resolved", "tags": [risk("a@1", 0.1)] })
            ),
            comment(
                "reply",
                json!({ "reply_to": "novalue", "tags": [risk("a@1", 0.1)] })
            ),
            comment(
                "other-id",
                json!({ "tags": [ { "id": "risk/x", "by": "a@1", "value": 0.1 } ] })
            )
        ]),
        json!([ { "id": "risk", "by": "d@1" } ]),
    );
    assert!(!has_tag(&none, "risk"));
    assert!(!has_tag(&example_view("minimal"), "attention"));

    // Any value counts, however high, on the diff or on an open root.
    assert!(has_tag(&view(json!([]), json!([risk("d@1", 1.0)])), "risk"));
    let on_root = view(
        json!([comment("c1", json!({ "tags": [risk("a@1", 0.9)] }))]),
        json!([]),
    );
    assert!(has_tag(&on_root, "risk"));
    assert!(has_tag(&example_view("full"), "attention"));
}

fn example_diff(name: &str) -> orf::UnifiedDiff {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("spec/open-review-format/examples")
        .join(format!("{name}.diff"));
    orf::parse_unified_diff(&fs::read_to_string(path).unwrap()).unwrap()
}

fn ungraded(path: &str, header: &str) -> HunkFailure {
    HunkFailure::Ungraded {
        path: path.into(),
        header: header.into(),
    }
}

/// An annotation: empty body, no kind, a tag of head `h1` unless the tag names another.
fn grade(id: &str, path: &str, side: &str, line: u64, tag: Value) -> Value {
    json!({ "id": id, "author": { "name": "a", "type": "agent" }, "body": "",
            "path": path, "side": side, "line": line, "tags": [tag] })
}

fn current(value: f64) -> Value {
    json!({ "id": "risk", "by": "a@1", "value": value, "head": "h1" })
}

const TWO_FILES: &str = "\
diff --git a/a.kt b/a.kt
--- a/a.kt
+++ b/a.kt
@@ -1,3 +1,3 @@ fun a()
 one
-two
+deux
 three
@@ -10,2 +10,3 @@
 ten
+ten and a half
 eleven
diff --git a/b.kt b/b.kt
deleted file mode 100644
--- a/b.kt
+++ /dev/null
@@ -1,2 +0,0 @@
-gone
-too
diff --git a/logo.png b/logo.png
Binary files a/logo.png and b/logo.png differ
";

#[test]
fn every_hunk_names_the_graded_examples_ungraded_hunk() {
    let view = example_view("graded");
    assert_eq!(
        every_hunk(&view, &example_diff("graded"), "risk"),
        [ungraded(
            "src/main/resources/application.yaml",
            "@@ -4,3 +4,4 @@"
        )]
    );
    assert_eq!(
        ungraded("src/main/resources/application.yaml", "@@ -4,3 +4,4 @@").to_string(),
        "src/main/resources/application.yaml @@ -4,3 +4,4 @@"
    );
}

#[test]
fn every_hunk_needs_a_current_grade_on_a_line_of_the_hunk_on_its_side() {
    let diff = orf::parse_unified_diff(TWO_FILES).unwrap();
    let all = || {
        vec![
            grade("g1", "a.kt", "LEFT", 2, current(0.2)),
            grade("g2", "a.kt", "RIGHT", 11, current(0.4)),
            grade("g3", "b.kt", "LEFT", 1, current(0.1)),
        ]
    };
    let diff_tag = json!([current(0.4)]);
    // Every hunk graded and the diff at the highest: passes; the binary file needs nothing.
    assert_eq!(
        every_hunk(&view(json!(all()), diff_tag.clone()), &diff, "risk"),
        []
    );
    // Two grades on one hunk are still one graded hunk.
    let mut twice = all();
    twice.push(grade("g4", "a.kt", "RIGHT", 2, current(0.3)));
    assert_eq!(
        every_hunk(&view(json!(twice), diff_tag.clone()), &diff, "risk"),
        []
    );
    for (why, replaced) in [
        (
            "stale",
            grade(
                "x",
                "a.kt",
                "RIGHT",
                11,
                json!({ "id": "risk", "by": "a@1", "value": 0.4, "head": "h0" }),
            ),
        ),
        (
            "no value",
            grade(
                "x",
                "a.kt",
                "RIGHT",
                11,
                json!({ "id": "risk", "by": "a@1" }),
            ),
        ),
        (
            "another tag",
            grade(
                "x",
                "a.kt",
                "RIGHT",
                11,
                json!({ "id": "attention", "by": "a@1", "value": 0.4 }),
            ),
        ),
        // Line 11 on the old side is outside the second hunk (it shows old 10 and 11, but
        // `LEFT` 12 is not there).
        ("other side", grade("x", "a.kt", "LEFT", 12, current(0.4))),
        (
            "between hunks",
            grade("x", "a.kt", "RIGHT", 6, current(0.4)),
        ),
        ("other file", grade("x", "c.kt", "RIGHT", 11, current(0.4))),
        (
            "a thread",
            json!({ "id": "x", "author": { "name": "a", "type": "agent" }, "body": "Look.",
                    "kind": "attention", "path": "a.kt", "side": "RIGHT", "line": 11,
                    "tags": [current(0.4)] }),
        ),
    ] {
        let mut comments = all();
        comments[1] = replaced;
        assert_eq!(
            every_hunk(&view(json!(comments), diff_tag.clone()), &diff, "risk"),
            [ungraded("a.kt", "@@ -10,2 +10,3 @@")],
            "{why}"
        );
    }
}

#[test]
fn every_hunk_needs_a_current_value_on_the_diff_not_below_the_highest_grade() {
    let diff = orf::parse_unified_diff(TWO_FILES).unwrap();
    let comments = json!([
        grade("g1", "a.kt", "LEFT", 2, current(0.2)),
        grade("g2", "a.kt", "RIGHT", 11, current(0.6)),
        grade("g3", "b.kt", "LEFT", 1, current(0.1)),
    ]);
    let below = HunkFailure::DiffBelow {
        id: "risk".into(),
        highest: Some(0.6),
        diff: Some(0.5),
    };
    assert_eq!(
        every_hunk(
            &view(comments.clone(), json!([current(0.5)])),
            &diff,
            "risk"
        ),
        std::slice::from_ref(&below)
    );
    assert_eq!(
        below.to_string(),
        "risk on the diff is at most 0.5, below the highest hunk grade 0.6"
    );
    // The highest current value on the diff counts; a stale one doesn't.
    assert_eq!(
        every_hunk(
            &view(comments.clone(), json!([current(0.5), current(0.6)])),
            &diff,
            "risk"
        ),
        []
    );
    let stale = json!([{ "id": "risk", "by": "a@1", "value": 0.9, "head": "h0" }]);
    let none = HunkFailure::DiffBelow {
        id: "risk".into(),
        highest: Some(0.6),
        diff: None,
    };
    assert_eq!(
        every_hunk(&view(comments, stale), &diff, "risk"),
        std::slice::from_ref(&none)
    );
    assert_eq!(
        none.to_string(),
        "risk has no value of this head on the diff"
    );
    // Without hunks only the diff's value is needed.
    let empty = orf::parse_unified_diff("").unwrap();
    assert_eq!(
        every_hunk(&view(json!([]), json!([current(0.0)])), &empty, "risk"),
        []
    );
    assert_eq!(
        every_hunk(&view(json!([]), json!([])), &empty, "risk"),
        [HunkFailure::DiffBelow {
            id: "risk".into(),
            highest: None,
            diff: None
        }]
    );
}
