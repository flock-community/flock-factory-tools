//! Log parsing and event instants.

use std::cmp::Ordering;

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
///
/// The log is bytes, so that a line that is not UTF-8 costs only itself.
pub fn parse_log<L: AsRef<[u8]> + ?Sized>(log: &L) -> (Vec<Value>, Vec<Diagnostic>) {
    let mut events = Vec::new();
    let mut diagnostics = Vec::new();
    for (index, line) in log.as_ref().split(|byte| *byte == b'\n').enumerate() {
        if line.iter().all(|byte| b" \t\r".contains(byte)) {
            continue;
        }
        let at = format!("line {}", index + 1);
        let read = std::str::from_utf8(line).map_err(|error| error.to_string());
        let event = match read.and_then(parse_event) {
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

/// How many objects and arrays deep a log line may be nested, its own object included, so that
/// every implementation reads the same lines.
pub const MAX_EVENT_LEVELS: usize = 64;

/// The same for a view, where a fold puts what an event holds up to three levels deeper: a tag on
/// a comment goes from `event.tag` to `view.comments[].tags[]`.
pub const MAX_VIEW_LEVELS: usize = MAX_EVENT_LEVELS + 3;

/// Read one event as a log line must be: JSON, no number whose literal exponent is above
/// [`MAX_EXPONENT`] or below its negative, and at most [`MAX_EVENT_LEVELS`] deep.
pub fn parse_event(text: &str) -> Result<Value, String> {
    let value = serde_json::from_str::<Value>(text).map_err(|error| {
        // serde_json counts lines inside the text it was given; for one line that is "line 1".
        let text = error.to_string();
        let reason = text.split(" at line ").next().unwrap_or(&text).to_string();
        format!("{reason} at column {}", error.column())
    })?;
    match beyond_limits(text) {
        Some(reason) => Err(reason),
        None => Ok(value),
    }
}

pub(crate) fn too_deep(max: usize) -> String {
    format!("it is nested more than {max} levels deep")
}

/// How many objects and arrays deep a value is nested, itself included.
pub(crate) fn levels(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(levels).max().unwrap_or(0),
        Value::Object(map) => 1 + map.values().map(levels).max().unwrap_or(0),
        _ => 0,
    }
}

/// Why a line of valid JSON is beyond the limits of the format. Read from the text and not the
/// value: of a key that is there twice the value holds only the last, and the limits are the
/// line's.
fn beyond_limits(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let (mut at, mut depth) = (0, 0);
    while let Some(byte) = bytes.get(at) {
        match byte {
            b'"' => {
                at += 1;
                while bytes.get(at).is_some_and(|byte| *byte != b'"') {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
            }
            b'{' | b'[' => {
                depth += 1;
                if depth > MAX_EVENT_LEVELS {
                    return Some(too_deep(MAX_EVENT_LEVELS));
                }
            }
            b'}' | b']' => depth -= 1,
            b'-' | b'0'..=b'9' => {
                let end = bytes[at..]
                    .iter()
                    .position(|byte| {
                        !matches!(byte, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E')
                    })
                    .map_or(bytes.len(), |length| at + length);
                let literal = &text[at..end];
                if exponent(literal).is_none_or(|e| e.unsigned_abs() > MAX_EXPONENT) {
                    return Some(format!(
                        "the number {literal} has an exponent beyond {MAX_EXPONENT}"
                    ));
                }
                at = end;
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    None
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
/// [`parse_event`] keeps out of every log and view.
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
    // A log line this deep was not read; an event built in memory must not become one.
    if levels(event) > MAX_EVENT_LEVELS {
        return vec![Diagnostic {
            rule: Rule::InvalidJson,
            at: at.to_string(),
            message: format!("{eid}: {}", too_deep(MAX_EVENT_LEVELS)),
        }];
    }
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

/// A point in time that keeps every digit of its second's fraction: events are ordered by all of
/// them, and `time` holds nine.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instant {
    /// Since the epoch, in UTC.
    seconds: i64,
    /// The digits after the point without trailing zeros, which compare as text as their numbers do.
    fraction: String,
}

/// Read an RFC 3339 time as an instant, so offsets compare correctly.
pub fn instant(at: &str) -> Option<Instant> {
    let seconds = OffsetDateTime::parse(at, &Rfc3339).ok()?.unix_timestamp();
    let digits = at.split_once('.').map_or("", |(_, rest)| rest);
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    Some(Instant {
        seconds,
        fraction: digits[..end].trim_end_matches('0').to_string(),
    })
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

/// How two numbers compare: exactly too, as `f64` calls a band from 0.3 to
/// 0.30000000000000000001 empty and has no line above 2^64.
pub(crate) fn compare_numbers(a: &Number, b: &Number) -> Option<Ordering> {
    let (a, b) = (one_form(&a.to_string())?, one_form(&b.to_string())?);
    let (a_below, b_below) = (a.starts_with('-'), b.starts_with('-'));
    let size = |number: &str| {
        let number = number.trim_start_matches('-');
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        (whole.len(), whole.to_string(), fraction.to_string())
    };
    Some(match (a_below, b_below) {
        (false, true) => Ordering::Greater,
        (true, false) => Ordering::Less,
        (false, false) => size(&a).cmp(&size(&b)),
        (true, true) => size(&b).cmp(&size(&a)),
    })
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
        assert!(parse_event(r#"{"x":1e308,"y":[-1E-308]}"#).is_ok());
        let error = parse_event(r#"{"x":[{"y":1e309}]}"#).unwrap_err();
        assert!(error.contains("309"), "{error}");
        assert!(parse_event(r#"{"x":2E-309}"#).is_err());
        assert!(parse_event("{").is_err());
    }

    #[test]
    fn a_limit_is_the_lines_also_where_a_second_key_hides_it() {
        assert!(parse_event(r#"{"x":1e309,"x":1}"#).is_err());
        let deep = format!("{}{}", "[".repeat(64), "]".repeat(64));
        assert!(parse_event(&format!(r#"{{"x":{deep},"x":1}}"#)).is_err());
        // Neither is there inside a string.
        let text = format!(r#"{{"x":"\\\"1e309 {deep}\\","y":1}}"#);
        assert!(parse_event(&text).is_ok(), "{text}");
    }

    #[test]
    fn numbers_compare_exactly() {
        let number = |text: &str| serde_json::from_str::<Number>(text).unwrap();
        for (a, b, order) in [
            ("0.3", "0.30000000000000000001", Ordering::Less),
            ("18446744073709551616", "3", Ordering::Greater),
            ("10", "9.99", Ordering::Greater),
            ("0.09", "0.1", Ordering::Less),
            ("-0", "0.0", Ordering::Equal),
            ("-1.5", "-1.25", Ordering::Less),
            ("-10", "-9", Ordering::Less),
            ("-1", "0", Ordering::Less),
            ("1e2", "100.0", Ordering::Equal),
        ] {
            assert_eq!(
                compare_numbers(&number(a), &number(b)),
                Some(order),
                "{a} {b}"
            );
        }
    }

    #[test]
    fn an_event_nested_more_than_64_levels_is_not_read_nor_written() {
        let nested = |levels: usize| {
            let inside = levels - 1;
            format!(r#"{{"x":{}{}}}"#, "[".repeat(inside), "]".repeat(inside))
        };
        assert!(parse_event(&nested(64)).is_ok());
        let error = parse_event(&nested(65)).unwrap_err();
        assert!(error.contains("64 levels"), "{error}");
        assert!(parse_event(&nested(20_000)).is_err());

        let built: Value = serde_json::from_str(&nested(65)).unwrap();
        let found = check_event(&built, "the event");
        assert_eq!(found[0].rule, Rule::InvalidJson);
    }

    #[test]
    fn instants_compare_by_every_digit_and_across_offsets() {
        let at = |text: &str| instant(text).unwrap();
        assert!(at("2026-12-18T10:00:00.1Z") < at("2026-12-18T10:00:00.10000000001Z"));
        assert!(at("2026-12-18T10:00:00.09Z") < at("2026-12-18T10:00:00.1Z"));
        assert!(at("2026-12-18T10:00:00.99999999999Z") < at("2026-12-18T10:00:01Z"));
        assert_eq!(
            at("2026-12-18T10:00:00.100Z"),
            at("2026-12-18T11:00:00.1+01:00")
        );
        assert_eq!(
            at("2026-12-18T10:00:00.0Z"),
            at("2026-12-18T10:00:00-00:00")
        );
        assert!(at("1969-12-31T23:59:58.9Z") < at("1969-12-31T23:59:59.1Z"));
        assert_eq!(instant("yesterday"), None);
    }
}
