//! The text a worker gets on stdin, assembled by the runtime from the factory and the run.

use std::fmt::Write;

use profile::{Edges, Factory, Stage};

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
