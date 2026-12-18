//! Gate checks over a view: `no_open_blocking` and `tag_below` (PROFILE §2).

use std::fs;
use std::path::Path;

use orf::{Failure, no_open_blocking, tag_below};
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
    Failure {
        on: on.into(),
        id: "risk".into(),
        by: by.into(),
        value,
    }
}

#[test]
fn full_example_has_two_open_blocking_threads_and_one_high_attention() {
    let full = example_view("full");
    assert_eq!(no_open_blocking(&full), ["c4", "c5"]);
    assert_eq!(
        tag_below(&full, "attention", 0.7),
        [Failure {
            on: "comment:c1".into(),
            id: "attention".into(),
            by: "coding-agent@0.3".into(),
            value: 0.8
        }]
    );
}

#[test]
fn minimal_and_rework_pass_both_checks() {
    for name in ["minimal", "rework"] {
        let view = example_view(name);
        assert!(no_open_blocking(&view).is_empty(), "{name}");
        assert!(tag_below(&view, "attention", 0.7).is_empty(), "{name}");
    }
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
    assert_eq!(no_open_blocking(&v), ["absent", "open", "null-reply"]);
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
                "orphaned",
                json!({ "status": "orphaned", "tags": [risk("a@1", 0.9)] })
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
        json!([ { "id": "risk", "by": "d@1" } ]),
    );
    // The review in `view` carries risk 0.9 too: reviews don't count.
    assert!(tag_below(&v, "risk", 0.5).is_empty());
    assert_eq!(
        tag_below(&v, "risk", 0.2),
        [failure("comment:open", "a@1", 0.2)]
    );
}

#[test]
fn a_view_without_tags_or_comments_passes() {
    let v = json!({ "format": "open-review-format", "version": "0.1",
                    "diff": { "base": "main", "head": "h1" }, "comments": [] });
    assert!(no_open_blocking(&v).is_empty());
    assert!(tag_below(&v, "risk", 0.0).is_empty());
}

#[test]
fn failure_says_where_by_whom_and_what() {
    assert_eq!(
        failure("comment:c1", "a@1", 0.7).to_string(),
        "risk by a@1 on comment:c1 is 0.7"
    );
}
