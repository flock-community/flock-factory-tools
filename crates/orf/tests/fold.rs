//! Fold behaviour no spec example covers, on hand-made logs.

use orf::event::same_json;
use orf::fold::fold_state;
use orf::{
    Diagnostic, Folded, Rule, Severity, fold, parse_log, to_pretty, validate_event_schema,
    whole_number,
};
use serde_json::{Value, json};

fn ts(minute: u32) -> String {
    format!("2026-12-18T10:{minute:02}:00+01:00")
}

fn event_at(eid: &str, at: &str, kind: &str, payload: Value) -> Value {
    let mut event = json!({
        "eid": eid,
        "type": kind,
        "at": at,
        "actor": { "name": "sjors", "type": "human" }
    });
    event
        .as_object_mut()
        .unwrap()
        .extend(payload.as_object().unwrap().clone());
    event
}

fn event(eid: &str, minute: u32, kind: &str, payload: Value) -> Value {
    event_at(eid, &ts(minute), kind, payload)
}

fn by(mut event: Value, actor: Value) -> Value {
    event["actor"] = actor;
    event
}

fn diff(eid: &str, minute: u32) -> Value {
    event(
        eid,
        minute,
        "diff",
        json!({ "diff": { "base": "main", "head": "abc" } }),
    )
}

fn comment(eid: &str, minute: u32, payload: Value) -> Value {
    event(eid, minute, "comment", json!({ "comment": payload }))
}

fn root(eid: &str, minute: u32, id: &str) -> Value {
    comment(eid, minute, json!({ "id": id, "body": "b" }))
}

fn reply(eid: &str, minute: u32, id: &str, parent: &str) -> Value {
    comment(
        eid,
        minute,
        json!({ "id": id, "reply_to": parent, "body": "b" }),
    )
}

fn review(eid: &str, minute: u32, id: &str) -> Value {
    event(
        eid,
        minute,
        "review",
        json!({ "review": { "id": id, "head": "abc", "verdict": "COMMENT" } }),
    )
}

fn tag(eid: &str, minute: u32, target: &str, tag: Value) -> Value {
    event(eid, minute, "tag", json!({ "target": target, "tag": tag }))
}

fn status(eid: &str, minute: u32, comment: &str, status: &str, reason: Option<&str>) -> Value {
    let mut payload = json!({ "comment": comment, "status": status });
    if let Some(reason) = reason {
        payload["status_reason"] = json!(reason);
    }
    event(eid, minute, "status", payload)
}

fn anchor(eid: &str, minute: u32, comment: &str, anchor: Value) -> Value {
    event(
        eid,
        minute,
        "anchor",
        json!({ "comment": comment, "anchor": anchor }),
    )
}

fn applied(eid: &str, minute: u32, comment: &str, commit: &str) -> Value {
    event(
        eid,
        minute,
        "applied",
        json!({ "comment": comment, "applied_in": commit }),
    )
}

fn run(events: &[Value]) -> Folded {
    for event in events {
        let found = validate_event_schema(event);
        assert!(found.is_empty(), "fixture is not a valid event: {found:?}");
    }
    fold(events)
}

fn errors(folded: &Folded) -> Vec<(Rule, String)> {
    folded
        .diagnostics
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| (d.rule, d.at.clone()))
        .collect()
}

/// Errors of the log and fold rules only, for logs whose view is invalid on purpose.
fn log_errors(folded: &Folded) -> Vec<(Rule, String)> {
    const LOG_RULES: [Rule; 7] = [
        Rule::InvalidJson,
        Rule::EventSchema,
        Rule::EidReused,
        Rule::TargetNeverAppeared,
        Rule::StatusOnReply,
        Rule::AnchorOnReply,
        Rule::TargetMissing,
    ];
    errors(folded)
        .into_iter()
        .filter(|(rule, _)| LOG_RULES.contains(rule))
        .collect()
}

fn no_errors() -> Vec<(Rule, String)> {
    Vec::new()
}

fn view(folded: &Folded) -> &Value {
    folded.view.as_ref().expect("the log has a diff event")
}

fn valid_view(events: &[Value]) -> Value {
    let folded = run(events);
    assert_eq!(errors(&folded), no_errors());
    view(&folded).clone()
}

fn ids(view: &Value, list: &str) -> Vec<String> {
    view[list]
        .as_array()
        .unwrap_or_else(|| panic!("no `{list}` in the view"))
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_string())
        .collect()
}

fn find<'a>(view: &'a Value, list: &str, id: &str) -> &'a Value {
    view[list]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == id)
        .unwrap_or_else(|| panic!("{id} is not in `{list}`"))
}

fn keys(value: &Value) -> Vec<&str> {
    value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

// ---- step 1: duplicates ----

#[test]
fn exact_duplicate_eid_is_dropped() {
    let view = valid_view(&[
        diff("e1", 0),
        root("e2", 1, "c1"),
        diff("e1", 0),
        root("e2", 1, "c1"),
    ]);
    assert_eq!(ids(&view, "comments"), ["c1"]);
}

#[test]
fn duplicate_differing_only_in_key_order_and_whitespace_is_dropped() {
    let log = r#"{"eid":"e1","type":"diff","at":"2026-12-18T10:00:00+01:00","actor":{"name":"sjors","type":"human"},"diff":{"base":"main","head":"abc"}}
{"eid":"e2","type":"comment","at":"2026-12-18T10:01:00+01:00","actor":{"name":"sjors","type":"human"},"comment":{"id":"c1","body":"b","tags":[{"id":"risk","by":"sjors","value":0.5}]}}
  { "comment" : { "tags" : [ { "value" : 0.5, "by" : "sjors", "id" : "risk" } ], "body" : "b", "id" : "c1" }, "actor" : { "type" : "human", "name" : "sjors" }, "at" : "2026-12-18T10:01:00+01:00", "type" : "comment", "eid" : "e2" }
"#;
    let (events, diagnostics) = parse_log(log);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(events.len(), 3);
    let folded = fold(&events);
    assert_eq!(errors(&folded), no_errors());
    let view = view(&folded);
    assert_eq!(ids(view, "comments"), ["c1"]);
    assert_eq!(
        keys(&view["comments"][0]),
        ["id", "author", "timestamp", "body", "tags"],
        "the first occurrence is the one kept"
    );
}

#[test]
fn duplicates_compare_numbers_by_value_not_by_spelling() {
    let scored = |value: &str| -> Value {
        serde_json::from_str(&format!(
            r#"{{"eid":"e2","type":"tag","at":"2026-12-18T10:01:00+01:00","actor":{{"name":"sjors","type":"human"}},"target":"diff","tag":{{"id":"risk","by":"sjors","value":{value}}}}}"#
        ))
        .unwrap()
    };
    for (first, second) in [("0", "0.0"), ("1.0", "1"), ("0.5", "5e-1")] {
        let view = valid_view(&[diff("e1", 0), scored(first), scored(second)]);
        assert_eq!(
            view["tags"].as_array().unwrap().len(),
            1,
            "{first} / {second}"
        );
    }
    assert!(same_json(
        &json!({ "a": 1, "b": [0.0] }),
        &json!({ "b": [0], "a": 1.0 })
    ));
    assert!(!same_json(&json!([1, 2]), &json!([2, 1])));
    assert!(!same_json(
        &json!({ "a": 1 }),
        &json!({ "a": 1, "b": null })
    ));
    assert!(!same_json(&json!("1"), &json!(1)));
    let parse = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    assert!(same_json(&parse("0.1"), &parse("0.10")));
    assert!(same_json(&parse("-0"), &parse("0e5")));
    assert!(
        !same_json(
            &parse("0.1"),
            &parse("0.1000000000000000055511151231257827")
        ),
        "exact, not as the nearest float"
    );
    assert!(!same_json(
        &parse("12345678901234567890"),
        &parse("12345678901234567891")
    ));
    for (text, whole) in [
        ("3", Some(3)),
        ("3.0", Some(3)),
        ("0.3e1", Some(3)),
        ("3.5", None),
        ("-1", None),
    ] {
        assert_eq!(whole_number(&parse(text)), whole, "{text}");
    }
    // The view writes every number in its one form, whatever its event spelled.
    assert_eq!(
        to_pretty(&parse("[0.50, 5e-1, -0, 1.0]")),
        "[\n  0.5,\n  0.5,\n  0,\n  1\n]\n"
    );
}

#[test]
fn eid_reused_for_a_different_event_keeps_the_earliest() {
    let folded = run(&[diff("e1", 0), root("e2", 2, "c1"), root("e2", 1, "c9")]);
    assert_eq!(errors(&folded), [(Rule::EidReused, "event e2".to_string())]);
    assert_eq!(ids(view(&folded), "comments"), ["c9"]);

    // At one instant neither is kept, and both are reported.
    let folded = run(&[diff("e1", 0), root("e2", 1, "c1"), root("e2", 1, "c9")]);
    assert_eq!(
        errors(&folded),
        [
            (Rule::EidReused, "event e2".to_string()),
            (Rule::EidReused, "event e2".to_string())
        ]
    );
    assert_eq!(ids(view(&folded), "comments"), Vec::<String>::new());
}

#[test]
fn eid_reused_when_only_the_order_inside_an_array_differs() {
    let tagged = |tags: Value| comment("e2", 1, json!({ "id": "c1", "body": "b", "tags": tags }));
    let a = json!({ "id": "risk", "by": "a" });
    let b = json!({ "id": "noise", "by": "a" });
    let folded = run(&[diff("e1", 0), tagged(json!([a, b])), tagged(json!([b, a]))]);
    assert_eq!(
        errors(&folded),
        [
            (Rule::EidReused, "event e2".to_string()),
            (Rule::EidReused, "event e2".to_string())
        ]
    );
}

// ---- step 2: order ----

#[test]
fn at_is_ordered_as_an_instant_and_kept_verbatim() {
    let at = |eid: &str, id: &str, at: &str| {
        event_at(
            eid,
            at,
            "comment",
            json!({ "comment": { "id": id, "body": "b" } }),
        )
    };
    // Instants, in UTC: a 09:00, b 09:30, c 09:15, d 09:15:00.25, e 09:45. Text order would be c, a, …
    let view = valid_view(&[
        at("ea", "a", "2026-12-18T10:00:00+01:00"),
        at("eb", "b", "2026-12-18T09:30:00Z"),
        at("ec", "c", "2026-12-18T04:15:00-05:00"),
        at("ed", "d", "2026-12-18T09:15:00.250Z"),
        at("ee", "e", "2026-12-18t09:45:00z"),
        event_at(
            "e0",
            "2026-12-18T08:59:59.5Z",
            "diff",
            json!({ "diff": { "base": "main", "head": "abc" } }),
        ),
    ]);
    assert_eq!(ids(&view, "comments"), ["a", "c", "d", "b", "e"]);
    let timestamps: Vec<&str> = view["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["timestamp"].as_str().unwrap())
        .collect();
    assert_eq!(
        timestamps,
        [
            "2026-12-18T10:00:00+01:00",
            "2026-12-18T04:15:00-05:00",
            "2026-12-18T09:15:00.250Z",
            "2026-12-18T09:30:00Z",
            "2026-12-18t09:45:00z"
        ]
    );
}

#[test]
fn review_keeps_its_at_verbatim_as_submitted_at() {
    let view = valid_view(&[
        diff("e1", 0),
        event_at(
            "e2",
            "2026-12-18T09:30:00.000Z",
            "review",
            json!({ "review": { "id": "r1", "head": "abc", "verdict": "APPROVE" } }),
        ),
    ]);
    assert_eq!(
        view["reviews"][0]["submitted_at"],
        "2026-12-18T09:30:00.000Z"
    );
}

#[test]
fn ties_keep_source_order() {
    let at = |eid: &str, id: &str, at: &str| {
        event_at(
            eid,
            at,
            "comment",
            json!({ "comment": { "id": id, "body": "b" } }),
        )
    };
    let view = valid_view(&[
        diff("e1", 0),
        at("e2", "c3", "2026-12-18T10:05:00+01:00"),
        at("e3", "c1", "2026-12-18T09:05:00Z"),
        at("e4", "c2", "2026-12-18T11:05:00+02:00"),
        at("e5", "c4", "2026-12-18T10:05:00+01:00"),
        at("e6", "c0", "2026-12-18T10:04:59+01:00"),
    ]);
    assert_eq!(ids(&view, "comments"), ["c0", "c3", "c1", "c2", "c4"]);
}

// ---- step 3: effects ----

#[test]
fn log_without_diff_event_has_no_view_and_no_error() {
    for events in [vec![], vec![root("e1", 1, "c1"), review("e2", 2, "r1")]] {
        let folded = run(&events);
        assert!(folded.view.is_none());
        assert_eq!(errors(&folded), no_errors());
    }
}

#[test]
fn later_diff_replaces_the_first_and_keeps_the_rest() {
    let first = event(
        "e1",
        0,
        "diff",
        json!({ "diff": { "repo": "flock/x", "base": "main", "head": "abc", "x_ci": 1 } }),
    );
    let second = event(
        "e9",
        9,
        "diff",
        json!({ "diff": { "base": "main", "head": "def", "ticket": "T-1" } }),
    );
    // Source order is the reverse of `at` order: "later" is by instant.
    let view = valid_view(&[
        second,
        tag("e2", 1, "diff", json!({ "id": "risk", "by": "a" })),
        root("e3", 2, "c1"),
        first,
    ]);
    assert_eq!(
        view["diff"],
        json!({ "base": "main", "head": "def", "ticket": "T-1" })
    );
    assert_eq!(keys(&view["diff"]), ["base", "head", "ticket"]);
    // The tag gets the head in effect when it is applied, not the later one.
    assert_eq!(
        view["tags"],
        json!([{ "id": "risk", "by": "a", "head": "abc" }])
    );
    assert_eq!(ids(&view, "comments"), ["c1"]);
}

#[test]
fn view_has_only_the_sections_that_hold_something() {
    let view = valid_view(&[diff("e1", 0)]);
    assert_eq!(keys(&view), ["format", "version", "diff", "comments"]);
    assert_eq!(view["comments"], json!([]));

    let view = valid_view(&[
        root("e5", 5, "c1"),
        tag("e4", 4, "diff", json!({ "id": "risk", "by": "a" })),
        review("e3", 3, "r1"),
        event(
            "e2",
            2,
            "define_tag",
            json!({ "tag": { "id": "risk", "description": "d" } }),
        ),
        diff("e1", 0),
    ]);
    assert_eq!(
        keys(&view),
        [
            "format",
            "version",
            "diff",
            "definitions",
            "reviews",
            "tags",
            "comments"
        ]
    );
    assert_eq!(keys(&view["definitions"]), ["tags"]);
}

#[test]
fn comment_and_review_take_author_and_time_from_the_envelope() {
    let agent = json!({ "name": "security-review", "type": "agent", "version": "1.2" });
    let view = valid_view(&[
        diff("e1", 0),
        by(review("e2", 1, "r1"), agent.clone()),
        by(
            comment(
                "e3",
                2,
                json!({ "kind": "issue", "body": "b", "id": "c1", "review_id": "r1" }),
            ),
            agent.clone(),
        ),
    ]);
    let review = &view["reviews"][0];
    assert_eq!(
        keys(review),
        ["id", "author", "head", "verdict", "submitted_at"]
    );
    assert_eq!(review["author"], agent);
    let comment = &view["comments"][0];
    assert_eq!(
        keys(comment),
        ["id", "author", "timestamp", "kind", "body", "review_id"],
        "id, author, timestamp, then the payload keys in event order"
    );
    assert_eq!(comment["author"], agent);
    assert_eq!(comment["timestamp"], ts(2));
    assert!(
        comment.get("status").is_none(),
        "defaults are not materialised"
    );
}

#[test]
fn tag_event_replaces_same_id_and_by_in_place() {
    for target in ["diff", "review:r1", "comment:c1"] {
        let view = valid_view(&[
            diff("e1", 0),
            review("e2", 1, "r1"),
            root("e3", 2, "c1"),
            tag(
                "e4",
                3,
                target,
                json!({ "id": "risk", "by": "a", "value": 0.2, "reason": "first" }),
            ),
            tag("e5", 4, target, json!({ "id": "noise", "by": "a" })),
            tag(
                "e6",
                5,
                target,
                json!({ "id": "risk", "by": "b", "value": 0.3 }),
            ),
            tag(
                "e7",
                6,
                target,
                json!({ "id": "risk", "by": "a", "value": 0.9 }),
            ),
        ]);
        let item = match target {
            "diff" => &view,
            "review:r1" => find(&view, "reviews", "r1"),
            _ => find(&view, "comments", "c1"),
        };
        assert_eq!(
            item["tags"],
            json!([
                { "id": "risk", "by": "a", "value": 0.9, "head": "abc" },
                { "id": "noise", "by": "a", "head": "abc" },
                { "id": "risk", "by": "b", "value": 0.3, "head": "abc" }
            ]),
            "{target}"
        );
        let untouched = match target {
            "diff" => vec![find(&view, "reviews", "r1"), find(&view, "comments", "c1")],
            "review:r1" => vec![&view, find(&view, "comments", "c1")],
            _ => vec![&view, find(&view, "reviews", "r1")],
        };
        assert!(
            untouched.iter().all(|other| other.get("tags").is_none()),
            "{target}"
        );
    }
}

#[test]
fn first_tag_on_an_item_appends_the_tags_key() {
    let view = valid_view(&[
        diff("e1", 0),
        review("e2", 1, "r1"),
        root("e3", 2, "c1"),
        tag("e4", 3, "review:r1", json!({ "id": "risk", "by": "a" })),
        tag("e5", 4, "comment:c1", json!({ "id": "risk", "by": "a" })),
    ]);
    assert_eq!(
        keys(find(&view, "reviews", "r1")),
        ["id", "author", "head", "verdict", "submitted_at", "tags"]
    );
    assert_eq!(
        keys(find(&view, "comments", "c1")),
        ["id", "author", "timestamp", "body", "tags"]
    );
}

#[test]
fn tag_event_adds_to_the_tags_a_comment_was_created_with() {
    let view = valid_view(&[
        diff("e1", 0),
        comment(
            "e2",
            1,
            json!({ "id": "c1", "tags": [{ "id": "risk", "by": "a", "value": 0.1 }], "body": "b" }),
        ),
        tag("e3", 2, "comment:c1", json!({ "id": "noise", "by": "a" })),
        tag(
            "e4",
            3,
            "comment:c1",
            json!({ "id": "risk", "by": "a", "value": 0.6 }),
        ),
    ]);
    let c1 = find(&view, "comments", "c1");
    assert_eq!(keys(c1), ["id", "author", "timestamp", "tags", "body"]);
    assert_eq!(
        c1["tags"],
        json!([
            { "id": "risk", "by": "a", "value": 0.6, "head": "abc" },
            { "id": "noise", "by": "a", "head": "abc" }
        ])
    );
}

#[test]
fn define_tag_first_wins_another_meaning_is_refused_and_defined_by_defaults_to_the_actor_id() {
    let define = |eid: &str, minute: u32, definition: Value| {
        event(eid, minute, "define_tag", json!({ "tag": definition }))
    };
    let agent = json!({ "name": "security-review", "type": "agent", "version": "1.2" });
    // Source order is the reverse of `at` order: "first" is by instant.
    let folded = run(&[
        define(
            "e4",
            3,
            json!({ "id": "noise", "description": "n", "defined_by": "someone-else" }),
        ),
        define(
            "e3",
            2,
            json!({ "id": "risk", "description": "second", "defined_by": "sjors" }),
        ),
        by(
            define("e2", 1, json!({ "id": "risk", "description": "first" })),
            agent,
        ),
        diff("e1", 0),
    ]);
    assert_eq!(
        errors(&folded),
        [(Rule::TagRedefined, "event e3".to_string())]
    );
    let view = view(&folded);
    assert_eq!(
        view["definitions"]["tags"],
        json!([
            { "id": "risk", "description": "first", "defined_by": "security-review@1.2" },
            { "id": "noise", "description": "n", "defined_by": "someone-else" }
        ])
    );
    assert_eq!(
        keys(&view["definitions"]["tags"][0]),
        ["id", "description", "defined_by"]
    );
}

#[test]
fn anchor_replaces_all_six_location_fields_and_keeps_x_fields() {
    let located = comment(
        "e2",
        1,
        json!({
            "id": "c1", "kind": "issue", "body": "b",
            "path": "a.kt", "side": "RIGHT", "start_side": "RIGHT", "start_line": 3, "line": 5,
            "selected_text": "old", "x_tool": { "k": 1 }, "status": "open"
        }),
    );
    let moved = anchor(
        "e3",
        2,
        "c1",
        json!({ "path": "b.kt", "side": "LEFT", "line": 9, "x_moved": true }),
    );
    let view = valid_view(&[diff("e1", 0), located.clone(), moved.clone()]);
    let c1 = find(&view, "comments", "c1");
    assert_eq!(
        keys(c1),
        [
            "id",
            "author",
            "timestamp",
            "kind",
            "body",
            "x_tool",
            "status",
            "path",
            "side",
            "line",
            "x_moved"
        ],
        "the old location keys go, the anchor's keys are appended"
    );
    assert_eq!(c1["path"], "b.kt");
    assert_eq!(c1["side"], "LEFT");
    assert_eq!(c1["line"], 9);
    assert_eq!(c1["x_tool"], json!({ "k": 1 }));
    assert_eq!(c1["x_moved"], true);

    let to_file = anchor("e4", 3, "c1", json!({ "path": "c.kt" }));
    let view = valid_view(&[diff("e1", 0), located.clone(), moved.clone(), to_file]);
    let c1 = find(&view, "comments", "c1");
    assert_eq!(
        keys(c1),
        [
            "id",
            "author",
            "timestamp",
            "kind",
            "body",
            "x_tool",
            "status",
            "x_moved",
            "path"
        ]
    );
    assert_eq!(c1["path"], "c.kt");

    let to_diff = anchor("e4", 3, "c1", json!({}));
    let view = valid_view(&[diff("e1", 0), located, moved, to_diff]);
    assert_eq!(
        keys(find(&view, "comments", "c1")),
        [
            "id",
            "author",
            "timestamp",
            "kind",
            "body",
            "x_tool",
            "status",
            "x_moved"
        ]
    );
}

#[test]
fn status_sets_status_and_reason() {
    let base = [diff("e1", 0), root("e2", 1, "c1")];
    let with = |more: &[Value]| {
        let mut events = base.to_vec();
        events.extend_from_slice(more);
        valid_view(&events)
    };

    let wontfix = status("e3", 2, "c1", "wontfix", Some("later"));
    let view = with(std::slice::from_ref(&wontfix));
    let c1 = find(&view, "comments", "c1");
    assert_eq!(
        keys(c1),
        [
            "id",
            "author",
            "timestamp",
            "body",
            "status",
            "status_reason"
        ]
    );
    assert_eq!(c1["status"], "wontfix");
    assert_eq!(c1["status_reason"], "later");

    let other_reason = status("e4", 3, "c1", "wontfix", Some("never"));
    let view = with(&[wontfix.clone(), other_reason]);
    assert_eq!(find(&view, "comments", "c1")["status_reason"], "never");

    let resolved = status("e4", 3, "c1", "resolved", None);
    let view = with(&[wontfix.clone(), resolved]);
    let c1 = find(&view, "comments", "c1");
    assert_eq!(keys(c1), ["id", "author", "timestamp", "body", "status"]);
    assert_eq!(c1["status"], "resolved");

    let null_reason = event(
        "e4",
        3,
        "status",
        json!({ "comment": "c1", "status": "open", "status_reason": null }),
    );
    let view = with(&[wontfix, null_reason]);
    assert_eq!(
        keys(find(&view, "comments", "c1")),
        ["id", "author", "timestamp", "body", "status"],
        "a null reason is no reason"
    );
}

#[test]
fn status_without_reason_removes_the_reason_the_comment_was_created_with() {
    let view = valid_view(&[
        diff("e1", 0),
        comment(
            "e2",
            1,
            json!({ "id": "c1", "status": "wontfix", "status_reason": "initial", "body": "b", "x_k": 1 }),
        ),
        status("e3", 2, "c1", "resolved", None),
    ]);
    let c1 = find(&view, "comments", "c1");
    assert_eq!(
        keys(c1),
        ["id", "author", "timestamp", "status", "body", "x_k"],
        "status is set in place and the other keys keep their order"
    );
    assert_eq!(c1["status"], "resolved");
}

#[test]
fn applied_records_the_commit() {
    let view = valid_view(&[
        diff("e1", 0),
        root("e2", 1, "c1"),
        comment(
            "e3",
            2,
            json!({ "id": "c2", "reply_to": "c1", "applied_in": null, "body": "b" }),
        ),
        applied("e4", 3, "c1", "abc1"),
        applied("e5", 4, "c2", "abc2"),
        applied("e6", 5, "c1", "abc3"),
    ]);
    let c1 = find(&view, "comments", "c1");
    assert_eq!(
        keys(c1),
        ["id", "author", "timestamp", "body", "applied_in"]
    );
    assert_eq!(c1["applied_in"], "abc3", "a later applied event replaces");
    let c2 = find(&view, "comments", "c2");
    assert_eq!(
        keys(c2),
        [
            "id",
            "author",
            "timestamp",
            "reply_to",
            "applied_in",
            "body"
        ],
        "an existing applied_in is set in place"
    );
    assert_eq!(c2["applied_in"], "abc2");
}

#[test]
fn x_fields_on_payloads_survive_and_envelope_x_fields_stay_out() {
    let mut events = vec![
        event(
            "e1",
            0,
            "diff",
            json!({ "diff": { "base": "main", "head": "abc", "x_ci": { "run": 7 } } }),
        ),
        event(
            "e2",
            1,
            "define_tag",
            json!({ "tag": {
                "id": "risk", "description": "d", "x_color": "red",
                "bands": [{ "min": 0.0, "max": 1.0, "meaning": "m", "x_band": 1 }]
            } }),
        ),
        event(
            "e3",
            2,
            "review",
            json!({ "review": { "id": "r1", "x_r": [1, 2], "head": "abc", "verdict": "COMMENT" } }),
        ),
        comment(
            "e4",
            3,
            json!({ "id": "c1", "x_c": "v", "body": "b", "tags": [{ "id": "risk", "by": "a", "x_t": true }] }),
        ),
        tag(
            "e5",
            4,
            "diff",
            json!({ "id": "risk", "by": "a", "x_why": null }),
        ),
    ];
    for event in &mut events {
        event["x_env"] = json!("envelope only");
    }
    let view = valid_view(&events);
    assert_eq!(view["diff"]["x_ci"], json!({ "run": 7 }));
    let definition = &view["definitions"]["tags"][0];
    assert_eq!(definition["x_color"], "red");
    assert_eq!(definition["bands"][0]["x_band"], 1);
    let r1 = find(&view, "reviews", "r1");
    assert_eq!(
        keys(r1),
        ["id", "author", "x_r", "head", "verdict", "submitted_at"]
    );
    assert_eq!(r1["x_r"], json!([1, 2]));
    let c1 = find(&view, "comments", "c1");
    assert_eq!(c1["x_c"], "v");
    assert_eq!(c1["tags"][0]["x_t"], true);
    assert_eq!(
        view["tags"],
        json!([{ "id": "risk", "by": "a", "x_why": null, "head": "abc" }])
    );
    assert!(!to_pretty(&view).contains("x_env"));
}

// ---- step 3: deferral ----

#[test]
fn several_deferred_events_on_one_target_keep_their_relative_order() {
    let view = valid_view(&[
        diff("e0", 0),
        reply("e1", 1, "c2", "c1"),
        tag(
            "e2",
            2,
            "comment:c1",
            json!({ "id": "risk", "by": "a", "value": 0.1 }),
        ),
        reply("e3", 3, "c3", "c1"),
        status("e4", 4, "c1", "wontfix", Some("first")),
        tag(
            "e5",
            5,
            "comment:c1",
            json!({ "id": "risk", "by": "a", "value": 0.7 }),
        ),
        applied("e6", 6, "c1", "abc1"),
        anchor("e7", 7, "c1", json!({ "path": "a.kt" })),
        status("e8", 8, "c1", "resolved", None),
        applied("e9", 9, "c1", "abc2"),
        root("e10", 30, "c1"),
    ]);
    assert_eq!(ids(&view, "comments"), ["c1", "c2", "c3"]);
    let c1 = find(&view, "comments", "c1");
    assert_eq!(
        keys(c1),
        [
            "id",
            "author",
            "timestamp",
            "body",
            "tags",
            "status",
            "applied_in",
            "path"
        ],
        "keys appear in the order their events were applied"
    );
    assert_eq!(
        c1["tags"],
        json!([{ "id": "risk", "by": "a", "value": 0.7, "head": "abc" }])
    );
    assert_eq!(c1["status"], "resolved");
    assert_eq!(c1["applied_in"], "abc2");
    assert_eq!(c1["timestamp"], ts(30));
}

#[test]
fn deferred_reply_releases_the_events_deferred_on_it() {
    let view = valid_view(&[
        diff("e0", 0),
        tag("e1", 1, "comment:c4", json!({ "id": "risk", "by": "a" })),
        reply("e2", 2, "c4", "c3"),
        reply("e3", 3, "c3", "c2"),
        applied("e4", 4, "c2", "abc1"),
        reply("e5", 5, "c2", "c1"),
        root("e6", 10, "c1"),
    ]);
    assert_eq!(ids(&view, "comments"), ["c1", "c2", "c3", "c4"]);
    assert_eq!(find(&view, "comments", "c2")["applied_in"], "abc1");
    assert_eq!(
        find(&view, "comments", "c4")["tags"],
        json!([{ "id": "risk", "by": "a", "head": "abc" }])
    );
}

/// SPEC step 3: "applied right after its target". What waits for c2 comes straight after c2,
/// before c4, which waits for c1 just like c2 does.
#[test]
fn events_deferred_on_a_released_comment_apply_before_its_later_siblings() {
    for c3_minute in [1, 4] {
        let view = valid_view(&[
            diff("e0", 0),
            reply("e1", c3_minute, "c3", "c2"),
            reply("e2", 2, "c2", "c1"),
            reply("e3", 3, "c4", "c1"),
            root("e4", 10, "c1"),
        ]);
        assert_eq!(
            ids(&view, "comments"),
            ["c1", "c2", "c3", "c4"],
            "c3 at minute {c3_minute}"
        );
    }
}

/// Goes through `fold_state` so the test is about releasing, not about validating a huge view.
#[test]
fn long_deferred_chain_is_released_without_recursion() {
    let mut events = vec![diff("e0", 0)];
    let length = 50_000;
    for n in (1..length).rev() {
        events.push(event_at(
            &format!("e{n}"),
            &ts(1),
            "comment",
            json!({ "comment": { "id": format!("c{n}"), "reply_to": format!("c{}", n - 1), "body": "b" } }),
        ));
    }
    events.push(root("e-root", 2, "c0"));
    let (state, diagnostics) = fold_state(&events);
    assert!(diagnostics.is_empty(), "{:?}", diagnostics.first());
    let view = state.view().unwrap();
    let ids = ids(&view, "comments");
    assert_eq!(ids.len(), length);
    assert!(ids.iter().enumerate().all(|(n, id)| *id == format!("c{n}")));
}

#[test]
fn comment_is_deferred_until_its_review_appears() {
    let view = valid_view(&[
        diff("e0", 0),
        comment(
            "e1",
            1,
            json!({ "id": "c1", "review_id": "r1", "body": "b" }),
        ),
        tag("e2", 2, "review:r1", json!({ "id": "risk", "by": "a" })),
        reply("e3", 3, "c2", "c1"),
        root("e4", 4, "c0"),
        review("e5", 5, "r1"),
    ]);
    assert_eq!(ids(&view, "reviews"), ["r1"]);
    assert_eq!(ids(&view, "comments"), ["c0", "c1", "c2"]);
    assert_eq!(
        find(&view, "reviews", "r1")["tags"],
        json!([{ "id": "risk", "by": "a", "head": "abc" }])
    );
    assert_eq!(find(&view, "comments", "c1")["review_id"], "r1");
}

#[test]
fn comment_and_review_ids_are_separate_namespaces() {
    let folded = run(&[
        diff("e0", 0),
        review("e1", 1, "x"),
        tag("e2", 2, "comment:x", json!({ "id": "risk", "by": "a" })),
        reply("e3", 3, "c2", "x"),
        root("e4", 4, "y"),
        tag("e5", 5, "review:y", json!({ "id": "risk", "by": "a" })),
        comment(
            "e6",
            6,
            json!({ "id": "c3", "review_id": "y", "body": "b" }),
        ),
    ]);
    assert_eq!(
        errors(&folded),
        [
            (Rule::TargetNeverAppeared, "event e2".to_string()),
            (Rule::TargetNeverAppeared, "event e3".to_string()),
            (Rule::TargetNeverAppeared, "event e5".to_string()),
            (Rule::TargetNeverAppeared, "event e6".to_string()),
        ]
    );
    let view = view(&folded);
    assert_eq!(ids(view, "comments"), ["y"]);
    assert!(find(view, "reviews", "x").get("tags").is_none());
    assert!(find(view, "comments", "y").get("tags").is_none());
}

#[test]
fn comment_missing_both_reply_to_and_review_id_waits_for_both() {
    let both = comment(
        "e1",
        1,
        json!({ "id": "c2", "reply_to": "c1", "review_id": "r1", "body": "b" }),
    );
    let child = reply("e2", 2, "c3", "c2");
    for (first, second) in [
        (root("e3", 3, "c1"), review("e4", 4, "r1")),
        (review("e3", 3, "r1"), root("e4", 4, "c1")),
    ] {
        let half = run(&[diff("e0", 0), both.clone(), child.clone(), first.clone()]);
        assert_eq!(
            log_errors(&half),
            [
                (Rule::TargetNeverAppeared, "event e1".to_string()),
                (Rule::TargetNeverAppeared, "event e2".to_string())
            ],
            "one of the two targets is still missing"
        );
        let appeared = if first["type"] == "comment" {
            vec!["c1"]
        } else {
            vec![]
        };
        assert_eq!(ids(view(&half), "comments"), appeared);

        // With both targets there, the reply is judged: `review_id` is a root-only field, so it
        // is refused, and what waits for it never sees it appear.
        let whole = run(&[diff("e0", 0), both.clone(), child.clone(), first, second]);
        assert_eq!(
            errors(&whole),
            [
                (Rule::RootOnlyFieldOnReply, "event e1".to_string()),
                (Rule::TargetNeverAppeared, "event e2".to_string())
            ]
        );
        let ids = ids(view(&whole), "comments");
        assert_eq!(ids, ["c1"]);
    }
}

#[test]
fn a_reply_that_names_a_review_waits_for_both_targets_and_is_then_refused() {
    let folded = run(&[
        diff("e0", 0),
        comment(
            "e1",
            1,
            json!({ "id": "c2", "reply_to": "c1", "review_id": "r1", "body": "b" }),
        ),
        comment(
            "e2",
            2,
            json!({ "id": "c3", "review_id": "r1", "body": "b" }),
        ),
        root("e3", 3, "c1"),
        review("e4", 4, "r1"),
    ]);
    // e1 waits for c1, then for r1, then is refused: `review_id` is a root-only field. A reply
    // that names a review is the only comment with two targets, so its place among the waiting
    // events no longer shows in the view.
    assert_eq!(
        errors(&folded),
        [(Rule::RootOnlyFieldOnReply, "event e1".to_string())]
    );
    assert_eq!(ids(view(&folded), "comments"), ["c1", "c3"]);
}

#[test]
fn deferred_status_and_anchor_on_a_reply_are_refused_when_the_reply_appears() {
    let folded = run(&[
        diff("e0", 0),
        status("e1", 1, "c2", "resolved", Some("r")),
        anchor("e2", 2, "c2", json!({ "path": "a.kt" })),
        root("e3", 3, "c1"),
        reply("e4", 4, "c2", "c1"),
    ]);
    assert_eq!(
        errors(&folded),
        [
            (Rule::StatusOnReply, "event e1".to_string()),
            (Rule::AnchorOnReply, "event e2".to_string())
        ]
    );
    assert_eq!(
        keys(find(view(&folded), "comments", "c2")),
        ["id", "author", "timestamp", "reply_to", "body"]
    );
}

#[test]
fn status_and_anchor_on_a_reply_are_not_applied() {
    let events = [
        diff("e0", 0),
        root("e1", 1, "c1"),
        reply("e2", 2, "c2", "c1"),
    ];
    let before = valid_view(&events);
    let mut with = events.to_vec();
    with.push(status("e3", 3, "c2", "resolved", None));
    with.push(anchor("e4", 4, "c2", json!({ "path": "a.kt" })));
    let folded = run(&with);
    assert_eq!(
        errors(&folded),
        [
            (Rule::StatusOnReply, "event e3".to_string()),
            (Rule::AnchorOnReply, "event e4".to_string())
        ]
    );
    assert_eq!(view(&folded), &before);
}

#[test]
fn reply_to_null_is_a_root() {
    let view = valid_view(&[
        diff("e0", 0),
        comment(
            "e1",
            1,
            json!({ "id": "c1", "reply_to": null, "review_id": null, "body": "b" }),
        ),
        status("e2", 2, "c1", "resolved", None),
        anchor("e3", 3, "c1", json!({ "path": "a.kt" })),
    ]);
    let c1 = find(&view, "comments", "c1");
    assert_eq!(c1["status"], "resolved");
    assert_eq!(c1["path"], "a.kt");
    assert_eq!(c1["reply_to"], Value::Null, "kept as written");
}

fn never_appearing() -> Vec<(&'static str, Value)> {
    vec![
        (
            "tag on a comment",
            tag("e9", 9, "comment:nope", json!({ "id": "risk", "by": "a" })),
        ),
        (
            "tag on a review",
            tag("e9", 9, "review:nope", json!({ "id": "risk", "by": "a" })),
        ),
        ("status", status("e9", 9, "nope", "resolved", None)),
        ("anchor", anchor("e9", 9, "nope", json!({ "path": "a.kt" }))),
        ("applied", applied("e9", 9, "nope", "abc1")),
        ("reply_to", reply("e9", 9, "c9", "nope")),
        (
            "review_id",
            comment(
                "e9",
                9,
                json!({ "id": "c9", "review_id": "nope", "body": "b" }),
            ),
        ),
    ]
}

#[test]
fn event_whose_target_never_appears_is_an_error_and_is_not_applied() {
    let base = [diff("e0", 0), review("e1", 1, "r1"), root("e2", 2, "c1")];
    let before = valid_view(&base);
    for (what, event) in never_appearing() {
        let mut events = base.to_vec();
        events.push(event);
        let folded = run(&events);
        assert_eq!(
            errors(&folded),
            [(Rule::TargetNeverAppeared, "event e9".to_string())],
            "{what}"
        );
        let diagnostic = folded
            .diagnostics
            .iter()
            .find(|d| d.rule == Rule::TargetNeverAppeared)
            .unwrap();
        assert!(
            diagnostic.message.contains("nope"),
            "{what}: {}",
            diagnostic.message
        );
        assert_eq!(view(&folded), &before, "{what}");
    }
}

#[test]
fn comment_replying_to_itself_never_appears() {
    let folded = run(&[
        diff("e0", 0),
        reply("e1", 1, "c1", "c1"),
        reply("e2", 2, "c2", "c3"),
        reply("e3", 3, "c3", "c2"),
    ]);
    assert_eq!(
        errors(&folded),
        [
            (Rule::TargetNeverAppeared, "event e1".to_string()),
            (Rule::TargetNeverAppeared, "event e2".to_string()),
            (Rule::TargetNeverAppeared, "event e3".to_string())
        ]
    );
    assert_eq!(view(&folded)["comments"], json!([]));
}

// ---- log parsing ----

#[test]
fn blank_lines_in_a_log_are_skipped() {
    let diff = diff("e1", 0).to_string();
    let comment = root("e2", 1, "c1").to_string();
    let log = format!("\n{diff}\r\n\n   \t\n{comment}\n\n");
    let (events, diagnostics) = parse_log(&log);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(events.len(), 2);
    assert_eq!(ids(&valid_view(&events), "comments"), ["c1"]);
}

#[test]
fn parse_log_reports_bad_lines_by_number_and_leaves_them_out() {
    let diff = diff("e1", 0).to_string();
    let comment = root("e2", 1, "c1").to_string();
    let mut bad_at = root("e-bad", 2, "c2");
    bad_at["at"] = json!("yesterday");
    let log =
        format!("{diff}\nnot json\n\n[1, 2]\n\"text\"\n{bad_at}\n{comment}\n{{\"eid\":\"e3\"");
    let (events, diagnostics) = parse_log(&log);
    assert_eq!(
        events
            .iter()
            .map(|e| e["eid"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["e1", "e2"]
    );
    let found: Vec<(Rule, &str)> = diagnostics
        .iter()
        .map(|d| (d.rule, d.at.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (Rule::InvalidJson, "line 2"),
            (Rule::EventSchema, "line 4"),
            (Rule::EventSchema, "line 5"),
            (Rule::EventSchema, "line 6"),
            (Rule::InvalidJson, "line 8"),
        ]
    );
    let schema = &diagnostics[3];
    assert!(
        schema.message.contains("e-bad") && schema.message.contains("/at"),
        "{}",
        schema.message
    );
}

// ---- robustness ----

#[test]
fn fold_reports_events_that_were_never_schema_checked_instead_of_panicking() {
    let actor = json!({ "name": "sjors", "type": "human" });
    // A diff first, or every event but a diff would wait for one, unexamined.
    let events = [
        diff("e0", 0),
        json!(null),
        json!([]),
        json!({}),
        json!({ "eid": 7 }),
        json!({ "eid": "a" }),
        json!({ "eid": "b", "type": "diff", "at": "yesterday", "actor": actor, "diff": {} }),
        json!({ "eid": "c", "type": "comment", "at": ts(1), "actor": actor, "comment": 3 }),
        json!({ "eid": "d", "type": "comment", "at": ts(1), "actor": actor, "comment": {} }),
        json!({ "eid": "e", "type": "tag", "at": ts(1), "actor": actor, "target": 1, "tag": 2 }),
        json!({ "eid": "f", "type": "status", "at": ts(1), "actor": actor }),
        json!({ "eid": "g", "type": "anchor", "at": ts(1), "actor": actor, "comment": "c1" }),
        json!({ "eid": "h", "type": "applied", "at": ts(1), "actor": actor, "comment": "c1" }),
        json!({ "eid": "i", "type": "review", "at": ts(1), "actor": actor, "review": [] }),
        json!({ "eid": "j", "type": "define_tag", "at": ts(1), "actor": actor, "tag": "x" }),
        json!({ "eid": "k", "type": "launch", "at": ts(1), "actor": actor }),
        json!({ "eid": "l", "type": "diff", "at": ts(1) }),
    ];
    let folded = fold(&events);
    assert!(folded.view.is_some());
    assert_eq!(
        folded.diagnostics.len(),
        events.len() - 1,
        "{:?}",
        folded.diagnostics
    );
    assert!(
        folded
            .diagnostics
            .iter()
            .all(|d| d.rule == Rule::EventSchema),
        "{:?}",
        folded.diagnostics
    );
}

#[test]
fn to_pretty_is_two_space_json_with_a_trailing_newline_and_unescaped_text() {
    assert_eq!(
        to_pretty(&json!({ "b": [0.0, 0.55, 1], "a": "é × 😀", "c": {}, "d": [] })),
        "{\n  \"b\": [\n    0,\n    0.55,\n    1\n  ],\n  \"a\": \"é × 😀\",\n  \"c\": {},\n  \"d\": []\n}\n"
    );
}

// ---- the state the append step works on ----

#[test]
fn state_applies_one_event_and_answers_lookups() {
    let agent = json!({ "name": "security-review", "type": "agent", "version": "1.2" });
    let define = |eid: &str, actor: &Value, definition: Value| {
        by(
            event(eid, 9, "define_tag", json!({ "tag": definition })),
            actor.clone(),
        )
    };
    let log = [
        diff("e0", 0),
        define("e1", &agent, json!({ "id": "risk", "description": "d" })),
        review("e2", 2, "r1"),
        by(
            comment(
                "e3",
                3,
                json!({ "id": "c1", "blocking": true, "body": "b" }),
            ),
            agent.clone(),
        ),
        reply("e4", 4, "c2", "c1"),
    ];
    let (mut state, diagnostics) = fold_state(&log);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    let c1 = state.comment("c1").unwrap();
    assert_eq!(c1["author"]["name"], "security-review");
    assert_eq!(c1["blocking"], true);
    assert_eq!(state.comment("c2").unwrap()["reply_to"], "c1");
    assert!(state.comment("r1").is_none());
    assert_eq!(state.review("r1").unwrap()["verdict"], "COMMENT");
    assert!(state.review("c1").is_none());
    assert_eq!(
        state.definition("risk").unwrap()["defined_by"],
        "security-review@1.2"
    );
    assert!(state.definition("noise").is_none());

    let rules = |diagnostics: Vec<Diagnostic>| -> Vec<(Rule, String)> {
        diagnostics.into_iter().map(|d| (d.rule, d.at)).collect()
    };
    let before = state.view();
    assert_eq!(
        rules(state.apply(&status("n1", 10, "c9", "resolved", None))),
        no_errors(),
        "it waits for c9"
    );
    assert_eq!(
        rules(state.apply(&status("n2", 10, "c2", "resolved", None))),
        [(Rule::StatusOnReply, "event n2".to_string())]
    );
    assert_eq!(
        rules(state.apply(&anchor("n3", 10, "c2", json!({ "path": "a.kt" })))),
        [(Rule::AnchorOnReply, "event n3".to_string())]
    );
    assert_eq!(
        state.view(),
        before,
        "refused and waiting events change nothing"
    );
    assert_eq!(rules(state.apply(&root("n4", 10, "c9"))), no_errors());
    assert_eq!(
        state.comment("c9").unwrap()["status"],
        "resolved",
        "c9 appearing brings n1 back"
    );

    assert_eq!(
        rules(state.apply(&status("n5", 11, "c1", "resolved", None))),
        no_errors()
    );
    assert_eq!(state.comment("c1").unwrap()["status"], "resolved");
    assert_eq!(
        find(&state.view().unwrap(), "comments", "c1")["status"],
        "resolved"
    );

    // A definition's meaning is its description and bands: whoever repeats it, with whatever
    // `defined_by` or `x_` fields, reuses it.
    let human = json!({ "name": "sjors", "type": "human" });
    let reuses = [
        define("n6", &agent, json!({ "description": "d", "id": "risk" })),
        define(
            "n7",
            &human,
            json!({ "id": "risk", "description": "d", "defined_by": "security-review@1.2" }),
        ),
        define("n9", &human, json!({ "id": "risk", "description": "d" })),
        define(
            "n12",
            &human,
            json!({ "id": "risk", "description": "d", "defined_by": "sjors" }),
        ),
        define(
            "n13",
            &agent,
            json!({ "id": "risk", "description": "d", "x_note": "more" }),
        ),
    ];
    let definition = state.definition("risk").cloned();
    for reuse in reuses {
        assert_eq!(rules(state.apply(&reuse)), no_errors(), "{reuse}");
        assert_eq!(state.definition("risk").cloned(), definition, "{reuse}");
    }
    let other_text = define(
        "n8",
        &agent,
        json!({ "id": "risk", "description": "other" }),
    );
    assert_eq!(
        rules(state.apply(&other_text)),
        [(Rule::TagRedefined, "event n8".to_string())]
    );
    assert_eq!(state.definition("risk").cloned(), definition);
    let new_id = define("n10", &agent, json!({ "id": "noise", "description": "n" }));
    assert_eq!(rules(state.apply(&new_id)), no_errors());
    assert_eq!(
        state.definition("noise").unwrap()["defined_by"],
        "security-review@1.2"
    );
}

#[test]
fn state_without_diff_has_no_view() {
    let (state, diagnostics) = fold_state(&[root("e1", 1, "c1")]);
    assert!(diagnostics.is_empty());
    assert!(state.view().is_none());
    assert!(state.comment("c1").is_none(), "it waits for the diff");
}
