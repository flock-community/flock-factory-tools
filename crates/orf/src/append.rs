//! Locked append of one event to a log, enforcing the writer rules and close policy.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

use serde_json::Value;

use crate::event::{check_event, parse_log, same_json};
use crate::fold::{State, fold_state};
use crate::refstore::RefError;
use crate::rule::{Diagnostic, Rule, Severity};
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
    /// The writer rules refuse the event.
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
/// The writer's five checks, in the spec's order; the first that fails refuses with its
/// diagnostics: the event is valid on its own; its eid is new (the same event again is
/// [`Appended::AlreadyPresent`]); its target is there (a `diff` first, then the comment or
/// review it names in the view of the log, whatever its `at`; an `untag` must take a tag
/// out); it doesn't close a blocking thread against the close rule; and folding the log with
/// it reports no error that folding the log alone does not. Errors the log already has never
/// refuse, and neither do warnings.
pub fn check_append(existing: &[Value], event: &Value) -> Result<Appended, Vec<Diagnostic>> {
    let at = event_at(event);
    let invalid = check_event(event, &at);
    if !invalid.is_empty() {
        return Err(invalid);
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

    let (before, old_errors) = fold_errors(existing);
    let mut events = existing.to_vec();
    events.push(event.clone());
    let (after, new_errors) = fold_errors(&events);
    if let Some(missing) = target_missing(&before, &after, event) {
        return Err(vec![refusal(Rule::TargetMissing, event, missing)]);
    }
    if let Some(refused) = close_not_allowed(&before, event) {
        return Err(vec![refused]);
    }

    // Keyed by code and event: an error the log already reported is no new one.
    let mut old: Vec<(Rule, String)> = old_errors.into_iter().map(|d| (d.rule, d.at)).collect();
    let added: Vec<Diagnostic> = new_errors
        .into_iter()
        .filter(|d| {
            match old
                .iter()
                .position(|(rule, at)| *rule == d.rule && *at == d.at)
            {
                Some(index) => {
                    old.swap_remove(index);
                    false
                }
                None => true,
            }
        })
        .collect();
    if !added.is_empty() {
        return Err(added);
    }
    Ok(Appended::Written)
}

/// Check 3: what the event names is in the view of the log, or why not.
fn target_missing(before: &State, after: &State, event: &Value) -> Option<String> {
    let kind = event["type"].as_str().unwrap_or_default();
    if kind == "diff" {
        return None;
    }
    if before.view().is_none() {
        return Some(format!(
            "the log has no diff event yet, so it cannot take a {kind} event"
        ));
    }
    let comment = |id: &str| before.comment(id).is_some();
    let review = |id: &str| before.review(id).is_some();
    let named: Vec<(&str, bool)> = match kind {
        "tag" | "untag" => {
            let target = event["target"].as_str().unwrap_or_default();
            let found = match target.split_once(':') {
                Some(("comment", id)) => comment(id),
                Some(("review", id)) => review(id),
                _ => target == "diff",
            };
            vec![(target, found)]
        }
        "status" | "anchor" | "applied" => {
            let id = event["comment"].as_str().unwrap_or_default();
            vec![(id, comment(id))]
        }
        "comment" => {
            let payload = &event["comment"];
            let mut named = Vec::new();
            if let Some(parent) = payload["reply_to"].as_str() {
                named.push((parent, comment(parent)));
            }
            if let Some(id) = payload["review_id"].as_str() {
                named.push((id, review(id)));
            }
            named
        }
        _ => Vec::new(),
    };
    if let Some((target, _)) = named.iter().find(|(_, found)| !found) {
        return Some(format!(
            "the {kind} event needs {target}, which is not in the view of the log"
        ));
    }
    let eid = event["eid"].as_str().unwrap_or_default();
    (kind == "untag" && !after.untagged(eid)).then(|| {
        format!(
            "the untag event takes out the tag {} by {}, which is not there when the log is folded with it",
            event["tag"]["id"].as_str().unwrap_or_default(),
            event["tag"]["by"].as_str().unwrap_or_default()
        )
    })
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

    // Lines no fold applies stand in nobody's way: the writer judges the events it reads.
    let (existing, _) = parse_log(&text);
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

/// The fold of a log and its errors; warnings are dropped.
fn fold_errors(events: &[Value]) -> (State, Vec<Diagnostic>) {
    let (state, mut diagnostics) = fold_state(events);
    if let Some(view) = state.view() {
        diagnostics.extend(validate_view(&view));
    }
    diagnostics.retain(is_error);
    (state, diagnostics)
}

/// The spec's close rule: on a blocking thread, an agent other than the root's author may not
/// set `resolved` or `wontfix`.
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
