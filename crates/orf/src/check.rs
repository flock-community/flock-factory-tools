//! Gate checks over a view: open blocking threads, tag thresholds and tag presence (Open
//! Factory Profile §2).

use std::fmt;

use serde_json::Value;

use crate::reading::{is_annotation, is_open, is_stale};

/// Why a [`tag_below`] check failed.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// One tag whose value is not below the threshold.
    NotBelow {
        /// Where the tag is, in event-target form: `diff` or `comment:<id>`.
        on: String,
        /// The tag id.
        id: String,
        /// Who applied it.
        by: String,
        /// Its value.
        value: f64,
    },
    /// The tag has no value where values count, so nothing says it is below.
    NoValue {
        /// The tag id.
        id: String,
    },
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotBelow { on, id, by, value } => write!(f, "{id} by {by} on {on} is {value}"),
            Self::NoValue { id } => {
                write!(
                    f,
                    "{id} has no value of this head on the diff or an annotation, nor on an open thread"
                )
            }
        }
    }
}

/// Ids of open thread roots with `blocking: true`. An `orphaned` thread is open: a finding that
/// lost its place has not been dealt with.
pub fn no_open_blocking(view: &Value) -> Vec<String> {
    open_roots(view)
        .filter(|root| root["blocking"] == true)
        .filter_map(|root| root["id"].as_str().map(str::to_string))
        .collect()
}

/// Empty when the tag with exactly this `id` has at least one value and every value is strictly
/// below `value`, from every `by`: on the diff and on annotations, the tags of the diff's head
/// (a stale grade is no grade); on open thread roots, every tag. Tags on replies, reviews and
/// closed threads don't count, and neither does a tag without a value.
pub fn tag_below(view: &Value, id: &str, value: f64) -> Vec<Failure> {
    let head = view["diff"]["head"].as_str().unwrap_or_default();
    let current = move |tag: &&Value| !is_stale(tag, head);
    let diff = tags(view)
        .filter(current)
        .map(|tag| ("diff".to_string(), tag));
    let roots = items(&view["comments"])
        .filter(|c| c["reply_to"].is_null())
        .flat_map(move |root| {
            let on = format!("comment:{}", root["id"].as_str().unwrap_or_default());
            let annotation = is_annotation(root);
            let counted = annotation || is_open(root);
            tags(root)
                .filter(move |tag| counted && (!annotation || current(tag)))
                .map(move |tag| (on.clone(), tag))
        });
    let values: Vec<_> = diff
        .chain(roots)
        .filter(|(_, tag)| tag["id"] == id)
        .filter_map(|(on, tag)| Some((on, tag, tag["value"].as_f64()?)))
        .collect();
    if values.is_empty() {
        return vec![Failure::NoValue { id: id.to_string() }];
    }
    values
        .into_iter()
        .filter(|(_, _, found)| *found >= value)
        .map(|(on, tag, found)| Failure::NotBelow {
            on,
            id: id.to_string(),
            by: tag["by"].as_str().unwrap_or_default().to_string(),
            value: found,
        })
        .collect()
}

/// Whether the tag with exactly this `id` has at least one value where [`tag_below`] reads
/// values.
pub fn has_tag(view: &Value, id: &str) -> bool {
    !matches!(
        tag_below(view, id, f64::INFINITY).as_slice(),
        [Failure::NoValue { .. }]
    )
}

/// Open thread roots; annotations are not threads.
fn open_roots(view: &Value) -> impl Iterator<Item = &Value> {
    items(&view["comments"]).filter(|comment| {
        comment["reply_to"].is_null() && !is_annotation(comment) && is_open(comment)
    })
}

fn tags(item: &Value) -> impl Iterator<Item = &Value> {
    items(&item["tags"])
}

fn items(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}
