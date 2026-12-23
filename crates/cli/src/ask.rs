//! A run's question in the session's own question box, Claude Code's `AskUserQuestion`
//! (DESIGN §4, "The control room").

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use runtime::Item;
use serde_json::{Value, json};

use crate::{items, watch};

/// The tool's name in a hook's input.
pub const TOOL: &str = "AskUserQuestion";

/// Claude Code's own limits on one call.
const MAX_QUESTIONS: usize = 4;
const MAX_OPTIONS: usize = 4;
const HEADER_CHARS: usize = 12;

const USE_SUGGESTION: &str = "Use the suggestion";
const EXPLAIN: &str = "Explain first";
const NOT_NOW: &str = "Not now";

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
        if now.iter().any(|item| !item.evidence.trim().is_empty()) {
            out.push_str(
                "First tell the person in your own message what the evidence says that matters \
                 for this answer (`factory run questions` prints it), and what a gate is about: at \
                 most five short lines in plain words. Nobody reads more; say that you can show it \
                 all.\n",
            );
        }
        let _ = writeln!(
            out,
            "Call AskUserQuestion once with exactly this input. An id is all it takes: the factory's hook writes the question \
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
    if open.iter().filter(|item| item.suggested.is_some()).count() > 1 {
        out.push_str(
            "Mention that typing `/gate suggested` takes every suggestion at once, also after a \
             few answers of their own.\n",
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

// ---- before the box: the call as the runtime writes it

/// Whether an item's id is anywhere in a call, whatever its shape: then it is about a run.
pub fn mentions_item(value: &Value) -> bool {
    match value {
        Value::String(text) => holds_id(text),
        Value::Array(list) => list.iter().any(mentions_item),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| holds_id(key) || mentions_item(value)),
        _ => false,
    }
}

/// Whether an item's id is in the text, by its shape alone: one of another repository counts.
pub fn holds_id(text: &str) -> bool {
    (0..text.len()).any(|at| id_length(&text.as_bytes()[at..]).is_some())
}

/// The length of the item id the bytes start with: `<YYYYMMDD>-<HHMMSS>[-<n>].<n>`, a run id as
/// `run start` makes them and the item's number.
fn id_length(bytes: &[u8]) -> Option<usize> {
    let digits = |from: usize| {
        let rest = bytes.get(from..).unwrap_or_default();
        rest.iter().take_while(|b| b.is_ascii_digit()).count()
    };
    if digits(0) != 8 || bytes.get(8) != Some(&b'-') || digits(9) != 6 {
        return None;
    }
    let mut at = 15;
    if bytes.get(at) == Some(&b'-') && digits(at + 1) > 0 {
        at += 1 + digits(at + 1);
    }
    let number = digits(at + 1);
    (bytes.get(at) == Some(&b'.') && number > 0).then_some(at + 1 + number)
}

/// The input of a call about what waits here, with every question as the runtime recorded it, or
/// why there must be no such call. Of the model's own input only the ids count.
pub fn rewrite(repo: &Path, call: &Value) -> Result<Value, String> {
    for key in ["answers", "annotations"] {
        let given = &call[key];
        if !given.is_null() && given.as_object().is_none_or(|map| !map.is_empty()) {
            return Err(format!(
                "only a person answers; call it again without `{key}`"
            ));
        }
    }
    let asked = call["questions"]
        .as_array()
        .ok_or("`questions` is not a list")?;
    if asked.len() > MAX_QUESTIONS {
        return Err(format!("the box holds {MAX_QUESTIONS} questions"));
    }
    let open = items::open(repo);
    let mut ids = BTreeSet::new();
    let mut questions = Vec::new();
    for question in asked {
        let id = question["question"].as_str().unwrap_or_default().trim();
        if id_length(id.as_bytes()) != Some(id.len()) || id.is_empty() {
            return Err(
                "a run's question is asked with its id alone as the text, and with no other \
                 questions in the same call. To ask something of your own, leave ids out of it"
                    .to_string(),
            );
        }
        if !ids.insert(id) {
            return Err(format!("{id} is in the call twice"));
        }
        let Some(item) = open.iter().find(|item| item.id == id) else {
            let open: Vec<&str> = open.iter().map(|item| item.id.as_str()).collect();
            return Err(format!(
                "{id} waits for no answer in this repository; it may have been answered \
                 meanwhile. What waits: {}",
                if open.is_empty() {
                    "nothing".to_string()
                } else {
                    open.join(", ")
                }
            ));
        };
        questions.push(question_of(item)?);
    }
    Ok(json!({ "questions": questions }))
}

/// An item as the box shows it.
fn question_of(item: &Item) -> Result<Value, String> {
    if item.answers.len() > MAX_OPTIONS {
        return Err(format!(
            "{} has more answers than the box holds: the person types `/gate {0} <{}>`",
            item.id,
            item.answers.join("|")
        ));
    }
    let option =
        |label: &str, description: &str| json!({ "label": label, "description": description });
    let mut options: Vec<Value> = Vec::new();
    if item.answers.is_empty() {
        if let Some(suggested) = &item.suggested {
            options.push(option(USE_SUGGESTION, suggested));
        }
        options.push(option(
            EXPLAIN,
            "Nothing is recorded; Claude explains it and asks again.",
        ));
    }
    for answer in &item.answers {
        let how = format!("To add a note, type: {answer} <your note>");
        options.push(option(answer, &how));
    }
    if options.len() < MAX_OPTIONS {
        options.push(option(NOT_NOW, "Nothing is recorded; it stays open."));
    }
    let what = item.gate.as_ref().or(item.stage.as_ref());
    // The number first: four questions of one stage must not have four equal tabs.
    let number = item.id.rsplit('.').next().unwrap_or_default();
    let header = format!("{number} {}", what.map_or("start", String::as_str));
    Ok(json!({
        "question": format!("[{}] {}", item.id, item.prompt.trim()),
        "header": header.chars().take(HEADER_CHARS).collect::<String>(),
        "multiSelect": false,
        "options": options,
    }))
}

// ---- after the box: what the person chose

/// What became of one question.
enum Outcome {
    Recorded(String),
    /// "Not now", or left without an answer.
    PutOff,
    Explain,
    /// The question or the answer can't be taken.
    Refused(String),
}

/// Records what the person chose for each question about a run, and returns what the session
/// is told: what was recorded, what was not, and what to do next. `put_off` is what this session's
/// person put off so far.
pub fn record(
    repo: &Path,
    response: &Value,
    session: &str,
    put_off: &mut BTreeSet<String>,
) -> Result<String, String> {
    let ours: Vec<&Value> = response["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|question| mentions_item(question))
        .collect();
    if ours.is_empty() {
        return Err("the tool's response doesn't hold the questions that were asked".to_string());
    }
    // A box that closed by itself submits what was highlighted, and a general reply is no answer
    // to any one question.
    if !response["afkTimeoutMs"].is_null() {
        return Ok(
            "factory: nothing was recorded: the box closed by itself, so the person may be away. \
             End your turn; when they write again, ask the same questions again, each with its id \
             alone."
                .to_string(),
        );
    }
    if response["response"]
        .as_str()
        .is_some_and(|r| !r.trim().is_empty())
    {
        return Ok(
            "factory: nothing was recorded: the person replied in their own words instead of \
             answering. Help them with that, then ask the same questions again, each with its id \
             alone."
                .to_string(),
        );
    }

    let mut out = String::new();
    let mut asked = BTreeSet::new();
    let (mut explain, mut again) = (Vec::new(), Vec::new());
    for question in ours {
        let text = question["question"].as_str().unwrap_or_default();
        let id = asked_id(text).unwrap_or_default();
        let outcome = if id.is_empty() {
            Outcome::Refused("not a question as the runtime writes it".to_string())
        } else if !asked.insert(id.to_string()) {
            Outcome::Refused("it was in the box twice".to_string())
        } else {
            settle(repo, id, question, response, session)
        };
        let _ = match &outcome {
            Outcome::Recorded(answer) => writeln!(out, "factory: recorded {id}: {answer}"),
            Outcome::PutOff => writeln!(out, "factory: {id} stays open: put off by the person"),
            Outcome::Explain => writeln!(out, "factory: {id} stays open: to be explained first"),
            Outcome::Refused(why) => {
                writeln!(
                    out,
                    "factory: nothing recorded for {}: {why}",
                    quoted(id, text)
                )
            }
        };
        match outcome {
            Outcome::PutOff => drop(put_off.insert(id.to_string())),
            Outcome::Explain => explain.push(id),
            Outcome::Refused(_) => again.push(id),
            Outcome::Recorded(_) => {}
        }
    }

    let open: BTreeSet<String> = items::open(repo).into_iter().map(|item| item.id).collect();
    put_off.retain(|id| open.contains(id));
    again.retain(|id| open.contains(*id));
    if !explain.is_empty() {
        let _ = writeln!(
            out,
            "Explain to the person what {} is about, from the run's evidence and the repository, \
             and what an answer would mean.",
            explain.join(", ")
        );
        again.extend(explain);
    }
    if !again.is_empty() {
        let _ = writeln!(
            out,
            "Then ask again with {TOOL}, each id alone as a question's text: {}. Start no watch \
             before that.",
            again.join(", ")
        );
        return Ok(out);
    }
    let runs: BTreeSet<&str> = asked.iter().map(|id| items::run_of(id)).collect();
    let _ = writeln!(
        out,
        "Now start the watch again in the background, as before, and end your turn:"
    );
    let watches: BTreeSet<String> = runs
        .iter()
        .map(|run| watch::next(repo, run, put_off))
        .collect();
    for watch in watches {
        let _ = writeln!(out, "  {watch}");
    }
    Ok(out)
}

/// The id in front of a question's text as [`question_of`] writes it.
fn asked_id(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('[')?;
    let length = id_length(rest.as_bytes())?;
    rest[length..].starts_with("] ").then(|| &rest[..length])
}

fn quoted(id: &str, text: &str) -> String {
    if id.is_empty() {
        format!("{text:?}")
    } else {
        id.to_string()
    }
}

fn settle(repo: &Path, id: &str, question: &Value, response: &Value, session: &str) -> Outcome {
    let refused = |error: runtime::Error| Outcome::Refused(error.to_string());
    let look = match items::store_of(repo, id).and_then(|store| runtime::look(&store)) {
        Ok(look) => look,
        Err(error) => return refused(error),
    };
    let known = look
        .as_ref()
        .and_then(|look| look.run.items.iter().find(|item| item.id == id));
    let (Some(look), Some(item)) = (&look, known) else {
        return Outcome::Refused("no gate or question has this id".to_string());
    };
    // What the person saw and what is recorded must be one thing, whoever wrote the box.
    let same = question_of(item).is_ok_and(|ours| {
        ["question", "options", "multiSelect"]
            .iter()
            .all(|key| ours[key] == question[key])
    });
    if !same {
        return Outcome::Refused("the box did not show it as the runtime recorded it".to_string());
    }
    if !look.open.iter().any(|item| item.id == id) {
        return Outcome::Refused("it was answered meanwhile, or its run is over".to_string());
    }
    let text = question["question"].as_str().unwrap_or_default();
    let unanswered = !response["annotations"][text]["unanswered"].is_null();
    let chosen = match &response["answers"][text] {
        _ if unanswered => return Outcome::PutOff,
        Value::Null => return Outcome::PutOff,
        Value::String(chosen) => chosen.trim(),
        _ => return Outcome::Refused("its answer is not a text".to_string()),
    };
    // An answer can't be taken back and an open question can still be answered, so these three
    // mean what they say however they were typed.
    let is = |label: &str| chosen.eq_ignore_ascii_case(label);
    if chosen.is_empty() || is(NOT_NOW) {
        return Outcome::PutOff;
    }
    if is(EXPLAIN) {
        return Outcome::Explain;
    }
    if is(USE_SUGGESTION) && item.answers.is_empty() {
        let Some(suggested) = &item.suggested else {
            return Outcome::Refused("its worker suggested nothing".to_string());
        };
        let notes = Some(items::SUGGESTED);
        return match items::answer(repo, id, suggested, notes, &items::control_room(session)) {
            Ok(()) => Outcome::Recorded(format!("{suggested} ({})", items::SUGGESTED)),
            Err(error) => refused(error),
        };
    }
    match items::answer_typed(repo, id, chosen, session) {
        Ok((answer, None)) => Outcome::Recorded(answer.to_string()),
        Ok((answer, Some(notes))) => Outcome::Recorded(format!("{answer} ({notes})")),
        Err(error) => refused(error),
    }
}
