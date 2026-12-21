//! Rule cases for log parsing and folding.

use orf::{Diagnostic, fold, parse_log};

const DIFF: &str = r#"{"eid":"e1","type":"diff","at":"2026-12-18T10:00:00+01:00","actor":{"name":"sjors","type":"human"},"diff":{"base":"main","head":"abc"}}"#;
const ROOT_C1: &str = r#"{"eid":"e2","type":"comment","at":"2026-12-18T10:01:00+01:00","actor":{"name":"sjors","type":"human"},"comment":{"id":"c1","body":"A root."}}"#;
const REPLY_C2: &str = r#"{"eid":"e3","type":"comment","at":"2026-12-18T10:02:00+01:00","actor":{"name":"sjors","type":"human"},"comment":{"id":"c2","reply_to":"c1","body":"A reply."}}"#;

/// Everything a reader of this log is told: parse diagnostics, then the fold's.
fn read(lines: &[&str]) -> Vec<Diagnostic> {
    let (events, mut diagnostics) = parse_log(&lines.join("\n"));
    diagnostics.extend(fold(&events).diagnostics);
    diagnostics
}

pub fn invalid_json() -> Vec<Diagnostic> {
    read(&[DIFF, r#"{"eid":"e2","type":"comment""#])
}

pub fn eid_reused() -> Vec<Diagnostic> {
    read(&[
        DIFF,
        ROOT_C1,
        r#"{"eid":"e2","type":"comment","at":"2026-12-18T10:01:00+01:00","actor":{"name":"sjors","type":"human"},"comment":{"id":"c1","body":"Another text under the same eid."}}"#,
    ])
}

pub fn target_never_appeared() -> Vec<Diagnostic> {
    read(&[
        DIFF,
        r#"{"eid":"e2","type":"status","at":"2026-12-18T10:01:00+01:00","actor":{"name":"sjors","type":"human"},"comment":"c9","status":"resolved"}"#,
    ])
}

pub fn status_on_reply() -> Vec<Diagnostic> {
    read(&[
        DIFF,
        ROOT_C1,
        REPLY_C2,
        r#"{"eid":"e4","type":"status","at":"2026-12-18T10:03:00+01:00","actor":{"name":"sjors","type":"human"},"comment":"c2","status":"resolved"}"#,
    ])
}

pub fn anchor_on_reply() -> Vec<Diagnostic> {
    read(&[
        DIFF,
        ROOT_C1,
        REPLY_C2,
        r#"{"eid":"e4","type":"anchor","at":"2026-12-18T10:03:00+01:00","actor":{"name":"sjors","type":"human"},"comment":"c2","anchor":{"path":"src/main/kotlin/PriceService.kt","side":"RIGHT","line":44}}"#,
    ])
}

pub fn by_not_actor() -> Vec<Diagnostic> {
    read(&[
        DIFF,
        r#"{"eid":"e2","type":"tag","at":"2026-12-18T10:01:00+01:00","actor":{"name":"sjors","type":"human"},"target":"diff","tag":{"id":"risk","by":"anna","value":0.2}}"#,
    ])
}

pub fn event_schema() -> Vec<Diagnostic> {
    orf::validate_event_schema(&serde_json::json!({
        "eid": "e1",
        "at": "yesterday",
        "actor": { "name": "a", "type": "human" },
        "type": "diff",
        "diff": {}
    }))
}
