//! The vendored schemas accept the spec examples and reject what the spec fixes forbid.

use std::fs;
use std::path::{Path, PathBuf};

use orf::{Rule, validate_event_schema, validate_view_schema};
use serde_json::{Value, json};

const NAMES: [&str; 4] = ["minimal", "full", "rework", "graded"];

fn vendored() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("spec/open-review-format")
}

fn render(diagnostics: &[orf::Diagnostic]) -> Vec<String> {
    diagnostics.iter().map(ToString::to_string).collect()
}

fn event(extra: Value) -> Value {
    let mut base = json!({
        "eid": "e1",
        "at": "2026-12-18T10:00:00+01:00",
        "actor": { "name": "sjors", "type": "human" }
    });
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    base
}

#[test]
fn example_views_pass_the_view_schema() {
    for name in NAMES {
        let text =
            fs::read_to_string(vendored().join(format!("examples/{name}.review.json"))).unwrap();
        let view: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            render(&validate_view_schema(&view)),
            Vec::<String>::new(),
            "{name}"
        );
    }
}

#[test]
fn example_log_lines_pass_the_event_schema() {
    for name in NAMES {
        let text =
            fs::read_to_string(vendored().join(format!("examples/{name}.review.jsonl"))).unwrap();
        for (i, line) in text.lines().enumerate() {
            let event: Value = serde_json::from_str(line).unwrap();
            assert_eq!(
                render(&validate_event_schema(&event)),
                Vec::<String>::new(),
                "{name} line {}",
                i + 1
            );
        }
    }
}

#[test]
fn schema_failures_carry_rule_location_and_keyword() {
    let bad = event(json!({ "type": "diff", "diff": {} }));
    let mut bad = bad;
    bad["at"] = json!("yesterday");
    let found = validate_event_schema(&bad);
    assert!(!found.is_empty(), "format assertion must be on");
    assert!(found.iter().all(|d| d.rule == Rule::EventSchema));
    assert!(
        found
            .iter()
            .any(|d| d.at == "/at" && d.message.contains("format")),
        "{found:?}"
    );
}

#[test]
fn root_failure_is_shown_as_slash() {
    let found = validate_view_schema(&json!([]));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].at, "/");
    assert_eq!(found[0].rule, Rule::ViewSchema);
}

fn status_event() -> Value {
    event(json!({ "type": "status", "comment": "c1", "status": "resolved" }))
}

#[test]
fn status_event_baseline_is_valid() {
    assert_eq!(
        render(&validate_event_schema(&status_event())),
        Vec::<String>::new()
    );
}

#[test]
fn unknown_envelope_field_fails_but_x_field_passes() {
    let mut typo = status_event();
    typo["typo"] = json!(1);
    assert!(!validate_event_schema(&typo).is_empty());
    let mut ext = status_event();
    ext["x_tool"] = json!(1);
    assert_eq!(render(&validate_event_schema(&ext)), Vec::<String>::new());
}

#[test]
fn status_event_with_stray_diff_payload_fails() {
    let mut e = status_event();
    e["diff"] = json!({ "base": "main", "head": "x" });
    assert!(!validate_event_schema(&e).is_empty());
}

fn anchor(payload: Value) -> Value {
    event(json!({ "type": "anchor", "comment": "c1", "anchor": payload }))
}

#[test]
fn anchor_payload_accepts_x_fields() {
    let a = anchor(json!({ "path": "a.kt", "side": "RIGHT", "line": 1, "x_note": 1 }));
    assert_eq!(render(&validate_event_schema(&a)), Vec::<String>::new());
}

#[test]
fn anchor_without_path_and_side_fails() {
    assert!(!validate_event_schema(&anchor(json!({ "line": 1 }))).is_empty());
}

#[test]
fn comment_with_line_but_no_path_fails() {
    let c = event(json!({
        "type": "comment",
        "comment": { "id": "c1", "kind": "nitpick", "body": "b", "line": 3, "side": "RIGHT" }
    }));
    assert!(!validate_event_schema(&c).is_empty());
}

/// Numbers keep their text through parsing (serde_json's `arbitrary_precision`); the schema
/// must still judge them by value.
#[test]
fn numbers_kept_as_written_are_still_judged_by_value() {
    let tag = |value: &str| -> Value {
        let text = format!(
            r#"{{"eid":"e1","type":"tag","at":"2026-12-18T10:00:00+01:00","actor":{{"name":"sjors","type":"human"}},"target":"diff","tag":{{"id":"risk","by":"sjors","value":{value}}}}}"#
        );
        serde_json::from_str(&text).unwrap()
    };
    for ok in ["0", "0.50", "1", "1.0", "0e0", "5e-1", "-0.0"] {
        assert_eq!(
            render(&validate_event_schema(&tag(ok))),
            Vec::<String>::new(),
            "{ok}"
        );
    }
    for bad in ["1.50", "-0.1", "1.0000000001", "2e0"] {
        assert!(!validate_event_schema(&tag(bad)).is_empty(), "{bad}");
    }
    let line = |line: &str| -> Value {
        let text = format!(
            r#"{{"eid":"e1","type":"anchor","at":"2026-12-18T10:00:00+01:00","actor":{{"name":"sjors","type":"human"}},"comment":"c1","anchor":{{"path":"a.kt","side":"RIGHT","line":{line}}}}}"#
        );
        serde_json::from_str(&text).unwrap()
    };
    for ok in ["3", "3.0", "1"] {
        assert_eq!(
            render(&validate_event_schema(&line(ok))),
            Vec::<String>::new(),
            "{ok}"
        );
    }
    for bad in ["3.5", "0", "-1", "\"3\""] {
        assert!(!validate_event_schema(&line(bad)).is_empty(), "{bad}");
    }
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files_under(&path));
        } else {
            out.push(path);
        }
    }
    out.sort();
    out
}

#[test]
fn vendored_copy_matches_the_sibling_spec_checkout() {
    let sibling = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../open-review-format");
    if !sibling.exists() {
        eprintln!(
            "note: {} not found, skipping drift check",
            sibling.display()
        );
        return;
    }
    for dir in ["schema", "examples"] {
        let theirs = files_under(&sibling.join(dir));
        let ours = files_under(&vendored().join(dir));
        let rel = |root: &Path, files: &[PathBuf]| -> Vec<PathBuf> {
            files
                .iter()
                .map(|f| f.strip_prefix(root).unwrap().to_path_buf())
                .collect()
        };
        assert_eq!(
            rel(&sibling.join(dir), &theirs),
            rel(&vendored().join(dir), &ours),
            "file lists differ in {dir}"
        );
        for (a, b) in theirs.iter().zip(&ours) {
            assert_eq!(
                fs::read(a).unwrap(),
                fs::read(b).unwrap(),
                "{} drifted",
                b.display()
            );
        }
    }
}
