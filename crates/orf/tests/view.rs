//! View validation: boundaries of every semantic rule, and the spec examples as positives.

use std::fs;
use std::path::Path;

use orf::{Diagnostic, Rule, Severity, validate_view};
use serde_json::{Value, json};

const NAMES: [&str; 4] = ["minimal", "full", "rework", "graded"];
const CORE: [&str; 6] = [
    "assumption",
    "untested",
    "attention",
    "risk",
    "confidence",
    "noise",
];

fn example(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "spec/open-review-format/examples/{name}.review.json"
    ));
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn author() -> Value {
    json!({ "name": "sjors", "type": "human" })
}

fn comment(id: &str, extra: Value) -> Value {
    let mut c = json!({ "id": id, "author": author(), "body": "b" });
    c.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    c
}

fn review(id: &str, head: &str) -> Value {
    json!({ "id": id, "author": author(), "head": head, "verdict": "COMMENT" })
}

fn view(extra: Value) -> Value {
    let mut v = json!({
        "format": "open-review-format",
        "version": "0.1",
        "diff": { "base": "main", "head": "h1" },
        "comments": []
    });
    v.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    v
}

fn comments(list: Value) -> Value {
    view(json!({ "comments": list }))
}

fn bands(bands: Value) -> Value {
    view(json!({ "definitions": { "tags": [
        { "id": "risk", "description": "d", "bands": bands }
    ] } }))
}

/// `(rule, at)` for every diagnostic, in report order.
fn found(view: &Value) -> Vec<(Rule, String)> {
    validate_view(view)
        .into_iter()
        .map(|d| (d.rule, d.at))
        .collect()
}

fn of(view: &Value, rule: Rule) -> Vec<Diagnostic> {
    validate_view(view)
        .into_iter()
        .filter(|d| d.rule == rule)
        .collect()
}

fn at(view: &Value, rule: Rule) -> Vec<String> {
    of(view, rule).into_iter().map(|d| d.at).collect()
}

fn none() -> Vec<(Rule, String)> {
    Vec::new()
}

fn one(rule: Rule, at: &str) -> Vec<(Rule, String)> {
    vec![(rule, at.to_string())]
}

// Examples

#[test]
fn example_views_have_no_errors() {
    for name in NAMES {
        let errors: Vec<String> = validate_view(&example(name))
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(ToString::to_string)
            .collect();
        assert_eq!(errors, Vec::<String>::new(), "{name}");
    }
}

#[test]
fn minimal_full_and_graded_are_warning_free() {
    assert_eq!(found(&example("minimal")), none());
    assert_eq!(found(&example("full")), none());
    assert_eq!(found(&example("graded")), none());
}

#[test]
fn rework_warns_stale_review_for_exactly_r1_and_r2() {
    let diagnostics = validate_view(&example("rework"));
    assert_eq!(
        diagnostics
            .iter()
            .map(|d| (d.rule, d.at.as_str()))
            .collect::<Vec<_>>(),
        [
            (Rule::StaleReview, "/reviews/0"),
            (Rule::StaleReview, "/reviews/1")
        ]
    );
    assert!(diagnostics[0].message.contains("r1"));
    assert!(diagnostics[0].message.contains("d4e5f6a"));
    assert!(diagnostics[0].message.contains("e7f8a9b"));
    assert!(diagnostics[1].message.contains("r2"));
}

// ViewSchema

#[test]
fn schema_failure_stops_validation() {
    let v = comments(json!([
        comment("c1", json!({})),
        comment("c1", json!({ "typo": 1 }))
    ]));
    let rules: Vec<Rule> = found(&v).into_iter().map(|(r, _)| r).collect();
    assert!(!rules.is_empty());
    assert!(rules.iter().all(|r| *r == Rule::ViewSchema), "{rules:?}");
}

#[test]
fn unknown_field_is_an_error_at_every_level() {
    let cases = [
        view(json!({ "typo": 1 })),
        view(json!({ "diff": { "base": "main", "head": "h1", "typo": 1 } })),
        view(
            json!({ "reviews": [{ "id": "r1", "author": author(), "head": "h1", "verdict": "COMMENT", "typo": 1 }] }),
        ),
        comments(json!([comment("c1", json!({ "typo": 1 }))])),
        comments(
            json!([{ "id": "c1", "author": { "name": "a", "type": "human", "typo": 1 }, "body": "" }]),
        ),
        view(json!({ "tags": [{ "id": "risk", "by": "a", "typo": 1 }] })),
        view(json!({ "definitions": { "typo": [] } })),
        view(
            json!({ "definitions": { "tags": [{ "id": "risk", "description": "d", "typo": 1 }] } }),
        ),
        bands(json!([{ "min": 0.0, "max": 1.0, "meaning": "m", "typo": 1 }])),
    ];
    for v in cases {
        let rules: Vec<Rule> = found(&v).into_iter().map(|(r, _)| r).collect();
        assert!(
            !rules.is_empty() && rules.iter().all(|r| *r == Rule::ViewSchema),
            "{v}: {rules:?}"
        );
    }
}

#[test]
fn x_fields_are_fine_at_every_level() {
    let v = json!({
        "format": "open-review-format",
        "version": "0.1",
        "x_tool": { "anything": [1, 2] },
        "diff": { "base": "main", "head": "h1", "x_ci": "1" },
        "definitions": { "x_d": 1, "tags": [{ "id": "risk", "description": "d", "x_d": 1,
            "bands": [{ "min": 0.0, "max": 1.0, "meaning": "m", "x_b": true }] }] },
        "reviews": [{ "id": "r1", "author": { "name": "a", "type": "agent", "x_a": 1 },
            "head": "h1", "verdict": "APPROVE", "x_r": null }],
        "tags": [{ "id": "risk", "by": "a@1", "x_t": "t" }],
        "comments": [{ "id": "c1", "author": author(), "body": "", "x_c": {} }]
    });
    assert_eq!(found(&v), none());
}

#[test]
fn unknown_kind_and_unknown_tag_ids_are_not_errors() {
    let v = comments(json!([comment(
        "c1",
        json!({ "kind": "rant", "tags": [{ "id": "acme/whatever", "by": "a" }, { "id": "zzz", "by": "a" }] })
    )]));
    assert!(
        validate_view(&v)
            .iter()
            .all(|d| d.severity() == Severity::Warning)
    );
}

// Duplicate ids and dangling references

#[test]
fn duplicates_are_reported_at_each_later_occurrence() {
    let v = view(json!({
        "reviews": [review("r1", "h1"), review("r2", "h1"), review("r1", "h1")],
        "comments": [comment("c1", json!({})), comment("c1", json!({})), comment("c1", json!({}))]
    }));
    assert_eq!(at(&v, Rule::DuplicateReviewId), ["/reviews/2"]);
    assert_eq!(
        at(&v, Rule::DuplicateCommentId),
        ["/comments/1", "/comments/2"]
    );
    assert!(of(&v, Rule::DuplicateReviewId)[0].message.contains("r1"));
}

#[test]
fn null_reply_to_and_review_id_mean_absent() {
    let v = comments(json!([comment(
        "c1",
        json!({ "reply_to": null, "review_id": null })
    )]));
    assert_eq!(found(&v), none());
}

#[test]
fn dangling_references_point_at_the_field() {
    let v = view(json!({
        "reviews": [review("r1", "h1")],
        "comments": [
            comment("c1", json!({ "review_id": "r1" })),
            comment("c2", json!({ "reply_to": "c1" })),
            comment("c3", json!({ "reply_to": "nope" })),
            comment("c4", json!({ "review_id": "r2" }))
        ]
    }));
    assert_eq!(
        found(&v),
        [
            (Rule::ReplyToMissing, "/comments/2/reply_to".to_string()),
            (Rule::ReviewIdMissing, "/comments/3/review_id".to_string())
        ]
    );
    let messages: Vec<String> = validate_view(&v).into_iter().map(|d| d.message).collect();
    assert!(messages[0].contains("c3") && messages[0].contains("nope"));
    assert!(messages[1].contains("c4") && messages[1].contains("r2"));
}

#[test]
fn reply_may_be_listed_before_its_parent() {
    let v = comments(json!([
        comment("c2", json!({ "reply_to": "c1" })),
        comment("c1", json!({}))
    ]));
    assert_eq!(found(&v), none());
}

// ReplyToCycle: one report per cycle, at the member listed first, naming every member.

#[test]
fn self_reference_is_a_cycle() {
    let v = comments(json!([comment("c1", json!({ "reply_to": "c1" }))]));
    assert_eq!(found(&v), one(Rule::ReplyToCycle, "/comments/0/reply_to"));
}

#[test]
fn two_cycle_is_reported_once() {
    let v = comments(json!([
        comment("c0", json!({})),
        comment("c1", json!({ "reply_to": "c2" })),
        comment("c2", json!({ "reply_to": "c1" }))
    ]));
    assert_eq!(found(&v), one(Rule::ReplyToCycle, "/comments/1/reply_to"));
    let message = &of(&v, Rule::ReplyToCycle)[0].message;
    assert!(
        message.contains("c1") && message.contains("c2"),
        "{message}"
    );
}

#[test]
fn three_cycle_is_reported_once_with_a_tail_into_it() {
    let v = comments(json!([
        comment("tail", json!({ "reply_to": "c2", "suggestion": "x" })),
        comment("c3", json!({ "reply_to": "c1" })),
        comment("c1", json!({ "reply_to": "c2" })),
        comment("c2", json!({ "reply_to": "c3" }))
    ]));
    // The tail points at an existing comment; it has no root, so it gets no suggestion check.
    assert_eq!(found(&v), one(Rule::ReplyToCycle, "/comments/1/reply_to"));
    let message = &of(&v, Rule::ReplyToCycle)[0].message;
    for id in ["c1", "c2", "c3"] {
        assert!(message.contains(id), "{message}");
    }
    assert!(!message.contains("tail"), "{message}");
}

#[test]
fn two_separate_cycles_are_two_reports() {
    let v = comments(json!([
        comment("a", json!({ "reply_to": "b" })),
        comment("b", json!({ "reply_to": "a" })),
        comment("c", json!({ "reply_to": "c" }))
    ]));
    assert_eq!(
        at(&v, Rule::ReplyToCycle),
        ["/comments/0/reply_to", "/comments/2/reply_to"]
    );
}

#[test]
fn long_chain_and_long_cycle_neither_hang_nor_overflow() {
    let n = 100_000;
    let chain: Vec<Value> = (0..n)
        .map(|i| {
            if i == 0 {
                comment("c0", json!({ "path": "a.kt", "side": "RIGHT", "line": 1 }))
            } else {
                comment(
                    &format!("c{i}"),
                    json!({ "reply_to": format!("c{}", i - 1), "suggestion": "x" }),
                )
            }
        })
        .collect();
    assert_eq!(found(&comments(Value::Array(chain))), none());

    let cycle: Vec<Value> = (0..n)
        .map(|i| {
            comment(
                &format!("c{i}"),
                json!({ "reply_to": format!("c{}", (i + 1) % n) }),
            )
        })
        .collect();
    assert_eq!(
        found(&comments(Value::Array(cycle))),
        one(Rule::ReplyToCycle, "/comments/0/reply_to")
    );
}

// RootOnlyFieldOnReply

#[test]
fn every_root_only_field_on_a_reply_is_an_error() {
    let fields = [
        ("review_id", json!({ "review_id": "r1" })),
        ("blocking", json!({ "blocking": false })),
        ("path", json!({ "path": "a.kt" })),
        (
            "side",
            json!({ "path": "a.kt", "side": "RIGHT", "line": 1 }),
        ),
        (
            "line",
            json!({ "path": "a.kt", "side": "RIGHT", "line": 1 }),
        ),
        (
            "start_side",
            json!({ "path": "a.kt", "side": "RIGHT", "line": 2, "start_side": "RIGHT", "start_line": 1 }),
        ),
        (
            "start_line",
            json!({ "path": "a.kt", "side": "RIGHT", "line": 2, "start_side": "RIGHT", "start_line": 1 }),
        ),
        (
            "selected_text",
            json!({ "path": "a.kt", "side": "RIGHT", "line": 1, "selected_text": "x" }),
        ),
        ("status", json!({ "status": "resolved" })),
        ("status_reason", json!({ "status_reason": "why" })),
    ];
    for (field, extra) in fields {
        let mut reply = comment("c2", extra);
        reply["reply_to"] = json!("c1");
        let v = view(json!({
            "reviews": [review("r1", "h1")],
            "comments": [comment("c1", json!({})), reply]
        }));
        let errors = found(&v);
        assert!(
            errors
                .iter()
                .all(|(rule, _)| *rule == Rule::RootOnlyFieldOnReply),
            "{field}: {errors:?}"
        );
        assert!(
            errors.contains(&(Rule::RootOnlyFieldOnReply, format!("/comments/1/{field}"))),
            "{field}: {errors:?}"
        );
        let message = &of(&v, Rule::RootOnlyFieldOnReply)[0].message;
        assert!(message.contains("c2"), "{message}");
    }
}

#[test]
fn null_root_only_fields_on_a_reply_count_as_absent() {
    let v = comments(json!([
        comment("c1", json!({})),
        comment(
            "c2",
            json!({ "reply_to": "c1", "review_id": null, "status_reason": null })
        )
    ]));
    assert_eq!(found(&v), none());
}

#[test]
fn reply_fields_are_fine_on_a_reply() {
    let v = view(json!({
        "definitions": { "tags": [{ "id": "risk", "description": "d" }] },
        "comments": [
            comment("c1", json!({ "path": "a.kt", "side": "RIGHT", "line": 1 })),
            comment("c2", json!({
                "reply_to": "c1", "timestamp": "2026-12-18T10:00:00Z", "kind": "suggestion",
                "to": "coding-agent", "tags": [{ "id": "risk", "by": "a" }],
                "suggestion": "x", "applied_in": "abc"
            }))
        ]
    }));
    assert_eq!(found(&v), none());
}

// StartLineAfterLine

fn range(side: &str, line: u64, start_side: &str, start_line: u64) -> Value {
    comments(json!([comment(
        "c1",
        json!({ "path": "a.kt", "side": side, "line": line, "start_side": start_side, "start_line": start_line })
    )]))
}

#[test]
fn start_line_against_line() {
    assert_eq!(found(&range("RIGHT", 4, "RIGHT", 4)), none());
    assert_eq!(found(&range("RIGHT", 4, "RIGHT", 3)), none());
    assert_eq!(
        found(&range("RIGHT", 4, "RIGHT", 5)),
        one(Rule::StartLineAfterLine, "/comments/0/start_line")
    );
    assert_eq!(
        found(&range("LEFT", 4, "LEFT", 5)),
        one(Rule::StartLineAfterLine, "/comments/0/start_line")
    );
    assert_eq!(found(&range("RIGHT", 4, "LEFT", 9)), none());
    assert_eq!(found(&range("LEFT", 4, "RIGHT", 9)), none());
}

#[test]
fn start_line_without_start_side_is_a_schema_error() {
    let v = comments(json!([comment(
        "c1",
        json!({ "path": "a.kt", "side": "RIGHT", "line": 4, "start_line": 9 })
    )]));
    let rules: Vec<Rule> = found(&v).into_iter().map(|(r, _)| r).collect();
    assert!(
        !rules.is_empty() && rules.iter().all(|r| *r == Rule::ViewSchema),
        "{rules:?}"
    );
}

// SuggestionWithoutLine

#[test]
fn suggestion_on_root_without_line() {
    let v = comments(json!([comment("c1", json!({ "suggestion": "x" }))]));
    assert_eq!(
        found(&v),
        one(Rule::SuggestionWithoutLine, "/comments/0/suggestion")
    );
}

#[test]
fn suggestion_on_reply_whose_root_has_no_line() {
    let v = comments(json!([
        comment("c1", json!({ "path": "a.kt" })),
        comment("c2", json!({ "reply_to": "c1", "suggestion": "x" }))
    ]));
    assert_eq!(
        found(&v),
        one(Rule::SuggestionWithoutLine, "/comments/1/suggestion")
    );
    let message = &of(&v, Rule::SuggestionWithoutLine)[0].message;
    assert!(
        message.contains("c2") && message.contains("c1"),
        "{message}"
    );
}

#[test]
fn suggestion_on_nested_reply_walks_to_the_root() {
    let without = comments(json!([
        comment("c3", json!({ "reply_to": "c2", "suggestion": "x" })),
        comment("c1", json!({})),
        comment("c2", json!({ "reply_to": "c1" }))
    ]));
    assert_eq!(
        found(&without),
        one(Rule::SuggestionWithoutLine, "/comments/0/suggestion")
    );
    let with = comments(json!([
        comment("c1", json!({ "path": "a.kt", "side": "LEFT", "line": 7 })),
        comment("c2", json!({ "reply_to": "c1" })),
        comment("c3", json!({ "reply_to": "c2", "suggestion": "x" }))
    ]));
    assert_eq!(found(&with), none());
}

#[test]
fn suggestion_on_root_with_line_is_fine() {
    let v = comments(json!([comment(
        "c1",
        json!({ "path": "a.kt", "side": "RIGHT", "line": 1, "suggestion": "x" })
    )]));
    assert_eq!(found(&v), none());
}

#[test]
fn suggestion_under_a_dangling_reply_gets_only_the_dangling_error() {
    let v = comments(json!([comment(
        "c1",
        json!({ "reply_to": "gone", "suggestion": "x" })
    )]));
    assert_eq!(found(&v), one(Rule::ReplyToMissing, "/comments/0/reply_to"));
}

// Definitions and bands

#[test]
fn tag_defined_twice_at_each_later_definition() {
    let v = view(json!({ "definitions": { "tags": [
        { "id": "risk", "description": "d" },
        { "id": "noise", "description": "d" },
        { "id": "risk", "description": "other" }
    ] } }));
    assert_eq!(found(&v), one(Rule::TagDefinedTwice, "/definitions/tags/2"));
    assert!(of(&v, Rule::TagDefinedTwice)[0].message.contains("risk"));
}

fn band(min: f64, max: f64) -> Value {
    json!({ "min": min, "max": max, "meaning": "m" })
}

#[test]
fn band_min_must_be_below_max() {
    assert_eq!(
        found(&bands(json!([
            band(0.0, 0.5),
            band(0.5, 0.5),
            band(0.5, 1.0)
        ]))),
        one(Rule::BandMinNotBelowMax, "/definitions/tags/0/bands/1")
    );
    assert_eq!(
        at(&bands(json!([band(0.8, 0.2)])), Rule::BandMinNotBelowMax),
        ["/definitions/tags/0/bands/0"]
    );
}

#[test]
fn unsorted_bands() {
    assert_eq!(
        found(&bands(json!([
            band(0.0, 0.3),
            band(0.6, 1.0),
            band(0.3, 0.6)
        ]))),
        one(Rule::BandsUnsorted, "/definitions/tags/0/bands/2")
    );
}

#[test]
fn overlapping_bands() {
    assert_eq!(
        found(&bands(json!([band(0.0, 0.5), band(0.4, 1.0)]))),
        one(Rule::BandsOverlap, "/definitions/tags/0/bands/1")
    );
    assert_eq!(
        found(&bands(json!([band(0.0, 0.5), band(0.0, 1.0)]))),
        one(Rule::BandsOverlap, "/definitions/tags/0/bands/1")
    );
}

#[test]
fn touching_bands_are_fine() {
    assert_eq!(
        found(&bands(json!([
            band(0.0, 0.3),
            band(0.3, 0.7),
            band(0.7, 1.0)
        ]))),
        none()
    );
}

#[test]
fn gap_between_consecutive_bands_warns() {
    assert_eq!(
        found(&bands(json!([
            band(0.0, 0.3),
            band(0.4, 0.7),
            band(0.7, 1.0)
        ]))),
        one(Rule::BandGap, "/definitions/tags/0/bands/1")
    );
}

#[test]
fn open_ends_do_not_warn() {
    assert_eq!(
        found(&bands(json!([band(0.2, 0.5), band(0.5, 0.9)]))),
        none()
    );
}

// TagAppliedTwice

fn defined(extra: Value) -> Value {
    let mut v = view(json!({ "definitions": { "tags": [
        { "id": "risk", "description": "d" }
    ] } }));
    v.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    v
}

fn twice() -> Value {
    json!([
        { "id": "risk", "by": "a@1", "value": 0.1 },
        { "id": "noise", "by": "a@1" },
        { "id": "risk", "by": "a@1", "value": 0.9 }
    ])
}

#[test]
fn tag_applied_twice_on_every_kind_of_item() {
    let v = defined(json!({
        "tags": twice(),
        "reviews": [{ "id": "r1", "author": author(), "head": "h1", "verdict": "COMMENT", "tags": twice() }],
        "comments": [
            comment("c1", json!({ "tags": twice() })),
            comment("c2", json!({ "reply_to": "c1", "tags": twice() }))
        ]
    }));
    assert_eq!(
        at(&v, Rule::TagAppliedTwice),
        [
            "/tags/2",
            "/reviews/0/tags/2",
            "/comments/0/tags/2",
            "/comments/1/tags/2"
        ]
    );
    let message = &of(&v, Rule::TagAppliedTwice)[2].message;
    assert!(
        message.contains("risk") && message.contains("a@1") && message.contains("c1"),
        "{message}"
    );
    assert!(
        validate_view(&v)
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .all(|d| d.rule == Rule::TagAppliedTwice)
    );
}

#[test]
fn same_tag_by_different_actors_or_on_different_items_is_fine() {
    let v = defined(json!({
        "tags": [{ "id": "risk", "by": "a@1" }, { "id": "risk", "by": "a@2" }, { "id": "risk", "by": "sjors" }],
        "comments": [comment("c1", json!({ "tags": [{ "id": "risk", "by": "a@1" }] }))]
    }));
    assert_eq!(found(&v), none());
}

// Warnings

#[test]
fn stale_review_only_when_head_differs() {
    let v = view(json!({ "reviews": [review("r1", "h1"), review("r2", "h0")] }));
    assert_eq!(found(&v), one(Rule::StaleReview, "/reviews/1"));
}

#[test]
fn wontfix_without_reason_absent_null_empty_or_blank() {
    for reason in [None, Some(json!(null)), Some(json!("")), Some(json!("  "))] {
        let mut c = comment("c1", json!({ "status": "wontfix" }));
        if let Some(r) = reason.clone() {
            c["status_reason"] = r;
        }
        assert_eq!(
            found(&comments(json!([c]))),
            one(Rule::WontfixWithoutReason, "/comments/0"),
            "{reason:?}"
        );
    }
    let with = comments(json!([comment(
        "c1",
        json!({ "status": "wontfix", "status_reason": "later" })
    )]));
    assert_eq!(found(&with), none());
    let resolved = comments(json!([comment("c1", json!({ "status": "resolved" }))]));
    assert_eq!(found(&resolved), none());
}

#[test]
fn tag_undefined_once_per_id_at_first_use() {
    let v = view(json!({
        "tags": [{ "id": "risk", "by": "a" }],
        "reviews": [{ "id": "r1", "author": author(), "head": "h1", "verdict": "COMMENT",
            "tags": [{ "id": "noise", "by": "a" }] }],
        "comments": [comment("c1", json!({ "tags": [{ "id": "risk", "by": "b" }, { "id": "noise", "by": "b" }] }))]
    }));
    assert_eq!(
        found(&v),
        [
            (Rule::TagUndefined, "/tags/0".to_string()),
            (Rule::TagUndefined, "/reviews/0/tags/0".to_string())
        ]
    );
    let message = &of(&v, Rule::TagUndefined)[0].message;
    assert!(message.contains("risk"), "{message}");
}

#[test]
fn every_core_tag_and_a_namespaced_tag_are_fine() {
    let ids: Vec<&str> = CORE.iter().copied().chain(["perf/hot-path"]).collect();
    let definitions: Vec<Value> = ids
        .iter()
        .map(|id| json!({ "id": id, "description": "d" }))
        .collect();
    let tags: Vec<Value> = ids
        .iter()
        .map(|id| json!({ "id": id, "by": "a" }))
        .collect();
    let v = view(json!({ "definitions": { "tags": definitions }, "tags": tags }));
    assert_eq!(found(&v), none());
}

#[test]
fn bare_unknown_tag_warns_once_per_id() {
    let v = view(json!({
        "definitions": { "tags": [{ "id": "speed", "description": "d" }] },
        "tags": [{ "id": "speed", "by": "a" }],
        "comments": [comment("c1", json!({ "tags": [{ "id": "speed", "by": "b" }] }))]
    }));
    assert_eq!(found(&v), one(Rule::TagNotNamespacedOrCore, "/tags/0"));
    assert!(
        of(&v, Rule::TagNotNamespacedOrCore)[0]
            .message
            .contains("speed")
    );
}

#[test]
fn undefined_bare_unknown_tag_gets_both_warnings() {
    let v = view(json!({ "tags": [{ "id": "speed", "by": "a" }] }));
    assert_eq!(
        found(&v),
        [
            (Rule::TagUndefined, "/tags/0".to_string()),
            (Rule::TagNotNamespacedOrCore, "/tags/0".to_string())
        ]
    );
}

// Robustness

#[test]
fn never_panics_when_optional_keys_are_dropped() {
    const REQUIRED_COMMENT: [&str; 3] = ["id", "author", "body"];
    const REQUIRED_REVIEW: [&str; 4] = ["id", "author", "head", "verdict"];
    for name in NAMES {
        let original = example(name);
        let mut variants = Vec::new();
        for key in ["definitions", "reviews", "tags"] {
            let mut v = original.clone();
            v.as_object_mut().unwrap().remove(key);
            variants.push(v);
        }
        for (list, required) in [
            ("comments", &REQUIRED_COMMENT[..]),
            ("reviews", &REQUIRED_REVIEW[..]),
        ] {
            let count = original
                .get(list)
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            for i in 0..count {
                let keys: Vec<String> = original[list][i]
                    .as_object()
                    .unwrap()
                    .keys()
                    .filter(|k| !required.contains(&k.as_str()))
                    .cloned()
                    .collect();
                for key in keys {
                    let mut v = original.clone();
                    v[list][i].as_object_mut().unwrap().remove(&key);
                    variants.push(v);
                }
            }
        }
        assert!(variants.len() > 3, "{name}");
        for v in &variants {
            // Dropping a key may break a schema dependency or a reference; only panics fail.
            let _ = validate_view(v);
        }
    }
}

#[test]
fn never_panics_on_odd_but_schema_valid_shapes() {
    let v = view(json!({
        "definitions": { "tags": [] },
        "reviews": [],
        "tags": [],
        "comments": [
            comment("c1", json!({ "reply_to": "c1", "suggestion": "x", "status": "wontfix" })),
            comment("c1", json!({ "reply_to": "c1" }))
        ]
    }));
    let _ = validate_view(&v);
    let _ = validate_view(&bands(json!([
        band(1.0, 0.0),
        band(1.0, 1.0),
        band(0.0, 0.0)
    ])));
}
