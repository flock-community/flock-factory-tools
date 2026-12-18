//! The text a worker gets on stdin, assembled by the runtime from the factory and the run.

use std::fmt::Write;

use profile::{Edges, Factory, Stage};
use serde_json::Value;

use crate::machine::target_name;
use crate::seam::Answered;
use crate::state::{Cause, RunState};

/// A stage worker's input: the stage prompt, the run's input, the summaries of the stages
/// before it, and what sent the run here.
pub fn stage_input(state: &RunState, stage: &Stage, round: u64, causes: &[Cause]) -> String {
    let mut text = format!(
        "# Stage `{}`, round {round}\n\n{}\n",
        stage.name,
        stage.prompt.trim()
    );
    if let Some(inputs) = &stage.inputs {
        section(&mut text, "Inputs", inputs);
    }
    if let Some(outputs) = &stage.outputs {
        section(&mut text, "Outputs", outputs);
    }
    context(&mut text, state);
    if !causes.is_empty() {
        section(&mut text, "What sent the run here", &render_causes(causes));
    }
    text
}

/// The input of a session that goes on after its questions were answered.
pub fn answers_input(answers: &[Answered]) -> String {
    let mut text = String::from("# Answers to your questions\n");
    for (index, answered) in answers.iter().enumerate() {
        let _ = write!(
            text,
            "\n{}. {}\n\n{}\n",
            index + 1,
            answered.question.trim(),
            answered.answer.trim()
        );
        if let Some(notes) = &answered.notes {
            let _ = write!(text, "\nNotes: {}\n", notes.trim());
        }
    }
    text
}

/// The foreman's input when it chooses among eligible edges.
pub fn choice_input(
    factory: &Factory,
    state: &RunState,
    origin: &Option<String>,
    eligible: &[String],
    refused: &[String],
) -> String {
    let mut text = String::from("# Choose the next stage\n\n");
    let edges = match origin {
        Some(name) => {
            let _ = writeln!(text, "Stage `{name}` has ended and several edges hold.");
            factory.blueprint.stage(name).map(|stage| &stage.to)
        }
        None => {
            let _ = writeln!(text, "The run starts and several edges hold.");
            Some(&factory.blueprint.start)
        }
    };
    text.push_str("Choose one of:\n\n");
    for target in eligible {
        let when = match edges {
            Some(Edges::When(list)) => list
                .iter()
                .find(|edge| target_name(&edge.target) == *target)
                .map(|edge| edge.when.as_str()),
            _ => None,
        };
        let _ = writeln!(text, "- `{target}`: {}", when.unwrap_or_default());
    }
    text.push_str("\nEnd with `{ \"choice\": \"<stage>\" }`, naming one of them exactly.\n");
    if !refused.is_empty() {
        let list: String = refused.iter().map(|why| format!("- {why}\n")).collect();
        section(&mut text, "Refused before", &list);
    }
    context(&mut text, state);
    let notes = &state.node(origin).causes;
    if !notes.is_empty() {
        section(&mut text, "What sent the run here", &render_causes(notes));
    }
    text
}

/// What sent the run to a stage, as the worker and the human at an escalation read it.
pub fn render_causes(causes: &[Cause]) -> String {
    let mut text = String::new();
    for cause in causes {
        if !text.is_empty() {
            text.push('\n');
        }
        let _ = match cause {
            Cause::WorkerFailed {
                stage,
                round,
                reason,
            } => writeln!(
                text,
                "### The worker of `{stage}` failed in round {round}\n\n{reason}"
            ),
            Cause::CheckFailed {
                stage,
                round,
                check,
                detail,
            } => writeln!(
                text,
                "### A check of `{stage}` failed in round {round}: `{check}`\n\n{}",
                detail.trim_end()
            ),
            Cause::Gate {
                stage,
                gate,
                answer,
                notes,
            } => writeln!(
                text,
                "### Gate `{gate}` of `{stage}` was answered `{answer}`\n\n{}",
                notes.as_deref().unwrap_or("No notes.").trim()
            ),
            Cause::Escalation {
                reason,
                answer,
                notes,
            } => writeln!(
                text,
                "### A human answered `{answer}` at an escalation ({reason})\n\n{}",
                notes.as_deref().unwrap_or("No notes.").trim()
            ),
        };
    }
    text
}

fn context(text: &mut String, state: &RunState) {
    section(text, "Run input", &state.input);
    if !state.summaries.is_empty() {
        let list: String = state
            .summaries
            .iter()
            .map(|s| format!("- `{}`, round {}: {}\n", s.stage, s.round, s.summary.trim()))
            .collect();
        section(text, "Earlier stages", &list);
    }
}

fn section(text: &mut String, title: &str, body: &str) {
    let _ = write!(text, "\n## {title}\n\n{}\n", body.trim_end());
}

/// Open threads shown in a worker's input; the rest are counted. Blocking ones come first.
pub const REVIEW_THREADS: usize = 50;
/// Characters of one comment's body shown in a worker's input.
pub const REVIEW_BODY_CHARS: usize = 2000;

/// The review so far, for every worker's input: no worker can read the log itself. The tags on
/// the diff, and every open thread with its replies; closed threads are left out.
pub fn review_input(log: &str) -> String {
    let mut text = String::new();
    let body = match crate::review::view(log) {
        _ if log.trim().is_empty() => "Nothing in the review yet.\n".to_string(),
        Err(error) => format!("The review can't be read: {}\n", error.replace('\n', " ")),
        Ok(view) => review_body(&view),
    };
    section(&mut text, "Review so far", &body);
    text
}

fn review_body(view: &Value) -> String {
    let list = |key: &str| view[key].as_array().cloned().unwrap_or_default();
    let tags = list("tags");
    let comments = list("comments");
    let is_open =
        |c: &Value| c["reply_to"].is_null() && matches!(c["status"].as_str(), None | Some("open"));
    let mut open: Vec<&Value> = comments.iter().filter(|c| is_open(c)).collect();
    if tags.is_empty() && open.is_empty() {
        return "Nothing in the review yet: no tags on the diff and no open threads.\n".into();
    }
    let mut text = String::new();
    text.push_str("Tags on the diff:\n");
    if tags.is_empty() {
        text.push_str("- none\n");
    }
    for tag in &tags {
        let _ = write!(
            text,
            "- `{}` by {}",
            tag["id"].as_str().unwrap_or("?"),
            tag["by"].as_str().unwrap_or("?")
        );
        if let Some(value) = tag["value"].as_f64() {
            let _ = write!(text, ": {value}");
        }
        text.push('\n');
    }
    // Stable: blocking threads first, each group in the order of the log.
    open.sort_by_key(|c| c["blocking"] != true);
    let _ = writeln!(text, "\nOpen threads: {}", open.len());
    for root in open.iter().take(REVIEW_THREADS) {
        let blocking = match root["blocking"].as_bool() {
            Some(true) => "blocking",
            Some(false) => "not blocking",
            None => "blocking not stated",
        };
        let _ = write!(
            text,
            "\n- `{}`, {blocking}",
            root["id"].as_str().unwrap_or("?")
        );
        if let Some(kind) = root["kind"].as_str() {
            let _ = write!(text, ", {kind}");
        }
        match (root["path"].as_str(), root["line"].as_u64()) {
            (Some(path), Some(line)) => {
                let _ = write!(text, ", at {path}:{line}");
            }
            (Some(path), None) => {
                let _ = write!(text, ", at {path}");
            }
            _ => text.push_str(", on the whole diff"),
        }
        let _ = writeln!(text, ", by {}:", author(root));
        indent(&mut text, "  ", root["body"].as_str().unwrap_or_default());
        for reply in replies(&comments, root["id"].as_str().unwrap_or_default()) {
            let _ = writeln!(
                text,
                "  - reply `{}` by {}:",
                reply["id"].as_str().unwrap_or("?"),
                author(reply)
            );
            indent(
                &mut text,
                "    ",
                reply["body"].as_str().unwrap_or_default(),
            );
        }
    }
    if open.len() > REVIEW_THREADS {
        let _ = writeln!(
            text,
            "\n… and {} more open threads, not shown here.",
            open.len() - REVIEW_THREADS
        );
    }
    text
}

/// Every comment in the thread under `root`, also replies to replies, in log order.
fn replies<'a>(comments: &'a [Value], root: &str) -> Vec<&'a Value> {
    let mut ids = vec![root.to_string()];
    let mut found = Vec::new();
    for comment in comments {
        let parent = comment["reply_to"].as_str().unwrap_or_default();
        if !parent.is_empty() && ids.iter().any(|id| id == parent) {
            ids.push(comment["id"].as_str().unwrap_or_default().to_string());
            found.push(comment);
        }
    }
    found
}

fn author(comment: &Value) -> String {
    let author = &comment["author"];
    let name = author["name"].as_str().unwrap_or("?");
    match author["version"].as_str() {
        Some(version) => format!("{name}@{version}"),
        None => name.to_string(),
    }
}

fn indent(text: &mut String, prefix: &str, body: &str) {
    let mut body: String = body.trim().chars().take(REVIEW_BODY_CHARS).collect();
    if body.chars().count() == REVIEW_BODY_CHARS {
        body.push('…');
    }
    if body.is_empty() {
        body = "(no text)".into();
    }
    for line in body.lines() {
        let _ = writeln!(text, "{prefix}{line}");
    }
}
