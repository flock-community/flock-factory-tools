//! Rule cases for view errors and warnings.

use orf::{Diagnostic, validate_view};
use serde_json::{Value, json};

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

fn bands(bands: Value) -> Value {
    view(json!({ "definitions": { "tags": [
        { "id": "risk", "description": "d", "bands": bands }
    ] } }))
}

pub fn view_schema() -> Vec<Diagnostic> {
    validate_view(&view(json!({ "comment": [] })))
}

pub fn duplicate_review_id() -> Vec<Diagnostic> {
    validate_view(&view(
        json!({ "reviews": [review("r1", "h1"), review("r1", "h1")] }),
    ))
}

pub fn duplicate_comment_id() -> Vec<Diagnostic> {
    validate_view(&view(
        json!({ "comments": [comment("c1", json!({})), comment("c1", json!({}))] }),
    ))
}

pub fn reply_to_missing() -> Vec<Diagnostic> {
    validate_view(&view(
        json!({ "comments": [comment("c1", json!({ "reply_to": "c9" }))] }),
    ))
}

pub fn review_id_missing() -> Vec<Diagnostic> {
    validate_view(&view(
        json!({ "comments": [comment("c1", json!({ "review_id": "r9" }))] }),
    ))
}

pub fn reply_to_cycle() -> Vec<Diagnostic> {
    validate_view(&view(json!({ "comments": [
        comment("c1", json!({ "reply_to": "c2" })),
        comment("c2", json!({ "reply_to": "c1" }))
    ] })))
}

pub fn root_only_field_on_reply() -> Vec<Diagnostic> {
    validate_view(&view(json!({ "comments": [
        comment("c1", json!({})),
        comment("c2", json!({ "reply_to": "c1", "blocking": true }))
    ] })))
}

pub fn thread_field_on_annotation() -> Vec<Diagnostic> {
    validate_view(&view(json!({ "comments": [
        comment("c1", json!({ "body": "", "status": "resolved" }))
    ] })))
}

pub fn reply_to_annotation() -> Vec<Diagnostic> {
    validate_view(&view(json!({ "comments": [
        comment("c1", json!({ "body": "" })),
        comment("c2", json!({ "reply_to": "c1" }))
    ] })))
}

pub fn start_line_after_line() -> Vec<Diagnostic> {
    validate_view(&view(json!({ "comments": [comment("c1", json!({
        "path": "a.kt", "side": "RIGHT", "line": 3, "start_side": "RIGHT", "start_line": 5
    }))] })))
}

pub fn suggestion_without_line() -> Vec<Diagnostic> {
    validate_view(&view(json!({ "comments": [
        comment("c1", json!({ "path": "a.kt" })),
        comment("c2", json!({ "reply_to": "c1", "suggestion": "x" }))
    ] })))
}

pub fn tag_defined_twice() -> Vec<Diagnostic> {
    validate_view(&view(json!({ "definitions": { "tags": [
        { "id": "risk", "description": "d" },
        { "id": "risk", "description": "d" }
    ] } })))
}

pub fn band_min_not_below_max() -> Vec<Diagnostic> {
    validate_view(&bands(json!([{ "min": 0.5, "max": 0.5, "meaning": "m" }])))
}

pub fn bands_unsorted() -> Vec<Diagnostic> {
    validate_view(&bands(json!([
        { "min": 0.5, "max": 1.0, "meaning": "m" },
        { "min": 0.0, "max": 0.5, "meaning": "m" }
    ])))
}

pub fn bands_overlap() -> Vec<Diagnostic> {
    validate_view(&bands(json!([
        { "min": 0.0, "max": 0.6, "meaning": "m" },
        { "min": 0.5, "max": 1.0, "meaning": "m" }
    ])))
}

pub fn tag_applied_twice() -> Vec<Diagnostic> {
    validate_view(&view(json!({
        "definitions": { "tags": [{ "id": "risk", "description": "d" }] },
        "tags": [{ "id": "risk", "by": "sjors" }, { "id": "risk", "by": "sjors" }]
    })))
}

pub fn stale_review() -> Vec<Diagnostic> {
    validate_view(&view(json!({ "reviews": [review("r1", "h0")] })))
}

pub fn wontfix_without_reason() -> Vec<Diagnostic> {
    validate_view(&view(
        json!({ "comments": [comment("c1", json!({ "status": "wontfix" }))] }),
    ))
}

pub fn band_gap() -> Vec<Diagnostic> {
    validate_view(&bands(json!([
        { "min": 0.0, "max": 0.4, "meaning": "m" },
        { "min": 0.5, "max": 1.0, "meaning": "m" }
    ])))
}

pub fn tag_undefined() -> Vec<Diagnostic> {
    validate_view(&view(json!({ "tags": [{ "id": "risk", "by": "sjors" }] })))
}

pub fn tag_not_namespaced_or_core() -> Vec<Diagnostic> {
    validate_view(&view(json!({
        "definitions": { "tags": [{ "id": "speed", "description": "d" }] },
        "tags": [{ "id": "speed", "by": "sjors" }]
    })))
}
