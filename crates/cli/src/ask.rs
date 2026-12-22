//! A run's question in the session's own question box, Claude Code's `AskUserQuestion`
//! (DESIGN §4, "The control room").

use std::fmt::Write as _;

use runtime::Item;
use serde_json::{Value, json};

/// Claude Code's own limits on one call.
const MAX_QUESTIONS: usize = 4;
const MAX_OPTIONS: usize = 4;

/// What `factory watch --until-waiting` tells the agent that reads it to do with what waits.
pub fn how_to_ask(open: &[Item]) -> String {
    let (askable, rest): (Vec<&Item>, Vec<&Item>) = open
        .iter()
        .partition(|item| item.answers.len() <= MAX_OPTIONS);
    let mut out = String::from(
        "Only a person answers these: never answer, rephrase or decide one yourself.\n",
    );
    let (now, later) = askable.split_at(askable.len().min(MAX_QUESTIONS));
    if !now.is_empty() {
        let questions: Vec<Value> = now.iter().map(|item| placeholder(&item.id)).collect();
        let _ = writeln!(
            out,
            "Show the person, in your own message, what each rests on: its evidence above, and \
             for a gate the change or text it is about. Then call AskUserQuestion once with \
             exactly this input. An id is all it takes: the factory's hook writes the question \
             and its options in, and records what the person chooses.\n{}",
            json!({ "questions": questions })
        );
    }
    if !later.is_empty() {
        let ids: Vec<&str> = later.iter().map(|item| item.id.as_str()).collect();
        let _ = writeln!(out, "Then the others, the same way: {}", ids.join(", "));
    }
    for item in rest {
        let _ = writeln!(
            out,
            "{} has more answers than the box holds: ask the person to type `/gate {0} <{}>`.",
            item.id,
            item.answers.join("|")
        );
    }
    out.push_str("Without that tool: the person types `/gate <id> <answer>`.\n");
    out
}

/// A question that is an id and nothing else, in the shape the tool's schema asks for.
fn placeholder(id: &str) -> Value {
    let option = |label: &str| json!({ "label": label, "description": "written by the hook" });
    json!({
        "question": id,
        "header": "factory",
        "multiSelect": false,
        "options": [option("1"), option("2")],
    })
}
