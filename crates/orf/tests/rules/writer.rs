//! Rule cases for writer-only rules.

use orf::{Diagnostic, check_append};
use serde_json::{Value, json};

fn diff() -> Value {
    json!({ "eid": "e1", "type": "diff", "at": "2026-12-18T10:00:00+01:00",
            "actor": { "name": "sjors", "type": "human" },
            "diff": { "base": "main", "head": "abc" } })
}

fn refused(existing: &[Value], event: Value) -> Vec<Diagnostic> {
    check_append(existing, &event).expect_err("the writer refuses this event")
}

pub fn target_missing() -> Vec<Diagnostic> {
    refused(
        &[diff()],
        json!({ "eid": "e2", "type": "status", "at": "2026-12-18T10:01:00+01:00",
                "actor": { "name": "sjors", "type": "human" },
                "comment": "c9", "status": "resolved" }),
    )
}

pub fn tag_redefined() -> Vec<Diagnostic> {
    let define = |eid: &str, description: &str| {
        json!({ "eid": eid, "type": "define_tag", "at": "2026-12-18T10:01:00+01:00",
                "actor": { "name": "sjors", "type": "human" },
                "tag": { "id": "risk", "description": description } })
    };
    refused(
        &[diff(), define("e2", "How risky")],
        define("e3", "Something else"),
    )
}

pub fn close_not_allowed() -> Vec<Diagnostic> {
    let root = json!({ "eid": "e2", "type": "comment", "at": "2026-12-18T10:01:00+01:00",
                       "actor": { "name": "security-review", "type": "agent" },
                       "comment": { "id": "c1", "blocking": true, "body": "Unchecked input." } });
    refused(
        &[diff(), root],
        json!({ "eid": "e3", "type": "status", "at": "2026-12-18T10:02:00+01:00",
                "actor": { "name": "coding-agent", "type": "agent" },
                "comment": "c1", "status": "resolved" }),
    )
}
