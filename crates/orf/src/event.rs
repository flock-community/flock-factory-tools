//! Log parsing and event instants.

use serde_json::{Number, Value};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::rule::{Diagnostic, Rule};
use crate::schema::validate_event_schema;

/// Parse a JSONL log: blank lines are skipped; yields `InvalidJson` and `EventSchema` diagnostics.
///
/// Only events that are JSON objects and match the event schema are returned, in source order.
/// Diagnostics carry `line <n>` (1-based, blank lines counted) in `at`.
pub fn parse_log(text: &str) -> (Vec<Value>, Vec<Diagnostic>) {
    let mut events = Vec::new();
    let mut diagnostics = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let at = format!("line {}", index + 1);
        let event = match serde_json::from_str::<Value>(line) {
            Ok(event @ Value::Object(_)) => event,
            Ok(_) => {
                diagnostics.push(Diagnostic {
                    rule: Rule::InvalidJson,
                    at,
                    message: "the line is JSON but not an object, so it is not an event".into(),
                });
                continue;
            }
            Err(error) => {
                // serde_json counts lines inside the one line it was given: always "line 1".
                let text = error.to_string();
                let reason = text.split(" at line ").next().unwrap_or(&text);
                diagnostics.push(Diagnostic {
                    rule: Rule::InvalidJson,
                    at,
                    message: format!(
                        "the line is not JSON: {reason} at column {}",
                        error.column()
                    ),
                });
                continue;
            }
        };
        let violations = validate_event_schema(&event);
        if violations.is_empty() {
            events.push(event);
            continue;
        }
        let eid = match event.get("eid").and_then(Value::as_str) {
            Some(eid) => format!("event {eid}"),
            None => "the event".to_string(),
        };
        diagnostics.extend(violations.into_iter().map(|violation| Diagnostic {
            rule: Rule::EventSchema,
            at: at.clone(),
            message: format!("{eid}, at {}: {}", violation.at, violation.message),
        }));
    }
    (events, diagnostics)
}

/// Parse an RFC 3339 timestamp as an instant, so offsets compare correctly.
pub fn instant(at: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(at, &Rfc3339).ok()
}

/// Whether two JSON values are equal: key order doesn't count and numbers compare by value,
/// so a copy that went through another serialiser (`0.0` rewritten as `0`) is still the same.
pub fn same_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            // Integers compare exactly: two large ones can round to the same float.
            let integer = |n: &Number| n.is_i64() || n.is_u64();
            if integer(a) && integer(b) {
                a == b
            } else {
                a.as_f64() == b.as_f64()
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_json(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| same_json(value, other)))
        }
        _ => a == b,
    }
}
