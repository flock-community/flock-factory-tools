//! Writer rules (`check_append`) and the locked file append (`append`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use orf::{
    AppendError, Appended, Diagnostic, FoldOptions, Rule, Severity, append, check_append, fold,
    parse_log, to_pretty,
};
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

/// A fresh, empty directory per test under Cargo's scratch directory for integration tests.
fn scratch(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "append-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn human(name: &str) -> Value {
    json!({ "name": name, "type": "human" })
}

fn agent(name: &str) -> Value {
    json!({ "name": name, "type": "agent", "version": "1.0" })
}

fn at(minute: u32) -> String {
    format!("2026-12-18T10:{minute:02}:00+01:00")
}

fn diff_event() -> Value {
    json!({ "eid": "e-diff", "type": "diff", "at": at(0), "actor": human("sjors"),
            "diff": { "base": "main", "head": "abc" } })
}

fn comment(eid: &str, minute: u32, actor: Value, payload: Value) -> Value {
    json!({ "eid": eid, "type": "comment", "at": at(minute), "actor": actor, "comment": payload })
}

fn root(eid: &str, id: &str, actor: Value, blocking: Option<bool>) -> Value {
    let mut payload = json!({ "id": id, "body": "A finding." });
    if let Some(blocking) = blocking {
        payload["blocking"] = blocking.into();
    }
    comment(eid, 1, actor, payload)
}

fn status(eid: &str, actor: Value, id: &str, status: &str) -> Value {
    json!({ "eid": eid, "type": "status", "at": at(2), "actor": actor,
            "comment": id, "status": status, "status_reason": "Because." })
}

fn rules(diagnostics: &[Diagnostic]) -> Vec<Rule> {
    diagnostics.iter().map(|d| d.rule).collect()
}

fn refused(existing: &[Value], event: &Value) -> Vec<Rule> {
    match check_append(existing, event) {
        Ok(appended) => panic!("accepted as {appended:?}"),
        Err(diagnostics) => rules(&diagnostics),
    }
}

fn accepted(existing: &[Value], event: &Value) -> Appended {
    check_append(existing, event).unwrap_or_else(|d| {
        panic!(
            "refused: {:?}",
            d.iter().map(ToString::to_string).collect::<Vec<_>>()
        )
    })
}

// --- check_append: refusals and their positive counterparts ---

#[test]
fn existing_log_with_errors_refuses_every_append() {
    let broken = [
        diff_event(),
        root("e1", "c1", human("sjors"), None),
        root("e2", "c1", human("sjors"), None),
    ];
    assert_eq!(
        refused(&broken, &root("e3", "c3", human("sjors"), None)),
        [Rule::DuplicateCommentId]
    );
}

#[test]
fn existing_log_with_warnings_only_accepts_appends() {
    let stale = json!({ "eid": "e1", "type": "review", "at": at(1), "actor": human("sjors"),
                        "review": { "id": "r1", "head": "old", "verdict": "COMMENT" } });
    let existing = [diff_event(), stale];
    assert_eq!(
        accepted(&existing, &root("e2", "c1", human("sjors"), None)),
        Appended::Written
    );
}

#[test]
fn event_schema_is_checked() {
    let only_schema = |event: &Value| {
        let found = refused(&[diff_event()], event);
        assert!(
            !found.is_empty() && found.iter().all(|r| *r == Rule::EventSchema),
            "{found:?}"
        );
    };
    let mut event = root("e1", "c1", human("sjors"), None);
    event["comment"]["colour"] = "red".into();
    only_schema(&event);
    let mut event = root("e1", "c1", human("sjors"), None);
    event["at"] = "yesterday".into();
    only_schema(&event);
    only_schema(&json!([1, 2]));
}

#[test]
fn same_eid_same_event_is_already_present_also_with_other_key_order() {
    let event = root("e1", "c1", human("sjors"), None);
    let existing = [diff_event(), event.clone()];
    assert_eq!(accepted(&existing, &event), Appended::AlreadyPresent);

    let reordered: Value = serde_json::from_str(
        r#"{"comment":{"body":"A finding.","id":"c1"},"actor":{"type":"human","name":"sjors"},"at":"2026-12-18T10:01:00+01:00","type":"comment","eid":"e1"}"#,
    )
    .unwrap();
    assert_eq!(accepted(&existing, &reordered), Appended::AlreadyPresent);
}

#[test]
fn same_eid_different_event_is_eid_reused() {
    let existing = [diff_event(), root("e1", "c1", human("sjors"), None)];
    assert_eq!(
        refused(&existing, &root("e1", "c2", human("sjors"), None)),
        [Rule::EidReused]
    );
}

#[test]
fn duplicate_comment_and_review_ids_are_refused() {
    let existing = [diff_event(), root("e1", "c1", human("sjors"), None)];
    assert_eq!(
        refused(&existing, &root("e2", "c1", human("sjors"), None)),
        [Rule::DuplicateCommentId]
    );
    let review = |eid: &str| {
        json!({ "eid": eid, "type": "review", "at": at(1), "actor": human("sjors"),
                "review": { "id": "r1", "head": "abc", "verdict": "COMMENT" } })
    };
    let existing = [diff_event(), review("e1")];
    assert_eq!(refused(&existing, &review("e2")), [Rule::DuplicateReviewId]);
}

#[test]
fn duplicate_ids_are_refused_before_the_log_has_a_diff() {
    // Otherwise the log would accept them now and refuse its first `diff` forever after.
    let existing = [root("e1", "c1", human("sjors"), None)];
    assert_eq!(
        refused(&existing, &root("e2", "c1", human("sjors"), None)),
        [Rule::DuplicateCommentId]
    );
}

#[test]
fn the_stand_in_diff_never_shows() {
    let log = scratch("stand-in").join("r.review.jsonl");
    let first = root("e1", "c1", human("sjors"), None);
    append_ok(&log, &first);
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        format!("{}\n", serde_json::to_string(&first).unwrap()),
        "only the event is written"
    );
    let refusal = match append(&log, &root("e2", "c1", human("sjors"), None)) {
        Err(AppendError::Refused(diagnostics)) => diagnostics,
        other => panic!("expected a refusal, got {other:?}"),
    };
    for diagnostic in &refusal {
        let text = diagnostic.to_string();
        assert!(
            !text.contains("placeholder") && !text.contains("stand-in"),
            "{text}"
        );
        assert!(!text.contains("/diff"), "{text}");
    }
    let (events, _) = parse_log(&fs::read_to_string(&log).unwrap());
    assert_eq!(events, [first]);
    assert!(fold(&events, FoldOptions::default()).view.is_none());
}

#[test]
fn tag_redefinition_is_refused_and_a_reuse_accepted() {
    let define = |eid: &str, actor: Value, tag: Value| json!({ "eid": eid, "type": "define_tag", "at": at(1), "actor": actor, "tag": tag });
    let existing = [
        diff_event(),
        define(
            "e1",
            human("sjors"),
            json!({ "id": "risk", "description": "How risky" }),
        ),
    ];
    for (why, actor, tag) in [
        (
            "other description",
            human("sjors"),
            json!({ "id": "risk", "description": "Other" }),
        ),
        (
            "stated other definer",
            human("anna"),
            json!({ "id": "risk", "description": "How risky", "defined_by": "anna" }),
        ),
        (
            "extra x_ field",
            human("sjors"),
            json!({ "id": "risk", "description": "How risky", "x_note": "n" }),
        ),
        (
            "bands added",
            human("sjors"),
            json!({ "id": "risk", "description": "How risky",
                 "bands": [ { "min": 0.0, "max": 1.0, "meaning": "m" } ] }),
        ),
    ] {
        assert_eq!(
            refused(&existing, &define("e2", actor, tag)),
            [Rule::TagRedefined],
            "{why}"
        );
    }
    for (why, actor, tag) in [
        (
            "identical",
            human("sjors"),
            json!({ "id": "risk", "description": "How risky" }),
        ),
        // `defined_by` only counts when the event states it.
        (
            "reuse by someone else",
            human("anna"),
            json!({ "description": "How risky", "id": "risk" }),
        ),
        (
            "stated same definer",
            human("anna"),
            json!({ "id": "risk", "description": "How risky", "defined_by": "sjors" }),
        ),
        (
            "new id",
            human("anna"),
            json!({ "id": "noise", "description": "New" }),
        ),
    ] {
        let event = define("e2", actor, tag);
        assert_eq!(accepted(&existing, &event), Appended::Written, "{why}");
        let mut events = existing.to_vec();
        events.push(event);
        let view = fold(&events, FoldOptions::default()).view.unwrap();
        assert_eq!(
            view["definitions"]["tags"][0],
            json!({ "id": "risk", "description": "How risky", "defined_by": "sjors" }),
            "{why}: the first definition stays"
        );
    }
}

#[test]
fn missing_targets_are_refused_and_present_ones_accepted() {
    let existing = [diff_event(), root("e1", "c1", human("sjors"), None)];
    let review = json!({ "eid": "e9", "type": "review", "at": at(1), "actor": human("sjors"),
                         "review": { "id": "r1", "head": "abc", "verdict": "COMMENT" } });
    let with_review = [existing[0].clone(), existing[1].clone(), review];
    let tag = |target: &str| {
        json!({ "eid": "e2", "type": "tag", "at": at(2), "actor": human("sjors"),
                "target": target, "tag": { "id": "noise", "by": "sjors", "value": 0.1 } })
    };
    let anchor = |id: &str| {
        json!({ "eid": "e2", "type": "anchor", "at": at(2), "actor": human("sjors"),
                "comment": id, "anchor": { "path": "a.kt" } })
    };
    let applied = |id: &str| {
        json!({ "eid": "e2", "type": "applied", "at": at(2), "actor": human("sjors"),
                "comment": id, "applied_in": "def" })
    };
    let reply = |to: &str| {
        comment(
            "e2",
            2,
            human("sjors"),
            json!({ "id": "c2", "reply_to": to, "body": "Hm." }),
        )
    };
    let in_review = |review: &str| {
        comment(
            "e2",
            2,
            human("sjors"),
            json!({ "id": "c2", "review_id": review, "body": "Hm." }),
        )
    };
    for missing in [
        tag("comment:c9"),
        tag("review:r9"),
        status("e2", human("sjors"), "c9", "resolved"),
        anchor("c9"),
        applied("c9"),
        reply("c9"),
        in_review("r9"),
    ] {
        assert_eq!(
            refused(&with_review, &missing),
            [Rule::TargetMissing],
            "{missing}"
        );
    }
    for present in [
        tag("comment:c1"),
        tag("review:r1"),
        tag("diff"),
        status("e2", human("sjors"), "c1", "resolved"),
        anchor("c1"),
        applied("c1"),
        reply("c1"),
        in_review("r1"),
    ] {
        assert_eq!(
            accepted(&with_review, &present),
            Appended::Written,
            "{present}"
        );
    }
}

#[test]
fn a_candidate_with_an_earlier_at_than_its_target_is_accepted() {
    // A clock running behind: the target is in the log, so the writer accepts; the fold defers.
    let existing = [
        diff_event(),
        comment("e1", 5, human("sjors"), json!({ "id": "c1", "body": "b" })),
    ];
    let early_reply = comment(
        "e2",
        4,
        human("anna"),
        json!({ "id": "c2", "reply_to": "c1", "body": "r" }),
    );
    let early_status = json!({ "eid": "e3", "type": "status", "at": at(3), "actor": human("anna"),
                               "comment": "c1", "status": "resolved", "status_reason": "ok" });
    assert_eq!(accepted(&existing, &early_reply), Appended::Written);
    let mut events = existing.to_vec();
    events.push(early_reply);
    assert_eq!(accepted(&events, &early_status), Appended::Written);
    events.push(early_status);
    let folded = fold(&events, FoldOptions::default());
    assert!(folded.diagnostics.is_empty(), "{:?}", folded.diagnostics);
    let view = folded.view.unwrap();
    assert_eq!(view["comments"][1]["id"], "c2");
    assert_eq!(view["comments"][0]["status"], "resolved");
}

#[test]
fn the_writer_does_not_defer_targets_that_are_not_in_the_log() {
    let rework = example_events("rework");
    let upto = |last: &str| -> Vec<Value> {
        let end = rework.iter().position(|e| e["eid"] == last).unwrap();
        rework[..=end].to_vec()
    };
    let event = |eid: &str| rework.iter().find(|e| e["eid"] == eid).unwrap().clone();
    let without_c6 = upto("e20");
    let refusal = check_append(&without_c6, &event("e22")).unwrap_err();
    assert_eq!(
        refusal
            .iter()
            .map(|d| (d.rule, d.at.as_str()))
            .collect::<Vec<_>>(),
        [(Rule::TargetMissing, "event e22")]
    );
    assert_eq!(refused(&without_c6, &event("e23")), [Rule::TargetMissing]);

    let actor = event("e21")["actor"].clone();
    let on_c6 = |kind: &str, extra: Value| {
        let mut e = json!({ "eid": "x1", "type": kind, "at": "2026-12-18T10:30:00+01:00",
                            "actor": actor });
        e.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        e
    };
    for missing in [
        on_c6(
            "anchor",
            json!({ "comment": "c6", "anchor": { "path": "a.kt" } }),
        ),
        on_c6(
            "applied",
            json!({ "comment": "c6", "applied_in": "e7f8a9b" }),
        ),
        on_c6(
            "tag",
            json!({ "target": "comment:c6",
                             "tag": { "id": "attention", "by": "coding-agent@0.3", "value": 0.1 } }),
        ),
        // r3 is e24's review, not in the log before e21.
        on_c6(
            "tag",
            json!({ "target": "review:r3",
                             "tag": { "id": "attention", "by": "coding-agent@0.3", "value": 0.1 } }),
        ),
        on_c6(
            "comment",
            json!({ "comment": { "id": "c9", "review_id": "r3", "body": "b" } }),
        ),
    ] {
        assert_eq!(
            refused(&without_c6, &missing),
            [Rule::TargetMissing],
            "{missing}"
        );
    }
}

#[test]
fn status_and_anchor_on_a_reply_are_refused() {
    let existing = [
        diff_event(),
        root("e1", "c1", human("sjors"), None),
        comment(
            "e2",
            1,
            human("sjors"),
            json!({ "id": "c2", "reply_to": "c1", "body": "r" }),
        ),
    ];
    assert_eq!(
        refused(&existing, &status("e3", human("sjors"), "c2", "resolved")),
        [Rule::StatusOnReply]
    );
    let anchor = json!({ "eid": "e3", "type": "anchor", "at": at(2), "actor": human("sjors"),
                         "comment": "c2", "anchor": { "path": "a.kt" } });
    assert_eq!(refused(&existing, &anchor), [Rule::AnchorOnReply]);
}

#[test]
fn events_that_make_the_view_invalid_are_refused() {
    let existing = [diff_event(), root("e1", "c1", human("sjors"), None)];
    let blocking_reply = comment(
        "e2",
        2,
        human("sjors"),
        json!({ "id": "c2", "reply_to": "c1", "blocking": true, "body": "r" }),
    );
    assert_eq!(
        refused(&existing, &blocking_reply),
        [Rule::RootOnlyFieldOnReply]
    );
}

#[test]
fn warnings_never_block() {
    let tag = json!({ "eid": "e2", "type": "tag", "at": at(2), "actor": human("sjors"),
                      "target": "diff", "tag": { "id": "mood", "by": "sjors" } });
    assert_eq!(accepted(&[diff_event()], &tag), Appended::Written);
    assert_eq!(
        accepted(
            &[diff_event(), root("e1", "c1", human("sjors"), None)],
            &json!({ "eid": "e2", "type": "status", "at": at(2), "actor": human("sjors"),
                     "comment": "c1", "status": "wontfix" })
        ),
        Appended::Written
    );
}

#[test]
fn a_log_without_diff_accepts_appends_including_a_first_non_diff_event() {
    assert_eq!(
        accepted(&[], &root("e1", "c1", human("sjors"), None)),
        Appended::Written
    );
    let existing = [root("e1", "c1", human("sjors"), None)];
    assert_eq!(
        accepted(&existing, &status("e2", human("sjors"), "c1", "resolved")),
        Appended::Written
    );
    assert_eq!(accepted(&existing, &diff_event()), Appended::Written);
}

// --- close policy ---

#[test]
fn an_agent_may_not_close_a_blocking_thread_it_did_not_author() {
    let existing = [
        diff_event(),
        root("e1", "c1", agent("security-review"), Some(true)),
    ];
    for closing in ["resolved", "wontfix"] {
        assert_eq!(
            refused(
                &existing,
                &status("e2", agent("coding-agent"), "c1", closing)
            ),
            [Rule::CloseNotAllowed],
            "{closing}"
        );
    }
}

#[test]
fn the_author_a_human_or_a_non_closing_status_may() {
    let existing = [
        diff_event(),
        root("e1", "c1", agent("security-review"), Some(true)),
    ];
    for closing in ["resolved", "wontfix"] {
        // The author's name decides, not its version.
        let mut author = agent("security-review");
        author["version"] = "2.0".into();
        assert_eq!(
            accepted(&existing, &status("e2", author, "c1", closing)),
            Appended::Written
        );
        assert_eq!(
            accepted(&existing, &status("e2", human("sjors"), "c1", closing)),
            Appended::Written
        );
    }
    for other in ["open", "orphaned"] {
        assert_eq!(
            accepted(&existing, &status("e2", agent("coding-agent"), "c1", other)),
            Appended::Written,
            "{other}"
        );
    }
}

#[test]
fn non_blocking_threads_are_not_restricted() {
    for blocking in [Some(false), None] {
        let existing = [
            diff_event(),
            root("e1", "c1", agent("security-review"), blocking),
        ];
        assert_eq!(
            accepted(
                &existing,
                &status("e2", agent("coding-agent"), "c1", "resolved")
            ),
            Appended::Written,
            "{blocking:?}"
        );
    }
}

// --- append: the file ---

fn append_ok(log: &Path, event: &Value) -> Appended {
    append(log, event).unwrap_or_else(|e| panic!("{e}"))
}

fn append_refused(log: &Path, event: &Value) -> Vec<Rule> {
    match append(log, event) {
        Err(AppendError::Refused(diagnostics)) => rules(&diagnostics),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_missing_file_is_created_and_the_event_written_as_one_compact_line() {
    let log = scratch("create").join("r.review.jsonl");
    let event = diff_event();
    assert_eq!(append_ok(&log, &event), Appended::Written);
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        format!("{}\n", serde_json::to_string(&event).unwrap())
    );
}

#[test]
fn key_order_and_non_ascii_are_kept() {
    let log = scratch("order").join("r.review.jsonl");
    let line = r#"{"type":"diff","eid":"e1","actor":{"type":"human","name":"Zoë"},"at":"2026-12-18T10:00:00+01:00","diff":{"head":"abc","base":"main","x_note":"€"}}"#;
    append_ok(&log, &serde_json::from_str(line).unwrap());
    assert_eq!(fs::read_to_string(&log).unwrap(), format!("{line}\n"));
}

#[test]
fn a_missing_parent_directory_is_an_io_error() {
    let log = scratch("noparent").join("missing").join("r.review.jsonl");
    assert!(matches!(
        append(&log, &diff_event()),
        Err(AppendError::Io(_))
    ));
}

#[test]
fn a_file_without_trailing_newline_gets_one_first() {
    let log = scratch("newline").join("r.review.jsonl");
    let first = serde_json::to_string(&diff_event()).unwrap();
    fs::write(&log, &first).unwrap();
    let second = root("e1", "c1", human("sjors"), None);
    append_ok(&log, &second);
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        format!("{first}\n{}\n", serde_json::to_string(&second).unwrap())
    );
}

#[test]
fn already_present_writes_nothing_also_with_other_key_order() {
    let log = scratch("present").join("r.review.jsonl");
    append_ok(&log, &diff_event());
    let event = root("e1", "c1", human("sjors"), None);
    append_ok(&log, &event);
    let before = fs::read(&log).unwrap();
    assert_eq!(append_ok(&log, &event), Appended::AlreadyPresent);
    let reordered: Value = serde_json::from_str(
        r#"{"comment":{"body":"A finding.","id":"c1"},"actor":{"type":"human","name":"sjors"},"at":"2026-12-18T10:01:00+01:00","type":"comment","eid":"e1"}"#,
    )
    .unwrap();
    assert_eq!(append_ok(&log, &reordered), Appended::AlreadyPresent);
    assert_eq!(fs::read(&log).unwrap(), before);
}

#[test]
fn a_refused_append_leaves_the_file_byte_identical() {
    let log = scratch("refused").join("r.review.jsonl");
    // No trailing newline: a refusal must not even add that.
    let existing = format!(
        "{}\n{}",
        serde_json::to_string(&diff_event()).unwrap(),
        serde_json::to_string(&root("e1", "c1", agent("security-review"), Some(true))).unwrap()
    );
    fs::write(&log, &existing).unwrap();
    assert_eq!(
        append_refused(&log, &status("e2", agent("coding-agent"), "c1", "resolved")),
        [Rule::CloseNotAllowed]
    );
    assert_eq!(
        append_refused(&log, &root("e3", "c1", human("sjors"), None)),
        [Rule::DuplicateCommentId]
    );
    assert_eq!(fs::read_to_string(&log).unwrap(), existing);
}

#[test]
fn an_unparsable_existing_log_is_refused() {
    let log = scratch("garbage").join("r.review.jsonl");
    let existing = format!(
        "{}\nnot json\n",
        serde_json::to_string(&diff_event()).unwrap()
    );
    fs::write(&log, &existing).unwrap();
    assert_eq!(
        append_refused(&log, &root("e1", "c1", human("sjors"), None)),
        [Rule::InvalidJson]
    );
    assert_eq!(fs::read_to_string(&log).unwrap(), existing);
}

#[test]
fn replaying_each_example_in_file_order_reproduces_its_view() {
    for name in ["minimal", "full", "rework", "graded"] {
        let log = scratch(name).join(format!("{name}.review.jsonl"));
        for event in example_events(name) {
            assert_eq!(
                append_ok(&log, &event),
                Appended::Written,
                "{name} {}",
                event["eid"]
            );
        }
        let (events, diagnostics) = parse_log(&fs::read_to_string(&log).unwrap());
        assert!(diagnostics.is_empty(), "{name}");
        let folded = fold(&events, FoldOptions::default());
        let errors: Vec<&Diagnostic> = folded
            .diagnostics
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{name}: {errors:?}");
        assert_eq!(
            to_pretty(&folded.view.unwrap()),
            example(&format!("{name}.review.json")),
            "{name}"
        );
    }
}

#[test]
fn the_rework_log_as_it_stands_takes_a_further_append() {
    let log = scratch("rework-more").join("rework.review.jsonl");
    let original = example("rework.review.jsonl");
    fs::write(&log, &original).unwrap();
    let reply = json!({ "eid": "e31", "type": "comment", "at": "2026-12-18T10:30:00+01:00",
                        "actor": human("sjors"),
                        "comment": { "id": "c9", "reply_to": "c7", "body": "Thanks." } });
    assert_eq!(append_ok(&log, &reply), Appended::Written);
    let text = fs::read_to_string(&log).unwrap();
    assert_eq!(
        text,
        format!("{original}{}\n", serde_json::to_string(&reply).unwrap())
    );
    let (events, _) = parse_log(&text);
    let folded = fold(&events, FoldOptions::default());
    assert!(
        folded
            .diagnostics
            .iter()
            .all(|d| d.severity() == Severity::Warning),
        "{:?}",
        folded.diagnostics
    );
}

#[test]
fn concurrent_appends_from_threads_never_interleave() {
    const THREADS: usize = 8;
    const EACH: usize = 25;
    let log = scratch("threads").join("r.review.jsonl");
    append_ok(&log, &diff_event());
    thread::scope(|scope| {
        for t in 0..THREADS {
            let log = &log;
            scope.spawn(move || {
                for i in 0..EACH {
                    let event = comment(
                        &format!("t{t}-{i}"),
                        1,
                        agent(&format!("worker-{t}")),
                        json!({ "id": format!("c{t}-{i}"), "body": "x".repeat(200) }),
                    );
                    append_ok(log, &event);
                }
            });
        }
    });
    let text = fs::read_to_string(&log).unwrap();
    let mut eids = Vec::new();
    for line in text.lines() {
        let event: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
        eids.push(event["eid"].as_str().unwrap().to_string());
    }
    eids.retain(|eid| eid != "e-diff");
    eids.sort();
    let mut expected: Vec<String> = (0..THREADS)
        .flat_map(|t| (0..EACH).map(move |i| format!("t{t}-{i}")))
        .collect();
    expected.sort();
    assert_eq!(eids, expected);
    let (events, diagnostics) = parse_log(&text);
    assert!(diagnostics.is_empty());
    let errors: Vec<Diagnostic> = fold(&events, FoldOptions::default())
        .diagnostics
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}
