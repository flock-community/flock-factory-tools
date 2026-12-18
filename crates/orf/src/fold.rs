//! Folding an event log into a review view, with deferral of events whose target is missing.

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::event::{instant, same_json};
use crate::rule::{Diagnostic, Rule};
use crate::view::validate_view;

const LOCATION_FIELDS: [&str; 6] = [
    "path",
    "side",
    "line",
    "start_side",
    "start_line",
    "selected_text",
];

/// Options for [`fold`].
#[derive(Clone, Copy, Debug)]
pub struct FoldOptions {
    /// Park events with a missing target until it appears; `false` is the writer's strict mode.
    pub defer: bool,
}

impl Default for FoldOptions {
    fn default() -> Self {
        FoldOptions { defer: true }
    }
}

/// Result of a fold.
#[derive(Clone, Debug)]
pub struct Folded {
    /// `None` when the log has no `diff` event: incomplete, not invalid.
    pub view: Option<Value>,
    /// Fold and view-validation findings.
    pub diagnostics: Vec<Diagnostic>,
}

/// Fold events into a view, then validate the result.
pub fn fold(events: &[Value], options: FoldOptions) -> Folded {
    let (state, mut diagnostics) = fold_state(events, options);
    let view = state.view();
    if let Some(view) = &view {
        diagnostics.extend(validate_view(view));
    }
    Folded { view, diagnostics }
}

/// Steps 1 to 3 of the fold: drop duplicates, order by instant, apply.
///
/// Returns the state the log leaves behind and the log's own findings (`EidReused`,
/// `TargetMissing`, `StatusOnReply`, `AnchorOnReply`, `TargetNeverAppeared`, and `EventSchema`
/// for an event that was never checked against the schema). The view is not validated here.
pub fn fold_state(events: &[Value], options: FoldOptions) -> (State, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    let mut first_by_eid: HashMap<&str, &Value> = HashMap::new();
    let mut ordered = Vec::new();
    for (index, event) in events.iter().enumerate() {
        let Some(eid) = event.get("eid").and_then(Value::as_str) else {
            diagnostics.push(Diagnostic {
                rule: Rule::EventSchema,
                at: format!("event #{}", index + 1),
                message: UNFOLDABLE.into(),
            });
            continue;
        };
        if let Some(first) = first_by_eid.get(eid) {
            if !same_json(first, event) {
                diagnostics.push(diagnostic(
                    Rule::EidReused,
                    event,
                    format!("eid {eid} already belongs to a different event; this one is ignored"),
                ));
            }
            continue;
        }
        first_by_eid.insert(eid, event);
        match event.get("at").and_then(Value::as_str).and_then(instant) {
            Some(at) => ordered.push((at, event)),
            None => diagnostics.push(diagnostic(Rule::EventSchema, event, UNFOLDABLE.into())),
        }
    }
    // Stable, so events at the same instant keep their source order.
    ordered.sort_by_key(|(at, _)| *at);

    let mut state = State::default();
    for (_, event) in ordered {
        diagnostics.extend(state.apply(event, options.defer));
    }
    diagnostics.extend(state.never_appeared());
    (state, diagnostics)
}

/// Render a view byte-exactly: 2-space pretty print, non-ASCII unescaped, trailing newline.
pub fn to_pretty(view: &Value) -> String {
    format!("{view:#}\n")
}

/// The view under construction: what a log has said so far, plus the events still waiting
/// for their target.
///
/// `State::default()` is the empty log. [`fold_state`] builds one from a whole log; a writer
/// then calls [`State::apply`] with `defer: false` to learn whether one more event fits.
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
    /// Waiting events by the target they miss, `comment:<id>` or `review:<id>`, oldest first.
    parked: HashMap<String, Vec<Parked>>,
    arrivals: u64,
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
    Refused(Rule, String),
}

const UNFOLDABLE: &str =
    "the event does not match the event schema, so it cannot be folded; it is ignored";

impl State {
    /// Apply one event, then every parked event this makes applicable.
    ///
    /// An event whose target is missing is parked when `defer` is set; otherwise it is reported
    /// as `TargetMissing` and dropped. `StatusOnReply` and `AnchorOnReply` are reported and the
    /// event is not applied. Duplicate ids and tag redefinitions are not judged here: the first
    /// definition silently wins, a duplicate id is added and left to view validation.
    /// The event must already be schema-valid and is not checked for a reused `eid`.
    pub fn apply(&mut self, event: &Value, defer: bool) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let arrival = self.arrivals;
        self.arrivals += 1;
        // A stack: what waits for a released event is applied right after that event, before
        // the events that were released together with it.
        let mut released = Vec::new();
        self.settle(arrival, event, defer, &mut released, &mut diagnostics);
        while let Some(next) = released.pop() {
            self.settle(
                next.arrival,
                &next.event,
                defer,
                &mut released,
                &mut diagnostics,
            );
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

    /// The existing definition a `define_tag` event disagrees with, if any.
    ///
    /// `defined_by` only counts when the event states it: repeating a definition without that
    /// field reuses it, whoever repeats it.
    pub fn conflicting_definition(&self, event: &Value) -> Option<&Value> {
        if event.get("type")?.as_str()? != "define_tag" {
            return None;
        }
        let candidate = event.get("tag")?.as_object()?;
        let existing = self.definition(candidate.get("id")?.as_str()?)?;
        let mut compared = existing.as_object()?.clone();
        if !candidate.contains_key("defined_by") {
            compared.shift_remove("defined_by");
        }
        let candidate = Value::Object(candidate.clone());
        (!same_json(&Value::Object(compared), &candidate)).then_some(existing)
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
        defer: bool,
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
            Some(Step::Missing(target)) if defer => {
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
            Some(Step::Missing(target)) => diagnostics.push(diagnostic(
                Rule::TargetMissing,
                event,
                format!(
                    "the {} event needs {}, which is not in the log yet",
                    kind(event),
                    spell(&target)
                ),
            )),
            Some(Step::Refused(rule, message)) => {
                diagnostics.push(diagnostic(rule, event, message));
            }
            None => diagnostics.push(diagnostic(Rule::EventSchema, event, UNFOLDABLE.into())),
        }
    }

    /// One row of the SPEC's Events table. `None`: the event doesn't have its type's shape.
    fn step(&mut self, event: &Value) -> Option<Step> {
        let at = event.get("at")?.as_str()?;
        let actor = event.get("actor")?;
        match event.get("type")?.as_str()? {
            "diff" => {
                self.diff = Some(event.get("diff")?.clone());
                Some(Step::Applied)
            }
            "define_tag" => {
                let definition = definition_of(event)?;
                let id = definition.get("id")?.as_str()?;
                if !self.definition_index.contains_key(id) {
                    self.definition_index
                        .insert(id.to_string(), self.definitions.len());
                    self.definitions.push(definition);
                }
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
                // A second review with this id is view validation's finding; lookups keep the first.
                self.review_index
                    .entry(id.to_string())
                    .or_insert(self.reviews.len());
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
                self.comment_index
                    .entry(id.to_string())
                    .or_insert(self.comments.len());
                self.comments.push(Value::Object(comment));
                Some(Step::Appeared(comment_target(id)))
            }
            "tag" => {
                let target = event.get("target")?.as_str()?;
                let tag = event.get("tag")?.as_object()?;
                let tags = if target == "diff" {
                    &mut self.tags
                } else {
                    if !target.starts_with("comment:") && !target.starts_with("review:") {
                        return None;
                    }
                    let Some(item) = self.target_mut(target) else {
                        return Some(Step::Missing(target.to_string()));
                    };
                    item.entry("tags")
                        .or_insert_with(|| Value::Array(Vec::new()))
                        .as_array_mut()?
                };
                let same_tag = |existing: &Value| {
                    existing.get("id") == tag.get("id") && existing.get("by") == tag.get("by")
                };
                match tags.iter_mut().find(|existing| same_tag(existing)) {
                    Some(existing) => *existing = Value::Object(tag.clone()),
                    None => tags.push(Value::Object(tag.clone())),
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
                    return Some(Step::Refused(
                        Rule::StatusOnReply,
                        format!(
                            "comment {id} is a reply to {parent}; a status belongs on the thread root"
                        ),
                    ));
                }
                comment.insert("status".into(), status.into());
                match event
                    .get("status_reason")
                    .filter(|reason| !reason.is_null())
                {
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
                    return Some(Step::Refused(
                        Rule::AnchorOnReply,
                        format!(
                            "comment {id} is a reply to {parent}; only a thread root has a location"
                        ),
                    ));
                }
                for field in LOCATION_FIELDS {
                    comment.shift_remove(field);
                }
                for (key, value) in anchor {
                    comment.insert(key.clone(), value.clone());
                }
                Some(Step::Applied)
            }
            "applied" => {
                let id = event.get("comment")?.as_str()?;
                let applied_in = event.get("applied_in")?.as_str()?;
                let target = comment_target(id);
                let Some(comment) = self.target_mut(&target) else {
                    return Some(Step::Missing(target));
                };
                comment.insert("applied_in".into(), applied_in.into());
                Some(Step::Applied)
            }
            _ => None,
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

    fn never_appeared(&self) -> Vec<Diagnostic> {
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

/// The definition a `define_tag` event adds: its payload, `defined_by` defaulting to the actor's name.
fn definition_of(event: &Value) -> Option<Value> {
    let mut definition = event.get("tag")?.as_object()?.clone();
    if !definition.contains_key("defined_by") {
        let name = event.get("actor")?.get("name")?.clone();
        definition.insert("defined_by".into(), name);
    }
    Some(Value::Object(definition))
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
