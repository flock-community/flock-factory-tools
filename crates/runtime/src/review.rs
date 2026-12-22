//! The run's ORF log as the checks see it: folded with `orf`, judged with `orf`'s checks.

use profile::{Catcher, Check, Factory};
use serde_json::{Value, json};

use crate::analyse::tags_of;
use crate::error::Error;
use crate::input::tag_text;
use crate::machine::ReviewLeft;
use crate::seam::Review;

/// How a check is named in events and in a worker's input.
pub(crate) fn label(check: &Check) -> String {
    match check {
        Check::Run { command, .. } => format!("run: {command}"),
        Check::NoOpenBlocking => "orf: no-open-blocking".to_string(),
        Check::NoOwnOpenBlocking => "orf: no-own-open-blocking".to_string(),
        Check::TagBelow { id, value } => format!("orf: tag-below {id} {value}"),
        Check::HasTag { id } => format!("orf: has-tag {id}"),
        Check::EveryHunk { id } => format!("orf: every-hunk {id}"),
        Check::TicketsSized => "tickets: sized".to_string(),
    }
}

/// The log's view, or why it has none.
///
/// The profile is silent on a log that doesn't fold cleanly. A check on such a log fails:
/// passing it would let a broken review open the way to less checking. ORF's fold leaves out
/// what would break the view, so "not cleanly" means some event was left out.
pub(crate) fn view(text: &str) -> Result<Value, String> {
    let (events, mut diagnostics) = orf::parse_log(text);
    let folded = orf::fold(&events);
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

/// An ORF check on a view: whether it passes, and what fails it. `worker` is the worker of
/// the stage the check belongs to; `no-own-open-blocking` counts only its threads, and none
/// where there is no such worker (the run's start). `analyser` is the analyser that alone
/// writes the check's tag, if one does.
pub(crate) fn judge(
    check: &Check,
    view: &Value,
    worker: Option<&str>,
    analyser: Option<&str>,
) -> (bool, String) {
    match check {
        Check::NoOpenBlocking | Check::NoOwnOpenBlocking => {
            let own = matches!(check, Check::NoOwnOpenBlocking);
            let open = orf::no_open_blocking(view);
            let threads: Vec<String> = comments(view)
                .filter(|comment| {
                    let id = comment["id"].as_str().unwrap_or_default();
                    open.iter().any(|open| open == id)
                })
                .filter(|comment| !own || worker.is_some_and(|w| comment["author"]["name"] == w))
                .map(thread)
                .collect();
            let passed = if own {
                threads.is_empty()
            } else {
                open.is_empty()
            };
            (passed, threads.join("\n"))
        }
        Check::TagBelow { id, value } => {
            let failures = orf::tag_below(view, id, *value);
            let lines: Vec<String> = failures
                .iter()
                .map(|failure| match failure {
                    orf::Failure::NotBelow { on, by, .. } => not_below(view, on, id, by, *value),
                    orf::Failure::NoValue { .. } => format!("- {failure}"),
                })
                .collect();
            (failures.is_empty(), lines.join("\n"))
        }
        Check::HasTag { id } => {
            if orf::has_tag(view, id) {
                return (true, String::new());
            }
            let missing = format!(
                "The tag `{id}` has no value of this head on the diff or an annotation, nor on \
                 an open thread root."
            );
            let how = match analyser {
                Some(analyser) => only_analyser(id, analyser),
                None => format!(
                    "Write it with a value from 0 to 1 and why, for example on the diff:\n\n    {}",
                    tag_command(id)
                ),
            };
            (false, format!("{missing} {how}"))
        }
        Check::EveryHunk { .. } => (false, "every-hunk needs the run's diff".to_string()),
        Check::Run { .. } | Check::TicketsSized => (false, "not a review check".to_string()),
    }
}

/// One tag that fails a `tagBelow`: its place, value and reason (profile §13).
fn not_below(view: &Value, on: &str, id: &str, by: &str, limit: f64) -> String {
    let comment = on
        .strip_prefix("comment:")
        .and_then(|id| comments(view).find(|comment| comment["id"] == id));
    let tags = comment.unwrap_or(view)["tags"].as_array();
    let tag = tags
        .into_iter()
        .flatten()
        .find(|tag| tag["id"] == id && tag["by"] == by)
        .unwrap_or(&Value::Null);
    let place = match comment {
        None => "the whole diff".to_string(),
        Some(comment) => {
            let path = comment["path"].as_str().unwrap_or("the whole diff");
            let line = comment["line"]
                .as_u64()
                .map_or(String::new(), |line| format!(":{line}"));
            let old = match comment["side"].as_str() {
                Some("LEFT") => " (LEFT, the old side)",
                _ => "",
            };
            let id = comment["id"].as_str().unwrap_or_default();
            format!("{path}{line}{old}, in `{id}`")
        }
    };
    format!("- {place}: not below {limit}: {}", tag_text(tag))
}

/// `everyHunk` on a view and the run's diff (base to the current head): whether it passes,
/// and for the stage that handles a failure each hunk without a grade as `path @@ -a,b +c,d @@`.
/// `analyser` as in [`judge`].
pub(crate) fn every_hunk(
    id: &str,
    view: &Value,
    diff: &orf::UnifiedDiff,
    analyser: Option<&str>,
) -> (bool, String) {
    let failures = orf::every_hunk(view, diff, id);
    if failures.is_empty() {
        return (true, String::new());
    }
    let (hunks, rest): (Vec<_>, Vec<_>) = failures
        .iter()
        .partition(|failure| matches!(failure, orf::HunkFailure::Ungraded { .. }));
    let mut text = String::new();
    if !hunks.is_empty() {
        text.push_str(&format!(
            "These hunks have no `{id}` value of this head on one of their lines:\n\n"
        ));
        for hunk in &hunks {
            text.push_str(&format!("- {hunk}\n"));
        }
        text.push('\n');
    }
    for failure in &rest {
        text.push_str(&format!("- {failure}\n\n"));
    }
    if let Some(analyser) = analyser {
        text.push_str(&only_analyser(id, analyser));
        return (false, text);
    }
    text.push_str(&format!(
        "Grade each hunk with an annotation on one of its lines, on that line's side (`RIGHT` \
         for a line number on the new side, `LEFT` for the old side), for example:\n\n    \
         factory review append '{{\"type\":\"comment\",\"comment\":{{\"id\":\"<new id>\",\"path\":\"<path>\",\"side\":\"RIGHT\",\"line\":<line>,\"body\":\"\",\"tags\":[{{\"id\":\"{id}\",\"value\":0.5,\"reason\":\"Why this value.\"}}]}}}}'\n\n\
         and give the diff a value not below the highest grade:\n\n    {}",
        tag_command(id)
    ));
    (false, text)
}

/// What a stage can do about a missing value that only code writes.
fn only_analyser(id: &str, analyser: &str) -> String {
    format!(
        "Only the analyser `{analyser}` writes `{id}`, so no worker can add it: it is written \
         when a stage that runs the analyser starts."
    )
}

/// The command that tags the diff, in the single quotes a shell call needs.
fn tag_command(id: &str) -> String {
    format!(
        "factory review append '{{\"type\":\"tag\",\"target\":\"diff\",\"tag\":{{\"id\":\"{id}\",\"value\":0.5,\"reason\":\"Why this value.\"}}}}'"
    )
}

/// What `worker` left in the log after its first `mark` lines (DESIGN §3 rule 9): the verdicts
/// it appended since, and the open blocking thread roots it authored at any time. An orphaned
/// thread is open: it lost its place, nobody dealt with it.
pub(crate) fn left_by(log: &str, mark: usize, worker: &str) -> ReviewLeft {
    let since: String = log
        .lines()
        .skip(mark)
        .map(|line| format!("{line}\n"))
        .collect();
    let (events, _) = orf::parse_log(&since);
    let verdicts = events
        .iter()
        .filter(|event| event["type"] == "review" && event["actor"]["name"] == worker)
        .filter_map(|event| event["review"]["verdict"].as_str().map(str::to_string))
        .collect();
    let blocking = match view(log) {
        Ok(view) => open_roots(&view)
            .filter(|c| c["blocking"] == true)
            .filter(|c| c["author"]["name"] == worker)
            .filter_map(|c| c["id"].as_str().map(str::to_string))
            .collect(),
        Err(_) => Vec::new(),
    };
    ReviewLeft { verdicts, blocking }
}

/// A review without a `head` gets the log's current `diff.head` (DESIGN §3 rule 9): the worker
/// can't know the commit the runtime will make of its work, and ORF requires one.
pub fn fill_head(event: &mut Value, log: &str) {
    if event["type"] != "review" {
        return;
    }
    let Some(review) = event.get_mut("review").and_then(Value::as_object_mut) else {
        return;
    };
    if review.get("head").is_some_and(|head| !head.is_null()) {
        return;
    }
    let head = log
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|e| e["type"] == "diff")
        .find_map(|e| e["diff"]["head"].as_str().map(str::to_string));
    if let Some(head) = head {
        review.insert("head".into(), json!(head));
    }
}

/// The thread roots that are still open, blocking or not, for `run status`. Annotations are
/// not threads: see [`grades`].
pub fn open_threads(review: &dyn Review) -> Result<Vec<Value>, Error> {
    let view = read_view(review)?;
    Ok(open_roots(&view).cloned().collect())
}

/// The current annotations for `run status`: those that grade a hunk with a `risk` value of
/// the diff's head, then the others. One that is not current says nothing about this head.
pub fn current_annotations(review: &dyn Review) -> Result<(Vec<Value>, Vec<Value>), Error> {
    let view = read_view(review)?;
    let head = view["diff"]["head"].as_str().unwrap_or_default();
    Ok(annotations(&view)
        .cloned()
        .partition(|c| orf::is_grade(c, orf::DEFAULT_TAG, head)))
}

fn read_view(review: &dyn Review) -> Result<Value, Error> {
    let text = review.read().map_err(|source| Error::Seam {
        seam: "review",
        source,
    })?;
    view(&text).map_err(Error::Refused)
}

fn comments(view: &Value) -> impl Iterator<Item = &Value> {
    view["comments"].as_array().into_iter().flatten()
}

/// The annotations with a tag of the diff's head.
pub(crate) fn annotations(view: &Value) -> impl Iterator<Item = &Value> {
    let head = view["diff"]["head"].as_str().unwrap_or_default();
    comments(view).filter(move |c| orf::is_annotation(c) && orf::is_current(c, head))
}

/// Open thread roots: not replies, not annotations, not resolved or wontfix.
pub(crate) fn open_roots(view: &Value) -> impl Iterator<Item = &Value> {
    comments(view).filter(|c| c["reply_to"].is_null() && !orf::is_annotation(c) && orf::is_open(c))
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

/// Makes an event a worker's own (Open Factory Profile §5): `actor` is the worker with its
/// `x-version`, `at` is now, a review's or comment's author is that actor, every tag's `by`
/// and a definition's `defined_by` is `<worker>@<version>`, and an `untag` names one of the
/// worker's own tags. Whatever the worker wrote in those fields is replaced; the rest of the
/// event is the worker's to choose and ORF's writer rules to judge.
pub fn sign(event: &mut Value, worker: &str, version: &str, at: &str) -> Result<(), String> {
    let Some(fields) = event.as_object_mut() else {
        return Err("the event is not a JSON object".into());
    };
    fields.insert(
        "actor".into(),
        json!({ "name": worker, "type": "agent", "version": version }),
    );
    fields.insert("at".into(), json!(at));
    let by = json!(format!("{worker}@{version}"));
    let sign_tags = |tags: Option<&mut Value>| {
        for tag in tags
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
        {
            tag.insert("by".into(), by.clone());
        }
    };
    let kind = fields
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_string);
    match kind.as_deref() {
        // ORF takes a review's and a comment's author and time from the event's actor and at;
        // an author written into the body would name someone else.
        Some(kind @ ("review" | "comment")) => {
            if let Some(body) = fields.get_mut(kind).and_then(Value::as_object_mut) {
                for key in ["author", "submitted_at", "timestamp"] {
                    body.remove(key);
                }
                sign_tags(body.get_mut("tags"));
            }
        }
        Some("tag") => {
            if let Some(tag) = fields.get_mut("tag").and_then(Value::as_object_mut) {
                tag.insert("by".into(), by.clone());
            }
        }
        Some("define_tag") => {
            if let Some(tag) = fields.get_mut("tag").and_then(Value::as_object_mut) {
                tag.insert("defined_by".into(), by.clone());
            }
        }
        // ORF lets an actor remove the tags of its earlier versions too, so a `by` of the
        // worker's own name, with or without a version, stays; any other is the worker's own.
        Some("untag") => {
            if let Some(tag) = fields.get_mut("tag").and_then(Value::as_object_mut) {
                let own = tag
                    .get("by")
                    .and_then(Value::as_str)
                    .is_some_and(|b| b.split('@').next() == Some(worker));
                if !own {
                    tag.insert("by".into(), by.clone());
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Who appends through [`append_as`]: a stage's worker as the driver knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Appender<'a> {
    /// The worker's name.
    pub worker: &'a str,
    /// Its `x-version`.
    pub version: &'a str,
    /// The stage it runs for.
    pub stage: &'a str,
    /// The stage's round.
    pub round: u64,
    /// Keeps two appends of one worker at the same moment apart in a generated `eid`.
    pub salt: &'a str,
}

/// Why [`append_as`] appended nothing: the event was refused (one line per diagnostic), or
/// something else went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotAppended {
    /// ORF's writer rules refused it, or it carries a tag id that isn't this worker's to write.
    Refused(String),
    /// Anything else.
    Other(String),
}

/// `factory review append`'s one way into the log (DESIGN §4): signs `event` as the worker,
/// gives a review the diff's head and the event an `eid` when it has none, and appends it.
/// Returns the `eid`. An event with a tag id that an analyser of `factory` declares is refused
/// (profile §13): that id says code stands behind it. So is one with a `catcher/*` tag from
/// any stage but one with `x-classify` (§14): it judges the finding, and the one who raised or
/// fixed it doesn't.
pub fn append_as(
    review: &dyn Review,
    factory: &Factory,
    mut event: Value,
    who: &Appender<'_>,
    at: &str,
) -> Result<String, NotAppended> {
    let other = |message: String| NotAppended::Other(message);
    for tag in tags_of(&event) {
        let id = tag["id"].as_str().unwrap_or_default();
        if let Some(analyser) = factory.declared_by(id) {
            return Err(NotAppended::Refused(format!(
                "the tag `{id}` is the analyser `{0}`'s alone: code writes it, so it says what was \
                 measured. Leave it out of your event; to say something about what `{0}` found, \
                 write a comment.",
                analyser.id
            )));
        }
        if id.starts_with(Catcher::NAMESPACE) {
            let classifies = factory
                .blueprint
                .stage(who.stage)
                .is_some_and(|stage| stage.classify);
            if !classifies {
                return Err(NotAppended::Refused(format!(
                    "the tag `{id}` is for the worker of a stage with `x-classify` alone, and \
                     `{}` is none: it says what could have caught a finding that was fixed. Leave \
                     it out of your event.",
                    who.stage
                )));
            }
            if Catcher::from_tag(id).is_none() {
                let known: Vec<String> = Catcher::ALL
                    .iter()
                    .map(|catcher| format!("`{}`", catcher.tag()))
                    .collect();
                return Err(NotAppended::Refused(format!(
                    "there is no tag `{id}`: what could have caught a finding is one of {}.",
                    known.join(", ")
                )));
            }
        }
    }
    sign(&mut event, who.worker, who.version, at).map_err(other)?;
    let text = review.read().map_err(|e| other(e.to_string()))?;
    fill_head(&mut event, &text);
    if event.get("eid").is_none() {
        let (events, _) = orf::parse_log(&text);
        let mut number = events.len() + 1;
        let eid = loop {
            let eid = format!(
                "{}:{}-{}:{}-{number}",
                who.worker, who.stage, who.round, who.salt
            );
            if !events.iter().any(|e| e["eid"] == eid.as_str()) {
                break eid;
            }
            number += 1;
        };
        if let Some(fields) = event.as_object_mut() {
            fields.insert("eid".into(), json!(eid));
        }
    }
    match review.append_checked(&event) {
        Ok(Ok(())) => Ok(event["eid"].as_str().unwrap_or_default().to_string()),
        Ok(Err(lines)) => Err(NotAppended::Refused(lines.join("\n"))),
        Err(error) => Err(other(error.to_string())),
    }
}
