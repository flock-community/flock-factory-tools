//! The run's ORF log as the checks see it: folded with `orf`, judged with `orf`'s checks.

use profile::Check;
use serde_json::Value;

use crate::error::Error;
use crate::seam::Review;

/// How a check is named in events and in a worker's input.
pub(crate) fn label(check: &Check) -> String {
    match check {
        Check::Run { command, .. } => format!("run: {command}"),
        Check::NoOpenBlocking => "orf: no-open-blocking".to_string(),
        Check::TagBelow { id, value } => format!("orf: tag-below {id} {value}"),
    }
}

/// The log's view, or why it has none.
///
/// The profile is silent on a log that doesn't fold cleanly. A check on such a log fails:
/// passing it would let a broken review open the way to less checking.
pub(crate) fn view(text: &str) -> Result<Value, String> {
    let (events, mut diagnostics) = orf::parse_log(text);
    let folded = orf::fold(&events, orf::FoldOptions::default());
    diagnostics.extend(folded.diagnostics);
    let errors: Vec<String> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity() == orf::Severity::Error)
        .map(ToString::to_string)
        .collect();
    if !errors.is_empty() {
        return Err(format!(
            "the review log is not valid:\n{}",
            errors.join("\n")
        ));
    }
    folded
        .view
        .ok_or_else(|| "the review log has no diff event".to_string())
}

/// An ORF check on a view: whether it passes, and what fails it.
pub(crate) fn judge(check: &Check, view: &Value) -> (bool, String) {
    match check {
        Check::NoOpenBlocking => {
            let open = orf::no_open_blocking(view);
            let threads: Vec<String> = comments(view)
                .filter(|comment| {
                    let id = comment["id"].as_str().unwrap_or_default();
                    open.iter().any(|open| open == id)
                })
                .map(thread)
                .collect();
            (open.is_empty(), threads.join("\n"))
        }
        Check::TagBelow { id, value } => {
            let failures = orf::tag_below(view, id, *value);
            let lines: Vec<String> = failures
                .iter()
                .map(|failure| match failure {
                    orf::Failure::NotBelow { .. } => format!("- {failure}, not below {value}"),
                    orf::Failure::NoValue { .. } => format!("- {failure}"),
                })
                .collect();
            (failures.is_empty(), lines.join("\n"))
        }
        Check::Run { .. } => (false, "not a review check".to_string()),
    }
}

/// The thread roots that are still open, blocking or not, for `run status`.
pub fn open_threads(review: &dyn Review) -> Result<Vec<Value>, Error> {
    let text = review.read().map_err(|source| Error::Seam {
        seam: "review",
        source,
    })?;
    let view = view(&text).map_err(Error::Refused)?;
    Ok(comments(&view)
        .filter(|comment| comment["reply_to"].is_null())
        .filter(|comment| matches!(comment["status"].as_str(), None | Some("open")))
        .cloned()
        .collect())
}

fn comments(view: &Value) -> impl Iterator<Item = &Value> {
    view["comments"].as_array().into_iter().flatten()
}

/// A thread root with its replies' ids left out: what the stage that handles the failure
/// needs to find and fix it.
fn thread(comment: &Value) -> String {
    let text = |key: &str| comment[key].as_str().unwrap_or_default();
    let mut line = format!("- {} ({}", text("id"), text("kind"));
    if let Some(author) = comment["author"]["name"].as_str() {
        line.push_str(&format!(", by {author}"));
    }
    line.push(')');
    if let Some(path) = comment["path"].as_str() {
        line.push_str(&format!(" at {path}"));
        if let Some(number) = comment["line"].as_u64() {
            line.push_str(&format!(":{number}"));
        }
    }
    format!("{line}: {}", text("body"))
}
