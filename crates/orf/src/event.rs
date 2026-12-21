//! Log parsing and event instants.

use serde_json::{Number, Value};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::rule::{Diagnostic, Rule};
use crate::schema::validate_event_schema;

/// Parse a JSONL log: blank lines are skipped; yields `InvalidJson`, `EventSchema` and
/// `ByNotActor` diagnostics, the findings that keep an event out of the fold.
///
/// Only the events that are valid on their own are returned, in source order.
/// Diagnostics carry `line <n>` (1-based, blank lines counted) in `at`.
pub fn parse_log(text: &str) -> (Vec<Value>, Vec<Diagnostic>) {
    let mut events = Vec::new();
    let mut diagnostics = Vec::new();
    for (index, line) in text.lines().enumerate() {
        // The spec skips only spaces and tabs; `lines` already took the `\r` of a CRLF.
        if line.trim_matches([' ', '\t', '\r']).is_empty() {
            continue;
        }
        let at = format!("line {}", index + 1);
        let event = match parse_json(line) {
            Ok(event) => event,
            Err(reason) => {
                diagnostics.push(Diagnostic {
                    rule: Rule::InvalidJson,
                    at,
                    message: format!("the line is not JSON: {reason}"),
                });
                continue;
            }
        };
        let found = check_event(&event, &at);
        if found.is_empty() {
            events.push(event);
        } else {
            diagnostics.extend(found);
        }
    }
    (events, diagnostics)
}

/// The most a number's literal exponent may be, either way, so that a short line cannot ask
/// for a long view.
pub const MAX_EXPONENT: u64 = 308;

/// Read one JSON value as a log line or a view file must be: JSON, and no number whose literal
/// exponent is above [`MAX_EXPONENT`] or below its negative.
pub fn parse_json(text: &str) -> Result<Value, String> {
    let value = serde_json::from_str::<Value>(text).map_err(|error| {
        // serde_json counts lines inside the text it was given; for one line that is "line 1".
        let text = error.to_string();
        let reason = text.split(" at line ").next().unwrap_or(&text).to_string();
        format!("{reason} at column {}", error.column())
    })?;
    match too_long(&value) {
        Some(literal) => Err(format!(
            "the number {literal} has an exponent beyond {MAX_EXPONENT}"
        )),
        None => Ok(value),
    }
}

/// The first number whose literal exponent is out of range.
fn too_long(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => {
            let literal = number.to_string();
            let fits = exponent(&literal).is_some_and(|e| e.unsigned_abs() <= MAX_EXPONENT);
            (!fits).then_some(literal)
        }
        Value::Array(items) => items.iter().find_map(too_long),
        Value::Object(map) => map.values().find_map(too_long),
        _ => None,
    }
}

/// A literal's exponent, `0` without one; `None` when it does not fit an `i64`.
fn exponent(literal: &str) -> Option<i64> {
    match literal.find(['e', 'E']) {
        Some(at) => literal[at + 1..].parse().ok(),
        None => Some(0),
    }
}

/// A number in the view's one form, made from the text of its literal without a floating-point
/// step: `-` below zero, the whole digits without leading zeros (`0` when none), `.` and the
/// fraction without trailing zeros only when it is not zero, no exponent; zero is `0`.
///
/// `None` when the literal is not a JSON number or its exponent is out of range, which
/// [`parse_json`] keeps out of every log and view.
pub fn one_form(literal: &str) -> Option<String> {
    let (negative, rest) = match literal.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, literal),
    };
    let shift = exponent(rest).filter(|e| e.unsigned_abs() <= MAX_EXPONENT)?;
    let mantissa = rest.split(['e', 'E']).next().unwrap_or_default();
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty()
        || !format!("{whole}{fraction}")
            .bytes()
            .all(|d| d.is_ascii_digit())
    {
        return None;
    }
    let mut digits = format!("{whole}{fraction}");
    // Where the point goes in `digits`, after the exponent moved it.
    let mut point = i64::try_from(whole.len()).ok()? + shift;
    if point <= 0 {
        digits.insert_str(0, &"0".repeat(usize::try_from(1 - point).ok()?));
        point = 1;
    }
    let point = usize::try_from(point).ok()?;
    if point > digits.len() {
        digits.push_str(&"0".repeat(point - digits.len()));
    }
    let whole = match digits[..point].trim_start_matches('0') {
        "" => "0",
        whole => whole,
    };
    let fraction = digits[point..].trim_end_matches('0');
    if whole == "0" && fraction.is_empty() {
        return Some("0".to_string());
    }
    let sign = if negative { "-" } else { "" };
    let point = if fraction.is_empty() { "" } else { "." };
    Some(format!("{sign}{whole}{point}{fraction}"))
}

/// Whether an event is valid on its own: an object that matches the event schema, with a time
/// that is an instant, whose tags are by its actor. Empty when it is.
///
/// The schema is reported once per event, with every violation in the message; `ByNotActor`
/// once per tag, and once for an `untag`.
pub fn check_event(event: &Value, at: &str) -> Vec<Diagnostic> {
    let eid = match event.get("eid").and_then(Value::as_str) {
        Some(eid) => format!("event {eid}"),
        None => "the event".to_string(),
    };
    let schema = |message: String| {
        vec![Diagnostic {
            rule: Rule::EventSchema,
            at: at.to_string(),
            message: format!("{eid}: {message}"),
        }]
    };
    if !event.is_object() {
        return schema("the line is JSON but not an object, so it is not an event".into());
    }
    let violations = validate_event_schema(event);
    if !violations.is_empty() {
        let each: Vec<String> = violations
            .iter()
            .map(|violation| format!("at {}: {}", violation.at, violation.message))
            .collect();
        return schema(each.join("; "));
    }
    if event["at"].as_str().and_then(instant).is_none() {
        return schema("`at` is not an RFC 3339 instant".into());
    }
    let actor = actor_id(&event["actor"]);
    let name = event["actor"]["name"].as_str().unwrap_or_default();
    let by_not_actor = |by: &str| Diagnostic {
        rule: Rule::ByNotActor,
        at: at.to_string(),
        message: format!("{eid}: the tag by `{by}` is not by its actor `{actor}`"),
    };
    let kind = event["type"].as_str().unwrap_or_default();
    let tags: Vec<&Value> = match kind {
        "tag" => vec![&event["tag"]],
        "comment" | "review" => event[kind]["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .collect(),
        "untag" => {
            // An actor removes its own tags, those of its earlier versions included.
            let by = event["tag"]["by"].as_str().unwrap_or_default();
            let own = by.split_once('@').map_or(by, |(name, _)| name) == name;
            return if own {
                Vec::new()
            } else {
                vec![by_not_actor(by)]
            };
        }
        _ => Vec::new(),
    };
    tags.into_iter()
        .map(|tag| tag["by"].as_str().unwrap_or_default())
        .filter(|by| *by != actor)
        .map(by_not_actor)
        .collect()
}

/// An actor's id: its `name`, or `name@version` when it has a version.
pub fn actor_id(actor: &Value) -> String {
    let name = actor["name"].as_str().unwrap_or_default();
    match actor["version"].as_str() {
        Some(version) => format!("{name}@{version}"),
        None => name.to_string(),
    }
}

/// Parse an RFC 3339 timestamp as an instant, so offsets compare correctly.
pub fn instant(at: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(at, &Rfc3339).ok()
}

/// Whether two JSON values are equal: key order doesn't count and numbers compare by value,
/// exactly, so `0.5` and `0.50` are one number and a copy that went through another serialiser
/// is still the same event.
pub fn same_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => same_number(a, b),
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

/// Two numbers are equal when their one forms are: exactly, not as floating-point numbers.
pub(crate) fn same_number(a: &Number, b: &Number) -> bool {
    let (a, b) = (a.to_string(), b.to_string());
    match (one_form(&a), one_form(&b)) {
        (Some(a), Some(b)) => a == b,
        _ => a == b,
    }
}

/// A number written as JSON, as (negative, significant digits, exponent) with no leading or
/// trailing zeros in the digits, so every spelling of one value gives the same triple.
/// Decimal, not `f64`: two literals that round to one float are still two numbers.
fn decimal(literal: &str) -> Option<(bool, String, i64)> {
    let (negative, rest) = match literal.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, literal),
    };
    let (mantissa, exponent) = match rest.find(['e', 'E']) {
        Some(at) => (&rest[..at], rest[at + 1..].parse::<i64>().ok()?),
        None => (rest, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    if digits.is_empty() || !digits.bytes().all(|d| d.is_ascii_digit()) {
        return None;
    }
    let mut exponent = exponent.checked_sub(i64::try_from(fraction.len()).ok()?)?;
    let digits = digits.trim_start_matches('0');
    let significant = digits.trim_end_matches('0');
    if significant.is_empty() {
        return Some((false, String::new(), 0));
    }
    exponent = exponent.checked_add(i64::try_from(digits.len() - significant.len()).ok()?)?;
    Some((negative, significant.to_string(), exponent))
}

/// A whole number that is not negative, however it is written: `3`, `3.0` and `0.3e1` are 3.
/// The schema calls each an integer, so a line number may be spelled any of these ways.
pub fn whole_number(value: &Value) -> Option<u64> {
    let Value::Number(number) = value else {
        return None;
    };
    let (negative, digits, exponent) = decimal(&number.to_string())?;
    if digits.is_empty() {
        return Some(0);
    }
    if negative || exponent < 0 {
        return None;
    }
    let zeros = usize::try_from(exponent).ok()?;
    format!("{digits}{}", "0".repeat(zeros.min(20)))
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_of_a_number_has_one_form() {
        for (literal, form) in [
            ("2.50", "2.5"),
            ("1.0", "1"),
            ("1e2", "100"),
            ("1E-1", "0.1"),
            ("0.10e1", "1"),
            ("-0.0", "0"),
            ("0E5", "0"),
            ("-1.5E-3", "-0.0015"),
            ("5e+1", "50"),
            ("007", "7"),
            ("1234567890123456789.05E1", "12345678901234567890.5"),
            ("100000000000000000001e-20", "1.00000000000000000001"),
            ("1e-308", &format!("0.{}1", "0".repeat(307))),
        ] {
            assert_eq!(one_form(literal).as_deref(), Some(form), "{literal}");
        }
        for not in ["1e309", "1e-309", "abc", "", "-", "1.2.3"] {
            assert_eq!(one_form(not), None, "{not}");
        }
    }

    #[test]
    fn an_exponent_beyond_308_is_not_read() {
        assert!(parse_json(r#"{"x":1e308,"y":[-1E-308]}"#).is_ok());
        let error = parse_json(r#"{"x":[{"y":1e309}]}"#).unwrap_err();
        assert!(error.contains("309"), "{error}");
        assert!(parse_json(r#"{"x":2E-309}"#).is_err());
        assert!(parse_json("{").is_err());
    }
}
