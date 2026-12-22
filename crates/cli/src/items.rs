//! What waits for a person in a product repository, over all its runs, and the one way an
//! answer is written: `run answer`, `/gate` and the question box share it.

use std::fs;
use std::path::Path;

use runtime::{AnswerSource, Error, Item, Store};

/// The notes of an answer that is the worker's own suggestion, so every record of it says so.
pub const SUGGESTED: &str = "the worker's suggestion";

/// Every run directory of the repository, by id.
pub fn runs(repo: &Path) -> Vec<(String, Store)> {
    let mut found = Vec::new();
    if let Ok(entries) = fs::read_dir(repo.join(".factory").join("runs")) {
        for entry in entries.flatten() {
            let store = Store::open(entry.path());
            if store.dir().join("events.jsonl").is_file() {
                found.push((entry.file_name().to_string_lossy().into_owned(), store));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Everything that waits for an answer, by run and in the order it opened.
pub fn open(repo: &Path) -> Vec<Item> {
    runs(repo)
        .iter()
        .filter_map(|(_, store)| runtime::questions(store).ok())
        .flatten()
        .collect()
}

/// The run an item's id names: what is before its last dot.
pub fn run_of(id: &str) -> &str {
    id.rsplit_once('.').map_or("", |(run, _)| run)
}

/// The id an item is answered by: a number alone is that item of the one run that waits, and
/// is refused when more runs do. Anything else is taken as it is.
pub fn full_id(repo: &Path, given: &str) -> Result<String, String> {
    if given.is_empty() || !given.chars().all(|c| c.is_ascii_digit()) {
        return Ok(given.to_string());
    }
    let open = open(repo);
    let Some(first) = open.first() else {
        return Err(format!(
            "no gate or question has id {given}: nothing waits for an answer"
        ));
    };
    let run = run_of(&first.id);
    if open.iter().any(|item| run_of(&item.id) != run) {
        let ids: Vec<&str> = open.iter().map(|item| item.id.as_str()).collect();
        return Err(format!(
            "`{given}` could be of more than one run; give the whole id, one of: {}",
            ids.join(", ")
        ));
    }
    Ok(format!("{run}.{given}"))
}

/// The run directory an item's id names. The id can come from anyone, so what could lead out of
/// the runs directory names no run.
pub fn store_of(repo: &Path, id: &str) -> Result<Store, Error> {
    let run = run_of(id);
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let store = Store::open(repo.join(".factory").join("runs").join(run));
    let named = !run.is_empty() && !run.starts_with('.') && run.chars().all(plain);
    if !named || !store.dir().join("events.jsonl").is_file() {
        return Err(Error::UnknownItem { id: id.to_string() });
    }
    Ok(store)
}

/// Answers one item, once.
pub fn answer(
    repo: &Path,
    id: &str,
    answer: &str,
    notes: Option<&str>,
    source: &AnswerSource,
) -> Result<(), Error> {
    runtime::answer(&store_of(repo, id)?, id, answer, notes, source)
}

/// Answers every open question of a run that carries a suggestion with it. Returns those, and
/// what still waits.
pub fn answer_suggested(
    store: &Store,
    source: &AnswerSource,
) -> Result<(Vec<Item>, Vec<Item>), Error> {
    let (suggested, rest): (Vec<Item>, Vec<Item>) = runtime::questions(store)?
        .into_iter()
        .partition(|item| item.suggested.is_some());
    for item in &suggested {
        let given = item.suggested.as_deref().unwrap_or_default();
        runtime::answer(store, &item.id, given, Some(SUGGESTED), source)?;
    }
    Ok((suggested, rest))
}

/// Answers with what a person typed in the control room: a gate's answer is one word with notes
/// after it; a question's answer is all of `typed`. Returns the two as recorded.
pub fn answer_typed<'a>(
    repo: &Path,
    id: &str,
    typed: &'a str,
    session: &str,
) -> Result<(&'a str, Option<&'a str>), Error> {
    let question = runtime::look(&store_of(repo, id)?)?.is_some_and(|look| {
        let mut all = look.run.items.iter();
        all.any(|item| item.id == id && item.answers.is_empty())
    });
    let (given, notes) = if question {
        (typed.trim(), None)
    } else {
        let (given, notes) = word(typed);
        (given, Some(notes.trim()).filter(|n| !n.is_empty()))
    };
    answer(repo, id, given, notes, &control_room(session))?;
    Ok((given, notes))
}

/// Where an answer given in a session's prompt or question box comes from.
pub fn control_room(session: &str) -> AnswerSource {
    AnswerSource::ControlRoom {
        session: session.to_string(),
    }
}

/// The first word, and the rest after the whitespace that follows it.
pub fn word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    match text.find(char::is_whitespace) {
        Some(end) => (&text[..end], text[end..].trim_start()),
        None => (text, ""),
    }
}
