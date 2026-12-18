//! Locked append of one event to a log, enforcing the writer rules and close policy.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::event::{parse_log, same_json};
use crate::fold::{FoldOptions, State, fold_state};
use crate::refstore::RefError;
use crate::rule::{Diagnostic, Rule, Severity};
use crate::schema::validate_event_schema;
use crate::view::validate_view;

/// What a successful append did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appended {
    /// The event was written.
    Written,
    /// An equal event with the same `eid` was already in the log; nothing was written.
    AlreadyPresent,
}

/// Why [`append`] did not write.
#[derive(Debug)]
pub enum AppendError {
    /// The log could not be opened, locked, read or written.
    Io(io::Error),
    /// The writer rules refuse the event, or the existing log is not valid.
    Refused(Vec<Diagnostic>),
    /// The log under a git ref could not be read or moved.
    Ref(RefError),
}

impl fmt::Display for AppendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppendError::Io(error) => write!(f, "{error}"),
            AppendError::Refused(diagnostics) => {
                let lines: Vec<String> = diagnostics.iter().map(ToString::to_string).collect();
                write!(f, "{}", lines.join("\n"))
            }
            AppendError::Ref(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for AppendError {}

impl From<RefError> for AppendError {
    fn from(error: RefError) -> Self {
        AppendError::Ref(error)
    }
}

impl From<io::Error> for AppendError {
    fn from(error: io::Error) -> Self {
        AppendError::Io(error)
    }
}

/// Whether `event` may be appended to a log holding `existing`, without any I/O.
///
/// Refuses with the diagnostics of the first rule that fails: the existing log must fold
/// without errors; the event must match the event schema; a reused `eid` must carry the same
/// event (then [`Appended::AlreadyPresent`]); a `define_tag` may not redefine a tag; an agent
/// may not close a blocking thread it didn't author; the target must already be in the log;
/// and the log plus the event must fold without errors. Both folds are the normal fold, with
/// deferral; only the candidate itself is applied strictly, so its target must be in the log
/// but may carry a later `at`. A log with no `diff` event yet is validated as the view it will
/// have, so an event that would make that view invalid is refused now rather than blocking
/// the first `diff` later. Warnings never refuse.
pub fn check_append(existing: &[Value], event: &Value) -> Result<Appended, Vec<Diagnostic>> {
    let (mut state, errors) = fold_errors(existing);
    if !errors.is_empty() {
        return Err(errors);
    }

    let schema = validate_event_schema(event);
    if !schema.is_empty() {
        let at = event_at(event);
        return Err(schema
            .into_iter()
            .map(|d| Diagnostic {
                rule: Rule::EventSchema,
                at: at.clone(),
                message: format!("at {}: {}", d.at, d.message),
            })
            .collect());
    }

    let eid = event["eid"].as_str().unwrap_or_default();
    if let Some(earlier) = existing.iter().find(|e| e["eid"] == eid) {
        if same_json(earlier, event) {
            return Ok(Appended::AlreadyPresent);
        }
        return Err(vec![refusal(
            Rule::EidReused,
            event,
            format!("eid {eid} already belongs to a different event in the log"),
        )]);
    }

    if let Some(definition) = state.conflicting_definition(event) {
        let id = definition["id"].as_str().unwrap_or_default();
        return Err(vec![refusal(
            Rule::TagRedefined,
            event,
            format!("tag {id} is already defined differently; reuse that definition"),
        )]);
    }
    if let Some(refused) = close_not_allowed(&state, event) {
        return Err(vec![refused]);
    }
    let applied: Vec<Diagnostic> = state
        .apply(event, false)
        .into_iter()
        .filter(is_error)
        .collect();
    if !applied.is_empty() {
        return Err(applied);
    }

    let mut events = existing.to_vec();
    events.push(event.clone());
    let (_, errors) = fold_errors(&events);
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(Appended::Written)
}

/// Append `event` to the log file under an exclusive lock, or refuse.
///
/// The file is created when missing; its directory must exist. Reading, checking
/// ([`check_append`]) and writing all happen under the lock, so concurrent writers never
/// interleave or judge a stale log. The event is written as one compact line in one write,
/// keeping its key order, after a newline if the file doesn't end with one.
pub fn append(log: &Path, event: &Value) -> Result<Appended, AppendError> {
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(log)?;
    file.lock()?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;

    let (existing, parse_errors) = parse_log(&text);
    if !parse_errors.is_empty() {
        return Err(AppendError::Refused(parse_errors));
    }
    let appended = check_append(&existing, event).map_err(AppendError::Refused)?;
    if appended == Appended::Written {
        write_line(&mut file, &text, event)?;
    }
    Ok(appended)
}

fn write_line(file: &mut File, text: &str, event: &Value) -> io::Result<()> {
    file.write_all(with_line(text, event)?.as_bytes())?;
    file.flush()?;
    file.sync_all()
}

/// What to add to a log holding `text` to append `event`: one compact line in its key order,
/// after a newline if the log doesn't end with one.
pub(crate) fn with_line(text: &str, event: &Value) -> io::Result<String> {
    let mut line = String::new();
    if !text.is_empty() && !text.ends_with('\n') {
        line.push('\n');
    }
    line.push_str(&serde_json::to_string(event)?);
    line.push('\n');
    Ok(line)
}

/// The normal fold (with deferral) and its errors; warnings are dropped.
fn fold_errors(events: &[Value]) -> (State, Vec<Diagnostic>) {
    let (state, mut diagnostics) = fold_state(events, FoldOptions::default());
    let view = state.view().or_else(|| {
        // No `diff` yet: validate the partial view anyway, on a copy given a stand-in diff that
        // is never written, returned or reported, so a duplicate id can't wait for the first diff.
        let mut partial = state.clone();
        partial.apply(&stand_in_diff(), false);
        partial.view()
    });
    if let Some(view) = view {
        diagnostics.extend(validate_view(&view));
    }
    diagnostics.retain(is_error);
    (state, diagnostics)
}

fn stand_in_diff() -> Value {
    json!({
        "type": "diff",
        "at": "1970-01-01T00:00:00Z",
        "actor": { "name": "orf", "type": "agent" },
        "diff": { "base": "-", "head": "-" }
    })
}

/// ORF's close-thread policy as the profile adopts it: on a blocking thread, an agent other
/// than the root's author may not set `resolved` or `wontfix`.
fn close_not_allowed(state: &State, event: &Value) -> Option<Diagnostic> {
    if event["type"] != "status"
        || !matches!(event["status"].as_str(), Some("resolved" | "wontfix"))
    {
        return None;
    }
    let id = event["comment"].as_str()?;
    let root = state.comment(id)?;
    let is_root = root.get("reply_to").is_none_or(Value::is_null);
    if !is_root || root["blocking"] != true {
        return None;
    }
    let actor = &event["actor"];
    let author = root["author"]["name"].as_str()?;
    let name = actor["name"].as_str()?;
    if actor["type"] != "agent" || name == author {
        return None;
    }
    Some(refusal(
        Rule::CloseNotAllowed,
        event,
        format!(
            "agent {name} may not set {} on blocking thread {id}, which {author} wrote; only its author or a human may close it",
            event["status"].as_str().unwrap_or_default()
        ),
    ))
}

fn is_error(diagnostic: &Diagnostic) -> bool {
    diagnostic.severity() == Severity::Error
}

fn event_at(event: &Value) -> String {
    match event.get("eid").and_then(Value::as_str) {
        Some(eid) => format!("event {eid}"),
        None => "the event".into(),
    }
}

fn refusal(rule: Rule, event: &Value, message: String) -> Diagnostic {
    Diagnostic {
        rule,
        at: event_at(event),
        message,
    }
}
