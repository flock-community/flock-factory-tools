//! Analysers (Open Factory Profile §13): what one reads on stdin, and what the runtime makes
//! of what it prints. No model is involved, so nothing here is lenient.

use std::collections::BTreeSet;

use orf::UnifiedDiff;
use orf::diff::HunkAt;
use profile::{Analyser, Factory};
use serde_json::{Map, Value, json};

use crate::review::sign;

/// Characters of the head in the ids of an analyser's comments: enough to tell a run's heads
/// apart and still be read.
const SHORT_HEAD: usize = 12;

/// Every hunk of `diff` with the id an analyser names it by. The ids hold within one input.
fn hunks(diff: &UnifiedDiff) -> impl Iterator<Item = (String, HunkAt<'_>)> {
    diff.hunks()
        .enumerate()
        .map(|(index, at)| (format!("h{}", index + 1), at))
}

/// An analyser's stdin.
pub(crate) fn input(base: &str, head: &str, diff: &UnifiedDiff) -> Value {
    let hunks: Vec<Value> = hunks(diff)
        .map(|(id, at)| {
            json!({
                "id": id,
                "path": at.path,
                "old": { "start": at.data.old_start, "lines": at.data.old_count },
                "new": { "start": at.data.new_start, "lines": at.data.new_count },
                "text": at.data.text(),
            })
        })
        .collect();
    json!({ "base": base, "head": head, "hunks": hunks })
}

/// Whether the log holds what this analyser found at `head`: a tag it declares, for that head,
/// in an event of its own. No worker can have written one, as a worker's event with such a tag
/// is refused.
pub(crate) fn wrote(log: &str, factory: &Factory, analyser: &Analyser, head: &str) -> bool {
    let (events, _) = orf::parse_log(log);
    events
        .iter()
        .filter(|event| event["actor"]["name"] == analyser.id.as_str())
        .any(|event| {
            tags_of(event).any(|tag| {
                tag["head"] == head
                    && tag["id"]
                        .as_str()
                        .is_some_and(|id| factory.declares(analyser, id))
            })
        })
}

/// The tags an event carries, whatever its type.
pub(crate) fn tags_of(event: &Value) -> impl Iterator<Item = &Value> {
    let lists = [&event["comment"]["tags"], &event["review"]["tags"]];
    lists
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .chain(event.get("tag"))
}

/// Where an analyser's result goes.
pub(crate) struct Target<'a> {
    pub(crate) factory: &'a Factory,
    pub(crate) analyser: &'a Analyser,
    pub(crate) run: &'a str,
    pub(crate) head: &'a str,
    pub(crate) at: &'a str,
    /// The log as it is, for ids that are new in it.
    pub(crate) log: &'a str,
}

/// What an analyser found, as events of its own.
#[derive(Debug)]
pub(crate) struct Found {
    pub(crate) events: Vec<Value>,
    /// How many hunks got tags.
    pub(crate) hunks: usize,
}

/// Reads an analyser's stdout into the events for the log: one annotation per hunk that got
/// tags, in the order of the diff, then the diff's tags. Or why it is not what §13 asks for.
pub(crate) fn output(
    stdout: &str,
    diff: &UnifiedDiff,
    target: &Target<'_>,
) -> Result<Found, String> {
    let value: Value = serde_json::from_str(stdout).map_err(|error| {
        format!(
            "what it printed on stdout is not one JSON value ({error}); anything else it has to \
             say belongs on stderr"
        )
    })?;
    let top = object(&value, "the output", &["hunks", "diff"])?;
    let entries = top
        .get("hunks")
        .ok_or("the output has no `hunks`")?
        .as_array()
        .ok_or("`hunks` is not a list")?;
    let known: Vec<(String, HunkAt<'_>)> = hunks(diff).collect();
    let mut found: Vec<Vec<Value>> = vec![Vec::new(); known.len()];
    for (index, entry) in entries.iter().enumerate() {
        let entry = object(entry, &format!("hunks[{index}]"), &["id", "tags"])?;
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("hunks[{index}] has no `id` text"))?;
        let at = known
            .iter()
            .position(|(known, _)| known == id)
            .ok_or_else(|| {
                format!("hunks[{index}] names hunk `{id}`, which was not in its input")
            })?;
        let tags = entry
            .get("tags")
            .ok_or_else(|| format!("hunks[{index}] (`{id}`) has no `tags`"))?;
        found[at].extend(tags_in(tags, &format!("hunks[{index}].tags"), target)?);
    }
    let on_diff = match top.get("diff") {
        Some(tags) => tags_in(tags, "diff", target)?,
        None => Vec::new(),
    };

    let mut names = Names::new(target);
    let mut events = Vec::new();
    for ((_, at), tags) in known.iter().zip(found) {
        if tags.is_empty() {
            continue;
        }
        let (side, line) = match at.data.new_count {
            0 => ("LEFT", at.data.old_start),
            _ => ("RIGHT", at.data.new_start),
        };
        let (eid, id) = names.next();
        events.push(json!({
            "eid": eid,
            "type": "comment",
            "comment": {
                "id": id,
                "body": "",
                "path": at.path,
                "side": side,
                "line": line,
                "tags": tags,
            },
        }));
    }
    let hunks = events.len();
    for tag in on_diff {
        let (eid, _) = names.next();
        events.push(json!({ "eid": eid, "type": "tag", "target": "diff", "tag": tag }));
    }
    for event in &mut events {
        sign(
            event,
            &target.analyser.id,
            &target.factory.version,
            target.at,
        )?;
    }
    Ok(Found { events, hunks })
}

/// Ids that are new in the log. A second result for one head has to fit next to the first.
struct Names<'a> {
    target: &'a Target<'a>,
    taken: BTreeSet<String>,
    number: usize,
}

impl<'a> Names<'a> {
    fn new(target: &'a Target<'a>) -> Names<'a> {
        let (events, _) = orf::parse_log(target.log);
        let taken = events
            .iter()
            .flat_map(|event| [&event["eid"], &event["comment"]["id"]])
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect();
        Names {
            target,
            taken,
            number: 0,
        }
    }

    /// An `eid` and a comment id.
    fn next(&mut self) -> (String, String) {
        let head: String = self.target.head.chars().take(SHORT_HEAD).collect();
        loop {
            self.number += 1;
            let id = format!("{}-{head}-{}", self.target.analyser.id, self.number);
            let eid = format!("{}:{id}", self.target.run);
            if !self.taken.contains(&id) && !self.taken.contains(&eid) {
                return (eid, id);
            }
        }
    }
}

/// A list of tags, each given to the head the analyser read.
fn tags_in(tags: &Value, place: &str, target: &Target<'_>) -> Result<Vec<Value>, String> {
    let list = tags
        .as_array()
        .ok_or_else(|| format!("`{place}` is not a list of tags"))?;
    let mut read = Vec::new();
    for (index, tag) in list.iter().enumerate() {
        let place = format!("{place}[{index}]");
        let Some(tag) = tag.as_object() else {
            return Err(format!("`{place}` is not a tag"));
        };
        let id = tag
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("`{place}` has no `id` text"))?;
        if let Some(key) = ["by", "head"].iter().find(|key| tag.contains_key(**key)) {
            return Err(format!(
                "`{place}` has `{key}`, which is the runtime's to write"
            ));
        }
        if !target.factory.declares(target.analyser, id) {
            return Err(format!(
                "`{place}` carries the tag `{id}`, which is not among its `tags` ({})",
                target.analyser.tags.join(", ")
            ));
        }
        let mut tag = tag.clone();
        tag.insert("head".into(), json!(target.head));
        read.push(Value::Object(tag));
    }
    Ok(read)
}

fn object<'v>(
    value: &'v Value,
    place: &str,
    keys: &[&str],
) -> Result<&'v Map<String, Value>, String> {
    let fields = value
        .as_object()
        .ok_or_else(|| format!("{place} is not a JSON object"))?;
    match fields.keys().find(|key| !keys.contains(&key.as_str())) {
        Some(key) => Err(format!("{place} has the unknown key `{key}`")),
        None => Ok(fields),
    }
}
