//! Folding event logs into a review view: collect, order, apply with deferral, refuse what
//! would break the view.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::event::{Instant, actor_id, instant, one_form, same_json, same_number};
use crate::rule::{Diagnostic, Rule, Severity};
use crate::view::{
    check_bands, is_annotation, present, root_only_fields, starts_after_line, thread_fields,
    validate_view,
};

const LOCATION_FIELDS: [&str; 6] = [
    "path",
    "side",
    "line",
    "start_side",
    "start_line",
    "selected_text",
];

/// What every event but a `diff` waits for.
const DIFF: &str = "diff";

/// Result of a fold.
#[derive(Clone, Debug)]
pub struct Folded {
    /// `None` when the log has no `diff` event: incomplete, not invalid.
    pub view: Option<Value>,
    /// Which events were left out and why, then the view's warnings.
    pub diagnostics: Vec<Diagnostic>,
}

/// Fold one source into a view.
pub fn fold(events: &[Value]) -> Folded {
    fold_sources(&[events])
}

/// Fold several sources together; the result does not depend on the order they are given in.
///
/// The fold is total: an event that would give the view an error is left out and reported, so
/// the view never has errors and only its warnings are reported after the fold's findings.
pub fn fold_sources<S: AsRef<[Value]>>(sources: &[S]) -> Folded {
    let (state, mut diagnostics) = fold_sources_state(sources);
    let view = state.view();
    if let Some(view) = &view {
        // Run in full, not only for the warnings: an error here is a bug in `step`, and
        // reporting it beats hiding it.
        diagnostics.extend(validate_view(view));
    }
    Folded { view, diagnostics }
}

/// Steps 1 to 3 of the fold of one source, and step 4 without the view's warnings.
pub fn fold_state(events: &[Value]) -> (State, Vec<Diagnostic>) {
    fold_sources_state(&[events])
}

fn fold_sources_state<S: AsRef<[Value]>>(sources: &[S]) -> (State, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    let collected = collect(sources, &mut diagnostics);
    let mut ordered: Vec<(Instant, &Value)> = collected;
    // Stable, so events at the same instant keep the order of step 1.
    ordered.sort_by(|(a, _), (b, _)| a.cmp(b));
    let mut state = State::default();
    for (_, event) in ordered {
        diagnostics.extend(state.apply(event));
    }
    diagnostics.extend(state.never_appeared());
    (state, diagnostics)
}

/// Step 1: the sources in the order of their eids, repeats dropped, a reused eid settled.
fn collect<'a, S: AsRef<[Value]>>(
    sources: &'a [S],
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<(Instant, &'a Value)> {
    let mut readable: Vec<Vec<(&'a str, Instant, &'a Value)>> = Vec::new();
    for source in sources {
        let mut events = Vec::new();
        for (index, event) in source.as_ref().iter().enumerate() {
            let eid = event.get("eid").and_then(Value::as_str);
            let at = event.get("at").and_then(Value::as_str).and_then(instant);
            match (eid, at) {
                (Some(eid), Some(at)) => events.push((eid, at, event)),
                (Some(_), None) => {
                    diagnostics.push(diagnostic(Rule::EventSchema, event, UNFOLDABLE.into()))
                }
                (None, _) => diagnostics.push(Diagnostic {
                    rule: Rule::EventSchema,
                    at: format!("event #{}", index + 1),
                    message: UNFOLDABLE.into(),
                }),
            }
        }
        readable.push(events);
    }
    // Byte order per eid; a source that is the start of another sorts first, as slices do.
    readable.sort_by(|a, b| {
        let eids = |s: &[(&'a str, Instant, &'a Value)]| {
            s.iter()
                .map(|(eid, _, _)| eid.as_bytes())
                .collect::<Vec<_>>()
        };
        eids(a).cmp(&eids(b))
    });

    let mut first_met: Vec<&str> = Vec::new();
    let mut versions: HashMap<&str, Vec<(Instant, &Value)>> = HashMap::new();
    for (eid, at, event) in readable.into_iter().flatten() {
        let seen = versions.entry(eid).or_default();
        if seen.is_empty() {
            first_met.push(eid);
        }
        if !seen.iter().any(|(_, other)| same_json(other, event)) {
            seen.push((at, event));
        }
    }
    let mut kept = Vec::new();
    for eid in first_met {
        let versions = &versions[eid];
        let earliest = versions.iter().map(|(at, _)| at).min();
        let first: Vec<usize> = (0..versions.len())
            .filter(|&k| Some(&versions[k].0) == earliest)
            .collect();
        // The earliest `at` wins; when two share it, no one does.
        let winner = (first.len() == 1).then(|| first[0]);
        for (k, (_, event)) in versions.iter().enumerate() {
            if Some(k) != winner {
                diagnostics.push(diagnostic(
                    Rule::EidReused,
                    event,
                    format!(
                        "eid {eid} is used by events that are not the same; this one is left out"
                    ),
                ));
            }
        }
        if let Some(k) = winner {
            kept.push(versions[k].clone());
        }
    }
    kept
}

/// Render a view in the spec's one text form: 2-space pretty print, strings as written,
/// numbers in their [`one_form`], trailing newline.
pub fn to_pretty(view: &Value) -> String {
    format!("{:#}\n", in_one_form(view))
}

fn in_one_form(value: &Value) -> Value {
    match value {
        Value::Number(number) => one_form(&number.to_string())
            .and_then(|form| serde_json::from_str(&form).ok())
            .map_or_else(|| value.clone(), Value::Number),
        Value::Array(items) => Value::Array(items.iter().map(in_one_form).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), in_one_form(value)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// The view under construction: what a log has said so far, plus the events still waiting
/// for their target.
///
/// `State::default()` is the empty log. [`fold_state`] builds one from a whole log; applying
/// one more event with a new eid and a later `at` gives what folding again would.
#[derive(Clone, Debug, Default)]
pub struct State {
    diff: Option<Value>,
    definitions: Vec<Value>,
    reviews: Vec<Value>,
    tags: Vec<Value>,
    comments: Vec<Value>,
    definition_index: HashMap<String, usize>,
    review_index: HashMap<String, usize>,
    comment_index: HashMap<String, usize>,
    /// Waiting events by what they miss, `diff`, `comment:<id>` or `review:<id>`, oldest first.
    parked: HashMap<String, Vec<Parked>>,
    arrivals: u64,
    /// The eids of the `untag` events that took a tag out.
    untagged: HashSet<String>,
}

#[derive(Clone, Debug)]
struct Parked {
    arrival: u64,
    event: Value,
}

enum Step {
    Applied,
    /// Applied, and this target now exists for the events waiting on it.
    Appeared(String),
    Missing(String),
    /// Not applied, with one finding per error it would cause.
    Refused(Vec<(Rule, String)>),
}

const UNFOLDABLE: &str =
    "the event does not match the event schema, so it cannot be folded; it is ignored";

impl State {
    /// Apply one event, then every parked event this makes applicable.
    ///
    /// An event whose target is missing waits for it; an event that would break the view is
    /// reported and not applied. The event must already be valid on its own and is not checked
    /// for a reused `eid`.
    pub fn apply(&mut self, event: &Value) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let arrival = self.arrivals;
        self.arrivals += 1;
        // A stack: what waits for a released event is applied right after that event, before
        // the events that were released together with it.
        let mut released = Vec::new();
        self.settle(arrival, event, &mut released, &mut diagnostics);
        while let Some(next) = released.pop() {
            self.settle(next.arrival, &next.event, &mut released, &mut diagnostics);
        }
        diagnostics
    }

    /// The comment with this id, root or reply, as it stands in the view (`author` included).
    pub fn comment(&self, id: &str) -> Option<&Value> {
        self.comments.get(*self.comment_index.get(id)?)
    }

    /// The review with this id, as it stands in the view.
    pub fn review(&self, id: &str) -> Option<&Value> {
        self.reviews.get(*self.review_index.get(id)?)
    }

    /// The definition of this tag id, `defined_by` filled in.
    pub fn definition(&self, id: &str) -> Option<&Value> {
        self.definitions.get(*self.definition_index.get(id)?)
    }

    /// Whether the `untag` event with this eid took a tag out.
    pub fn untagged(&self, eid: &str) -> bool {
        self.untagged.contains(eid)
    }

    /// The view as it stands; `None` while no `diff` event has been applied.
    pub fn view(&self) -> Option<Value> {
        let mut view = Map::new();
        view.insert("format".into(), "open-review-format".into());
        view.insert("version".into(), "0.1".into());
        view.insert("diff".into(), self.diff.clone()?);
        if !self.definitions.is_empty() {
            let mut definitions = Map::new();
            definitions.insert("tags".into(), Value::Array(self.definitions.clone()));
            view.insert("definitions".into(), Value::Object(definitions));
        }
        if !self.reviews.is_empty() {
            view.insert("reviews".into(), Value::Array(self.reviews.clone()));
        }
        if !self.tags.is_empty() {
            view.insert("tags".into(), Value::Array(self.tags.clone()));
        }
        view.insert("comments".into(), Value::Array(self.comments.clone()));
        Some(Value::Object(view))
    }

    fn settle(
        &mut self,
        arrival: u64,
        event: &Value,
        released: &mut Vec<Parked>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        match self.step(event) {
            Some(Step::Applied) => {}
            Some(Step::Appeared(target)) => {
                if let Some(waiting) = self.parked.remove(&target) {
                    released.extend(waiting.into_iter().rev());
                }
            }
            Some(Step::Missing(target)) => {
                let waiting = self.parked.entry(target).or_default();
                // A released comment can miss its second target and wait again; it then keeps
                // its place among the events that were already waiting there.
                let position = waiting.partition_point(|parked| parked.arrival < arrival);
                waiting.insert(
                    position,
                    Parked {
                        arrival,
                        event: event.clone(),
                    },
                );
            }
            Some(Step::Refused(errors)) => {
                for (rule, message) in errors {
                    diagnostics.push(diagnostic(rule, event, message));
                }
            }
            None => diagnostics.push(diagnostic(Rule::EventSchema, event, UNFOLDABLE.into())),
        }
    }

    /// One row of the SPEC's Events table. `None`: the event doesn't have its type's shape.
    fn step(&mut self, event: &Value) -> Option<Step> {
        let at = event.get("at")?.as_str()?;
        let actor = event.get("actor")?;
        let kind = event.get("type")?.as_str()?;
        if kind == "diff" {
            let first = self.diff.is_none();
            self.diff = Some(event.get("diff")?.clone());
            return Some(if first {
                Step::Appeared(DIFF.into())
            } else {
                Step::Applied
            });
        }
        if self.diff.is_none() {
            return Some(Step::Missing(DIFF.into()));
        }
        match kind {
            "define_tag" => {
                let definition = event.get("tag")?.as_object()?;
                let id = definition.get("id")?.as_str()?;
                if let Some(existing) = self.definition(id) {
                    if same_meaning(existing, definition) {
                        return Some(Step::Applied);
                    }
                    return Some(Step::Refused(vec![(
                        Rule::TagRedefined,
                        format!("tag {id} is already defined with another meaning"),
                    )]));
                }
                let errors: Vec<(Rule, String)> = check_bands(definition, "/tag")
                    .into_iter()
                    .filter(|d| d.severity() == Severity::Error)
                    .map(|d| (d.rule, d.message))
                    .collect();
                if !errors.is_empty() {
                    return Some(Step::Refused(errors));
                }
                let mut definition = definition.clone();
                if !definition.contains_key("defined_by") {
                    definition.insert("defined_by".into(), actor_id(actor).into());
                }
                self.definition_index
                    .insert(id.to_string(), self.definitions.len());
                self.definitions.push(Value::Object(definition));
                Some(Step::Applied)
            }
            "review" => {
                let payload = event.get("review")?.as_object()?;
                let id = payload.get("id")?.as_str()?;
                let mut review = Map::new();
                review.insert("id".into(), id.into());
                review.insert("author".into(), actor.clone());
                copy_payload(payload, &mut review, ["id", "author", "submitted_at"]);
                review.insert("submitted_at".into(), at.into());
                self.fill_heads(&mut review);
                let mut errors = Vec::new();
                if self.review_index.contains_key(id) {
                    errors.push((
                        Rule::DuplicateReviewId,
                        format!("review id {id} is already used"),
                    ));
                }
                errors.extend(applied_twice(&review));
                if !errors.is_empty() {
                    return Some(Step::Refused(errors));
                }
                self.review_index.insert(id.to_string(), self.reviews.len());
                self.reviews.push(Value::Object(review));
                Some(Step::Appeared(review_target(id)))
            }
            "comment" => {
                let payload = event.get("comment")?.as_object()?;
                let id = payload.get("id")?.as_str()?;
                if let Some(parent) = payload.get("reply_to").and_then(Value::as_str)
                    && !self.comment_index.contains_key(parent)
                {
                    return Some(Step::Missing(comment_target(parent)));
                }
                if let Some(review) = payload.get("review_id").and_then(Value::as_str)
                    && !self.review_index.contains_key(review)
                {
                    return Some(Step::Missing(review_target(review)));
                }
                let mut comment = Map::new();
                comment.insert("id".into(), id.into());
                comment.insert("author".into(), actor.clone());
                comment.insert("timestamp".into(), at.into());
                copy_payload(payload, &mut comment, ["id", "author", "timestamp"]);
                self.fill_heads(&mut comment);
                let errors = self.judge_comment(id, &comment);
                if !errors.is_empty() {
                    return Some(Step::Refused(errors));
                }
                self.comment_index
                    .insert(id.to_string(), self.comments.len());
                self.comments.push(Value::Object(comment));
                Some(Step::Appeared(comment_target(id)))
            }
            "tag" | "untag" => {
                let target = event.get("target")?.as_str()?;
                let tag = event.get("tag")?.as_object()?;
                let head = self.head();
                let untag = kind == "untag";
                let tags = if target == DIFF {
                    &mut self.tags
                } else {
                    if !target.starts_with("comment:") && !target.starts_with("review:") {
                        return None;
                    }
                    let Some(item) = self.target_mut(target) else {
                        return Some(Step::Missing(target.to_string()));
                    };
                    if untag && !item.contains_key("tags") {
                        return Some(Step::Applied);
                    }
                    item.entry("tags")
                        .or_insert_with(|| Value::Array(Vec::new()))
                        .as_array_mut()?
                };
                let same_tag = |existing: &Value| {
                    existing.get("id") == tag.get("id") && existing.get("by") == tag.get("by")
                };
                let found = tags.iter().position(same_tag);
                if untag {
                    if let Some(index) = found {
                        // The item keeps its list, also when it is empty now.
                        tags.remove(index);
                        let eid = event.get("eid")?.as_str()?;
                        self.untagged.insert(eid.to_string());
                    }
                    return Some(Step::Applied);
                }
                let tag = Value::Object(with_head(tag, &head));
                match found {
                    Some(index) => tags[index] = tag,
                    None => tags.push(tag),
                }
                Some(Step::Applied)
            }
            "status" => {
                let id = event.get("comment")?.as_str()?;
                let status = event.get("status")?.as_str()?;
                let target = comment_target(id);
                let Some(comment) = self.target_mut(&target) else {
                    return Some(Step::Missing(target));
                };
                if let Some(parent) = parent_of(comment) {
                    return Some(Step::Refused(vec![(
                        Rule::StatusOnReply,
                        format!(
                            "comment {id} is a reply to {parent}; a status belongs on the thread root"
                        ),
                    )]));
                }
                let reason = event
                    .get("status_reason")
                    .filter(|reason| !reason.is_null());
                if is_annotation(comment) {
                    let fields = std::iter::once("status").chain(reason.map(|_| "status_reason"));
                    return Some(Step::Refused(on_annotation(id, fields)));
                }
                comment.insert("status".into(), status.into());
                match reason {
                    Some(reason) => {
                        comment.insert("status_reason".into(), reason.clone());
                    }
                    None => {
                        comment.shift_remove("status_reason");
                    }
                }
                Some(Step::Applied)
            }
            "anchor" => {
                let id = event.get("comment")?.as_str()?;
                let anchor = event.get("anchor")?.as_object()?;
                let target = comment_target(id);
                let Some(comment) = self.target_mut(&target) else {
                    return Some(Step::Missing(target));
                };
                if let Some(parent) = parent_of(comment) {
                    return Some(Step::Refused(vec![(
                        Rule::AnchorOnReply,
                        format!(
                            "comment {id} is a reply to {parent}; only a thread root has a location"
                        ),
                    )]));
                }
                let mut moved = comment.clone();
                for field in LOCATION_FIELDS {
                    moved.shift_remove(field);
                }
                for (key, value) in anchor {
                    moved.insert(key.clone(), value.clone());
                }
                let errors = self.judge_anchor(id, &moved);
                if !errors.is_empty() {
                    return Some(Step::Refused(errors));
                }
                *self.target_mut(&target)? = moved;
                Some(Step::Applied)
            }
            "applied" => {
                let id = event.get("comment")?.as_str()?;
                let applied_in = event.get("applied_in")?;
                let target = comment_target(id);
                let Some(comment) = self.target_mut(&target) else {
                    return Some(Step::Missing(target));
                };
                if is_annotation(comment) && !applied_in.is_null() {
                    return Some(Step::Refused(on_annotation(id, ["applied_in"])));
                }
                comment.insert("applied_in".into(), applied_in.clone());
                Some(Step::Applied)
            }
            _ => None,
        }
    }

    /// The errors a new comment would give the view: the rules about one comment, judged
    /// against the comments already there. A dangling `reply_to` or `review_id` cannot occur
    /// (the comment waits), nor a cycle (its parent is in the view and its id is new).
    fn judge_comment(&self, id: &str, comment: &Map<String, Value>) -> Vec<(Rule, String)> {
        let mut errors = Vec::new();
        if self.comment_index.contains_key(id) {
            errors.push((
                Rule::DuplicateCommentId,
                format!("comment id {id} is already used"),
            ));
        }
        let parent = comment.get("reply_to").and_then(Value::as_str);
        match parent {
            Some(parent) => {
                for field in root_only_fields(comment) {
                    errors.push((
                        Rule::RootOnlyFieldOnReply,
                        format!("reply {id} carries {field}, which only a thread root may"),
                    ));
                }
                if self
                    .comment(parent)
                    .and_then(Value::as_object)
                    .is_some_and(is_annotation)
                {
                    errors.push((
                        Rule::ReplyToAnnotation,
                        format!("comment {id} replies to {parent}, an annotation"),
                    ));
                }
            }
            None if is_annotation(comment) => {
                errors.extend(on_annotation(id, thread_fields(comment)))
            }
            None => {}
        }
        if starts_after_line(comment).is_some() {
            errors.push((
                Rule::StartLineAfterLine,
                format!("comment {id} starts after its line on the same side"),
            ));
        }
        if present(comment, "suggestion") {
            let root = match parent {
                Some(parent) => self.root_of(parent).and_then(Value::as_object),
                None => Some(comment),
            };
            // An annotation is no thread, and has its own error for the suggestion.
            if root.is_some_and(|root| !present(root, "line") && !is_annotation(root)) {
                errors.push((
                    Rule::SuggestionWithoutLine,
                    format!("comment {id} has a suggestion but its thread's root has no line"),
                ));
            }
        }
        errors.extend(applied_twice(comment));
        errors
    }

    /// The errors a root's new location would give the view.
    fn judge_anchor(&self, id: &str, moved: &Map<String, Value>) -> Vec<(Rule, String)> {
        let mut errors = Vec::new();
        if starts_after_line(moved).is_some() {
            errors.push((
                Rule::StartLineAfterLine,
                format!("the anchor of comment {id} starts after its line on the same side"),
            ));
        }
        if !present(moved, "line") {
            let suggestions = std::iter::once(moved)
                .chain(
                    self.comments
                        .iter()
                        .filter(|c| c.get("reply_to").is_some_and(|r| !r.is_null()))
                        .filter(|c| {
                            self.root_of(c["id"].as_str().unwrap_or_default())
                                .is_some_and(|root| root["id"] == id)
                        })
                        .filter_map(Value::as_object),
                )
                .filter(|c| present(c, "suggestion"));
            for comment in suggestions {
                let with = comment.get("id").and_then(Value::as_str).unwrap_or("?");
                errors.push((
                    Rule::SuggestionWithoutLine,
                    format!("comment {with} has a suggestion, and the anchor takes the line of its root {id}"),
                ));
            }
        }
        errors
    }

    /// The root at the end of the `reply_to` chain of the comment with this id.
    fn root_of(&self, id: &str) -> Option<&Value> {
        let mut current = self.comment(id)?;
        for _ in 0..=self.comments.len() {
            match current.get("reply_to").and_then(Value::as_str) {
                None => return Some(current),
                Some(parent) => current = self.comment(parent)?,
            }
        }
        None
    }

    /// The `diff.head` in effect now, which a tag without `head` gets.
    fn head(&self) -> Value {
        self.diff
            .as_ref()
            .and_then(|diff| diff.get("head"))
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn fill_heads(&self, item: &mut Map<String, Value>) {
        let head = self.head();
        if let Some(Value::Array(tags)) = item.get_mut("tags") {
            for tag in tags.iter_mut() {
                if let Value::Object(object) = tag {
                    *object = with_head(object, &head);
                }
            }
        }
    }

    fn target_mut(&mut self, target: &str) -> Option<&mut Map<String, Value>> {
        let (kind, id) = target.split_once(':')?;
        let (items, index) = match kind {
            "comment" => (&mut self.comments, &self.comment_index),
            "review" => (&mut self.reviews, &self.review_index),
            _ => return None,
        };
        items.get_mut(*index.get(id)?)?.as_object_mut()
    }

    /// Step 4: what still waits for a comment or review. What waits for the diff is not
    /// reported: such a log is incomplete, not invalid.
    fn never_appeared(&self) -> Vec<Diagnostic> {
        if self.diff.is_none() {
            return Vec::new();
        }
        let mut waiting: Vec<(&String, &Parked)> = self
            .parked
            .iter()
            .flat_map(|(target, parked)| parked.iter().map(move |parked| (target, parked)))
            .collect();
        waiting.sort_by_key(|(_, parked)| parked.arrival);
        waiting
            .into_iter()
            .map(|(target, parked)| {
                diagnostic(
                    Rule::TargetNeverAppeared,
                    &parked.event,
                    format!(
                        "the {} event waits for {}, which never appeared",
                        kind(&parked.event),
                        spell(target)
                    ),
                )
            })
            .collect()
    }
}

/// A tag with `head` as its last key when it has none.
fn with_head(tag: &Map<String, Value>, head: &Value) -> Map<String, Value> {
    let mut tag = tag.clone();
    if !tag.contains_key("head") {
        tag.insert("head".into(), head.clone());
    }
    tag
}

/// One `tag-applied-twice` per tag of an item after the first with its `id` and `by`.
fn applied_twice(item: &Map<String, Value>) -> Vec<(Rule, String)> {
    let mut seen = HashSet::new();
    let tags = item.get("tags").and_then(Value::as_array);
    tags.into_iter()
        .flatten()
        .filter_map(|tag| Some((tag.get("id")?.as_str()?, tag.get("by")?.as_str()?)))
        .filter(|key| !seen.insert(*key))
        .map(|(id, by)| {
            (
                Rule::TagAppliedTwice,
                format!("{by} applies tag {id} more than once"),
            )
        })
        .collect()
}

fn on_annotation<'a>(id: &str, fields: impl IntoIterator<Item = &'a str>) -> Vec<(Rule, String)> {
    fields
        .into_iter()
        .map(|field| {
            (
                Rule::ThreadFieldOnAnnotation,
                format!("comment {id} is an annotation, which does not take {field}"),
            )
        })
        .collect()
}

/// A definition's meaning is its `description` and its `bands`, numbers compared by value.
fn same_meaning(existing: &Value, candidate: &Map<String, Value>) -> bool {
    if existing.get("description") != candidate.get("description") {
        return false;
    }
    // No `bands` and an empty list mean the same: a tag without bands.
    fn bands(definition: Option<&Value>) -> Option<&[Value]> {
        match definition {
            None => Some(&[]),
            Some(Value::Array(bands)) => Some(bands),
            Some(_) => None,
        }
    }
    match (bands(existing.get("bands")), bands(candidate.get("bands"))) {
        (Some(a), Some(b)) => {
            a.len() == b.len()
                && a.iter().zip(b).all(|(a, b)| {
                    let number = |band: &Value, key: &str| match band.get(key) {
                        Some(Value::Number(n)) => Some(n.clone()),
                        _ => None,
                    };
                    let same = |key: &str| match (number(a, key), number(b, key)) {
                        (Some(x), Some(y)) => same_number(&x, &y),
                        _ => false,
                    };
                    same("min") && same("max") && a.get("meaning") == b.get("meaning")
                })
        }
        _ => false,
    }
}

/// Payload keys keep their event order; the keys the envelope provides are not taken from it.
fn copy_payload(payload: &Map<String, Value>, into: &mut Map<String, Value>, envelope: [&str; 3]) {
    for (key, value) in payload {
        if !envelope.contains(&key.as_str()) {
            into.insert(key.clone(), value.clone());
        }
    }
}

fn parent_of(comment: &Map<String, Value>) -> Option<String> {
    comment
        .get("reply_to")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn comment_target(id: &str) -> String {
    format!("comment:{id}")
}

fn review_target(id: &str) -> String {
    format!("review:{id}")
}

fn spell(target: &str) -> String {
    target.replacen(':', " ", 1)
}

fn kind(event: &Value) -> &str {
    event.get("type").and_then(Value::as_str).unwrap_or("?")
}

fn diagnostic(rule: Rule, event: &Value, message: String) -> Diagnostic {
    let eid = event.get("eid").and_then(Value::as_str).unwrap_or("?");
    Diagnostic {
        rule,
        at: format!("event {eid}"),
        message,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::same_meaning;

    #[test]
    fn no_bands_and_an_empty_list_of_bands_mean_the_same() {
        let without = json!({ "id": "t", "description": "d" });
        let empty = json!({ "id": "t", "description": "d", "bands": [] });
        let one = json!({ "id": "t", "description": "d",
            "bands": [{ "min": 0.0, "max": 1.0, "meaning": "m" }] });
        let map = |v: &serde_json::Value| v.as_object().unwrap().clone();
        assert!(same_meaning(&without, &map(&empty)));
        assert!(same_meaning(&empty, &map(&without)));
        assert!(same_meaning(&empty, &map(&empty)));
        assert!(!same_meaning(&without, &map(&one)));
        assert!(!same_meaning(&one, &map(&empty)));
        let by_value = json!({ "id": "t", "description": "d",
            "bands": [{ "min": 0, "max": 1.00, "meaning": "m" }] });
        assert!(same_meaning(&one, &map(&by_value)));
    }
}
