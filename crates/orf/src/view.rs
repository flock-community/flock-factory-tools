//! View validation: schema first, then the semantic rules and warnings.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Number, Value};

use crate::event::compare_numbers;
use crate::rule::{Diagnostic, Rule};

/// The core tags of ORF: they need no namespace and mean the same in every review.
pub const CORE_TAGS: [&str; 7] = [
    "assumption",
    "untested",
    "attention",
    "risk",
    "confidence",
    "noise",
    "unexamined",
];

/// What the core tag `id` means, in the words of the spec's table; none for another tag.
pub fn core_tag_meaning(id: &str) -> Option<&'static str> {
    Some(match id {
        "assumption" => "The author chose something the request does not say",
        "untested" => "No test covers this",
        "attention" => "How much a reviewer should look at this",
        "risk" => "How carefully a person should read this",
        "confidence" => "How sure its author is of what the item says",
        "noise" => "How little this added for its reader",
        "unexamined" => "Whoever applied it did not look at this",
        _ => return None,
    })
}

#[test]
fn every_core_tag_has_a_meaning() {
    assert!(CORE_TAGS.iter().all(|id| core_tag_meaning(id).is_some()));
    assert_eq!(core_tag_meaning("perf/slow"), None);
}

// The ✓ rows of the spec's Comments table.
const ROOT_ONLY: [&str; 10] = [
    "review_id",
    "blocking",
    "path",
    "side",
    "line",
    "start_side",
    "start_line",
    "selected_text",
    "status",
    "status_reason",
];

// What an annotation may not carry: the fields that only make sense on a thread.
const THREAD_ONLY: [&str; 7] = [
    "review_id",
    "blocking",
    "to",
    "status",
    "status_reason",
    "suggestion",
    "applied_in",
];

/// Validate a view; a view that fails the schema is reported once and not checked further.
pub fn validate_view(view: &Value) -> Vec<Diagnostic> {
    let schema = crate::schema::validate_view_schema(view);
    if !schema.is_empty() {
        let each: Vec<String> = schema
            .iter()
            .map(|d| format!("at {}: {}", d.at, d.message))
            .collect();
        return vec![diagnostic(Rule::ViewSchema, "/".into(), each.join("; "))];
    }
    let mut out = Vec::new();
    let reviews = objects(view.get("reviews"));
    let comments = objects(view.get("comments"));
    let definitions = objects(view.get("definitions").and_then(|d| d.get("tags")));

    let review_ids = check_unique(
        &reviews,
        "/reviews",
        "review",
        Rule::DuplicateReviewId,
        &mut out,
    );
    let comment_index = check_unique(
        &comments,
        "/comments",
        "comment",
        Rule::DuplicateCommentId,
        &mut out,
    );
    check_references(&comments, &review_ids, &comment_index, &mut out);
    let roots = thread_roots(&comments, &comment_index, &mut out);
    check_replies(&comments, &comment_index, &roots, &mut out);
    check_definitions(&definitions, &mut out);
    let defined: HashSet<&str> = definitions.iter().filter_map(|d| str_of(d, "id")).collect();
    check_tags(view, &reviews, &comments, &defined, &mut out);
    check_reviews(view, &reviews, &mut out);
    check_wontfix(&comments, &mut out);
    out
}

fn objects(list: Option<&Value>) -> Vec<&Map<String, Value>> {
    list.and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

fn str_of<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

/// A field set to `null` is treated as absent, as the spec does for the fields that allow it.
pub(crate) fn present(object: &Map<String, Value>, key: &str) -> bool {
    object.get(key).is_some_and(|v| !v.is_null())
}

/// A root comment with an empty `body` and no `kind`: it holds tags, it is not a thread.
pub(crate) fn is_annotation(comment: &Map<String, Value>) -> bool {
    !present(comment, "reply_to")
        && comment.get("body").and_then(Value::as_str) == Some("")
        && !comment.contains_key("kind")
}

/// The "root only" fields a reply carries.
pub(crate) fn root_only_fields(reply: &Map<String, Value>) -> Vec<&'static str> {
    ROOT_ONLY
        .into_iter()
        .filter(|field| present(reply, field))
        .collect()
}

/// The thread fields an annotation carries.
pub(crate) fn thread_fields(annotation: &Map<String, Value>) -> Vec<&'static str> {
    THREAD_ONLY
        .into_iter()
        .filter(|field| present(annotation, field))
        .collect()
}

/// `start_line` and `line` on one side, the start after the end.
pub(crate) fn starts_after_line(comment: &Map<String, Value>) -> Option<(&Number, &Number)> {
    let start = comment.get("start_line").and_then(Value::as_number)?;
    let line = comment.get("line").and_then(Value::as_number)?;
    let after = compare_numbers(start, line).is_some_and(Ordering::is_gt);
    (after && comment.get("start_side") == comment.get("side")).then_some((start, line))
}

fn diagnostic(rule: Rule, at: String, message: String) -> Diagnostic {
    Diagnostic { rule, at, message }
}

/// Reports every later occurrence of an id; the index maps each id to its first occurrence.
fn check_unique<'a>(
    items: &[&'a Map<String, Value>],
    base: &str,
    noun: &str,
    rule: Rule,
    out: &mut Vec<Diagnostic>,
) -> HashMap<&'a str, usize> {
    let mut first = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        let Some(id) = str_of(item, "id") else {
            continue;
        };
        if let Some(earlier) = first.get(id) {
            out.push(diagnostic(
                rule,
                format!("{base}/{i}"),
                format!("{noun} id `{id}` is already used at {base}/{earlier}."),
            ));
        } else {
            first.insert(id, i);
        }
    }
    first
}

fn check_references(
    comments: &[&Map<String, Value>],
    review_ids: &HashMap<&str, usize>,
    comment_index: &HashMap<&str, usize>,
    out: &mut Vec<Diagnostic>,
) {
    for (i, c) in comments.iter().enumerate() {
        let id = str_of(c, "id").unwrap_or("?");
        if let Some(parent) = str_of(c, "reply_to")
            && !comment_index.contains_key(parent)
        {
            out.push(diagnostic(
                Rule::ReplyToMissing,
                format!("/comments/{i}/reply_to"),
                format!("comment `{id}` replies to `{parent}`, which is not a comment."),
            ));
        }
        if let Some(review) = str_of(c, "review_id")
            && !review_ids.contains_key(review)
        {
            out.push(diagnostic(
                Rule::ReviewIdMissing,
                format!("/comments/{i}/review_id"),
                format!("comment `{id}` belongs to review `{review}`, which is not a review."),
            ));
        }
    }
}

#[derive(Clone, Copy)]
enum Walk {
    Unvisited,
    OnPath,
    Done(Option<usize>),
}

/// The root index of every comment, `None` when its `reply_to` chain dangles or loops.
/// Iterative and memoised: each comment is walked once, so long chains neither recurse nor
/// go quadratic. Each cycle is reported once, at its member listed first in `comments`.
fn thread_roots(
    comments: &[&Map<String, Value>],
    index: &HashMap<&str, usize>,
    out: &mut Vec<Diagnostic>,
) -> Vec<Option<usize>> {
    let mut state = vec![Walk::Unvisited; comments.len()];
    for start in 0..comments.len() {
        let mut path = Vec::new();
        let mut current = start;
        let root = loop {
            match state[current] {
                Walk::Done(root) => break root,
                Walk::OnPath => {
                    let from = path.iter().position(|&p| p == current).unwrap_or(0);
                    report_cycle(comments, &path[from..], out);
                    break None;
                }
                Walk::Unvisited => {
                    state[current] = Walk::OnPath;
                    path.push(current);
                    match str_of(comments[current], "reply_to") {
                        None => break Some(current),
                        Some(parent) => match index.get(parent) {
                            Some(&next) => current = next,
                            None => break None,
                        },
                    }
                }
            }
        };
        for p in path {
            state[p] = Walk::Done(root);
        }
    }
    state
        .into_iter()
        .map(|s| match s {
            Walk::Done(root) => root,
            Walk::Unvisited | Walk::OnPath => None,
        })
        .collect()
}

fn report_cycle(comments: &[&Map<String, Value>], cycle: &[usize], out: &mut Vec<Diagnostic>) {
    let Some(offset) = (0..cycle.len()).min_by_key(|&k| cycle[k]) else {
        return;
    };
    let ids: Vec<String> = (0..cycle.len())
        .map(|k| cycle[(offset + k) % cycle.len()])
        .chain(std::iter::once(cycle[offset]))
        .map(|i| format!("`{}`", str_of(comments[i], "id").unwrap_or("?")))
        .collect();
    out.push(diagnostic(
        Rule::ReplyToCycle,
        format!("/comments/{}/reply_to", cycle[offset]),
        format!("reply_to forms a cycle: {}.", ids.join(" -> ")),
    ));
}

fn check_replies(
    comments: &[&Map<String, Value>],
    index: &HashMap<&str, usize>,
    roots: &[Option<usize>],
    out: &mut Vec<Diagnostic>,
) {
    for (i, c) in comments.iter().enumerate() {
        let id = str_of(c, "id").unwrap_or("?");
        if present(c, "reply_to") {
            for field in root_only_fields(c) {
                out.push(diagnostic(
                    Rule::RootOnlyFieldOnReply,
                    format!("/comments/{i}/{field}"),
                    format!("reply `{id}` carries `{field}`, which only a thread root may."),
                ));
            }
            if let Some(parent) = str_of(c, "reply_to")
                && let Some(&p) = index.get(parent)
                && is_annotation(comments[p])
            {
                out.push(diagnostic(
                    Rule::ReplyToAnnotation,
                    format!("/comments/{i}/reply_to"),
                    format!("comment `{id}` replies to `{parent}`, an annotation, which cannot be replied to."),
                ));
            }
        } else if is_annotation(c) {
            for field in thread_fields(c) {
                out.push(diagnostic(
                    Rule::ThreadFieldOnAnnotation,
                    format!("/comments/{i}/{field}"),
                    format!("annotation `{id}` carries `{field}`, which only a thread may."),
                ));
            }
        }
        if let Some((start, line)) = starts_after_line(c) {
            out.push(diagnostic(
                Rule::StartLineAfterLine,
                format!("/comments/{i}/start_line"),
                format!(
                    "comment `{id}` starts at line {start}, after its line {line} on the same side."
                ),
            ));
        }
        if present(c, "suggestion")
            && let Some(root) = roots[i]
            && !present(comments[root], "line")
            && !is_annotation(comments[root])
        {
            let root_id = str_of(comments[root], "id").unwrap_or("?");
            let message = if root == i {
                format!("comment `{id}` has a suggestion but no line.")
            } else {
                format!("comment `{id}` has a suggestion but its root `{root_id}` has no line.")
            };
            out.push(diagnostic(
                Rule::SuggestionWithoutLine,
                format!("/comments/{i}/suggestion"),
                message,
            ));
        }
    }
}

fn check_definitions(definitions: &[&Map<String, Value>], out: &mut Vec<Diagnostic>) {
    check_unique(
        definitions,
        "/definitions/tags",
        "tag definition",
        Rule::TagDefinedTwice,
        out,
    );
    for (j, definition) in definitions.iter().enumerate() {
        out.extend(check_bands(definition, &format!("/definitions/tags/{j}")));
    }
}

/// The band rules of one definition, errors and warnings, with pointers under `base`.
pub(crate) fn check_bands(definition: &Map<String, Value>, base: &str) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let id = str_of(definition, "id").unwrap_or("?");
    let missing = Number::from(0);
    let listed = objects(definition.get("bands"));
    let bands: Vec<(&Number, &Number)> = listed
        .iter()
        .map(|b| {
            let num = |k: &str| b.get(k).and_then(Value::as_number).unwrap_or(&missing);
            (num("min"), num("max"))
        })
        .collect();
    let compare = |a: &Number, b: &Number| compare_numbers(a, b).unwrap_or(Ordering::Equal);
    let band = |k: usize| format!("{base}/bands/{k}");
    for (k, &(min, max)) in bands.iter().enumerate() {
        if compare(min, max).is_ge() {
            out.push(diagnostic(
                Rule::BandMinNotBelowMax,
                band(k),
                format!("band {k} of tag `{id}` has min {min} not below max {max}."),
            ));
        }
        if k > 0 && compare(min, bands[k - 1].0).is_lt() {
            out.push(diagnostic(
                Rule::BandsUnsorted,
                band(k),
                format!(
                    "band {k} of tag `{id}` starts at {min}, before band {} at {}.",
                    k - 1,
                    bands[k - 1].0
                ),
            ));
        }
    }
    // Overlap and gap are judged in `min` order, so an unsorted list is not also reported
    // for gaps that sorting would close.
    let mut order: Vec<usize> = (0..bands.len()).collect();
    order.sort_by(|&a, &b| compare(bands[a].0, bands[b].0));
    for pair in order.windows(2) {
        let (previous, k) = (pair[0], pair[1]);
        let (min, prev_max) = (bands[k].0, bands[previous].1);
        if compare(min, prev_max).is_lt() {
            out.push(diagnostic(
                Rule::BandsOverlap,
                band(k),
                format!("band {k} of tag `{id}` starts at {min}, inside band {previous} which ends at {prev_max}."),
            ));
        } else if compare(min, prev_max).is_gt() {
            out.push(diagnostic(
                Rule::BandGap,
                band(k),
                format!("tag `{id}` has no band from {prev_max} to {min}, between bands {previous} and {k}."),
            ));
        }
    }
    out
}

/// Pointer to a tag list, a name for the item it is on, and its tags.
type TagList<'a> = (String, String, Vec<&'a Map<String, Value>>);

/// Every tag list in the view with its pointer and a name for its item, in document order.
fn tag_lists<'a>(
    view: &'a Value,
    reviews: &[&'a Map<String, Value>],
    comments: &[&'a Map<String, Value>],
) -> Vec<TagList<'a>> {
    let mut lists = vec![(
        "/tags".to_string(),
        "the diff".to_string(),
        objects(view.get("tags")),
    )];
    for (base, noun, items) in [
        ("/reviews", "review", reviews),
        ("/comments", "comment", comments),
    ] {
        for (i, item) in items.iter().enumerate() {
            let id = str_of(item, "id").unwrap_or("?");
            lists.push((
                format!("{base}/{i}/tags"),
                format!("{noun} `{id}`"),
                objects(item.get("tags")),
            ));
        }
    }
    lists
}

fn check_tags(
    view: &Value,
    reviews: &[&Map<String, Value>],
    comments: &[&Map<String, Value>],
    defined: &HashSet<&str>,
    out: &mut Vec<Diagnostic>,
) {
    // The spec's tag warnings are about an id, so each id is reported once, at its first use.
    let mut warned = HashSet::new();
    for (base, item, tags) in tag_lists(view, reviews, comments) {
        let mut applied = HashSet::new();
        for (k, tag) in tags.iter().enumerate() {
            let (Some(id), Some(by)) = (str_of(tag, "id"), str_of(tag, "by")) else {
                continue;
            };
            let at = format!("{base}/{k}");
            if !applied.insert((id, by)) {
                out.push(diagnostic(
                    Rule::TagAppliedTwice,
                    at.clone(),
                    format!("`{by}` applies tag `{id}` to {item} more than once."),
                ));
            }
            if !warned.insert(id.to_string()) {
                continue;
            }
            if !defined.contains(id) {
                out.push(diagnostic(
                    Rule::TagUndefined,
                    at.clone(),
                    format!("tag `{id}` has no definition."),
                ));
            }
            if !id.contains('/') && !CORE_TAGS.contains(&id) {
                out.push(diagnostic(
                    Rule::TagNotNamespacedOrCore,
                    at,
                    format!("tag `{id}` is neither namespaced nor a core tag."),
                ));
            }
        }
    }
}

fn check_reviews(view: &Value, reviews: &[&Map<String, Value>], out: &mut Vec<Diagnostic>) {
    let Some(head) = view
        .get("diff")
        .and_then(|d| d.get("head"))
        .and_then(Value::as_str)
    else {
        return;
    };
    for (i, review) in reviews.iter().enumerate() {
        if let Some(seen) = str_of(review, "head")
            && seen != head
        {
            let id = str_of(review, "id").unwrap_or("?");
            out.push(diagnostic(
                Rule::StaleReview,
                format!("/reviews/{i}"),
                format!("review `{id}` looked at `{seen}`, but the diff head is now `{head}`."),
            ));
        }
    }
}

fn check_wontfix(comments: &[&Map<String, Value>], out: &mut Vec<Diagnostic>) {
    for (i, c) in comments.iter().enumerate() {
        // A blank reason says nothing, so it counts as no reason.
        let has_reason = str_of(c, "status_reason")
            .is_some_and(|r| !r.trim_matches([' ', '\t', '\n', '\r']).is_empty());
        if str_of(c, "status") == Some("wontfix") && !has_reason {
            let id = str_of(c, "id").unwrap_or("?");
            out.push(diagnostic(
                Rule::WontfixWithoutReason,
                format!("/comments/{i}"),
                format!("comment `{id}` is wontfix without a status_reason."),
            ));
        }
    }
}
