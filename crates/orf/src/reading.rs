//! The change ordered for reading (DESIGN §6), shared by the page and the GitHub export: where
//! each thread root belongs, each hunk's grade, and the groups the hunks fall into.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::diff::{DiffFile, Hunk, UnifiedDiff};

/// Where a thread root belongs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Whole,
    File,
    Hunk(usize, usize),
    Lost,
}

pub(crate) struct Root<'a> {
    pub comment: &'a Value,
    pub replies: Vec<&'a Value>,
    pub place: Place,
}

pub(crate) struct HunkRef<'a> {
    pub file: usize,
    pub hunk: usize,
    pub diff_file: &'a DiffFile,
    pub data: &'a Hunk,
    pub grade: Option<f64>,
}

pub(crate) struct Group {
    pub title: String,
    pub note: String,
    pub hunks: Vec<usize>,
}

pub(crate) struct Reading<'a> {
    pub view: &'a Value,
    pub tag: &'a str,
    /// The diff's head: tags of another head are stale.
    pub head: &'a str,
    pub roots: Vec<Root<'a>>,
    pub hunks: Vec<HunkRef<'a>>,
    pub groups: Vec<Group>,
}

impl<'a> Reading<'a> {
    pub fn new(view: &'a Value, diff: Option<&'a UnifiedDiff>, tag: &'a str) -> Self {
        let roots = collect_roots(view, diff);
        let head = text(&view["diff"], "head");
        let mut hunks = Vec::new();
        for (fi, file) in diff.into_iter().flat_map(|d| d.files.iter()).enumerate() {
            for (hi, data) in file.hunks.iter().enumerate() {
                let grade = roots
                    .iter()
                    .filter(|r| r.place == Place::Hunk(fi, hi) && is_annotation(r.comment))
                    .flat_map(|r| grades(r.comment, tag, head))
                    .map(|(_, v)| v)
                    .fold(None, |best: Option<f64>, v| {
                        Some(best.map_or(v, |b| b.max(v)))
                    });
                hunks.push(HunkRef {
                    file: fi,
                    hunk: hi,
                    diff_file: file,
                    data,
                    grade,
                });
            }
        }
        let mut reading = Reading {
            view,
            tag,
            head,
            roots,
            hunks,
            groups: Vec::new(),
        };
        reading.groups = reading.make_groups();
        reading
    }

    pub fn definition(&self, id: &str) -> Option<&'a Value> {
        items(&self.view["definitions"]["tags"]).find(|d| d["id"] == id)
    }

    /// The bands of `id`'s definition, as (min, max, meaning), in the log's order.
    pub fn bands(&self, id: &str) -> Vec<(f64, f64, &'a str)> {
        bands_of(self.view, id)
    }

    pub fn meaning(&self, id: &str, value: f64) -> Option<&'a str> {
        let bands = self.bands(id);
        band_of(&bands, value).map(|i| bands[i].2)
    }

    /// The roots at `place`, in the log's order.
    pub fn roots_at(&self, place: Place) -> impl Iterator<Item = &Root<'a>> {
        self.roots.iter().filter(move |r| r.place == place)
    }

    pub fn is_grade(&self, root: &Root) -> bool {
        is_grade(root.comment, self.tag, self.head)
    }

    /// Whether a root says something about the diff's head: a thread, or a current annotation.
    pub fn is_shown(&self, root: &Root) -> bool {
        !is_annotation(root.comment) || is_current(root.comment, self.head)
    }

    fn make_groups(&self) -> Vec<Group> {
        let bands = self.bands(self.tag);
        let ungraded: Vec<usize> = (0..self.hunks.len())
            .filter(|&i| self.hunks[i].grade.is_none())
            .collect();
        let graded = |keep: &dyn Fn(f64) -> bool| -> Vec<usize> {
            let mut list: Vec<usize> = (0..self.hunks.len())
                .filter(|&i| self.hunks[i].grade.is_some_and(keep))
                .collect();
            // Stable sort: equal values keep the diff's order.
            list.sort_by(|&a, &b| {
                let (a, b) = (self.hunks[a].grade, self.hunks[b].grade);
                b.partial_cmp(&a).unwrap_or(Ordering::Equal)
            });
            list
        };
        let mut groups = Vec::new();
        if bands.is_empty() {
            groups.push(Group {
                title: self.tag.to_string(),
                note: String::new(),
                hunks: graded(&|_| true),
            });
        } else {
            let mut order: Vec<usize> = (0..bands.len()).collect();
            order.sort_by(|&a, &b| {
                bands[b]
                    .0
                    .partial_cmp(&bands[a].0)
                    .unwrap_or(Ordering::Equal)
            });
            for i in order {
                let (min, max, meaning) = bands[i];
                groups.push(Group {
                    title: meaning.to_string(),
                    note: format!("{} {}–{}", self.tag, fmt_f64(min), fmt_f64(max)),
                    hunks: graded(&|v| band_of(&bands, v) == Some(i)),
                });
            }
            let outside = graded(&|v| band_of(&bands, v).is_none());
            if !outside.is_empty() {
                groups.push(Group {
                    title: format!("{} outside the bands", self.tag),
                    note: String::new(),
                    hunks: outside,
                });
            }
        }
        // Unknown is not low: hunks nobody graded come right after the highest group.
        groups.insert(
            1.min(groups.len()),
            Group {
                title: "Not graded".into(),
                note: format!("no {} grade of this head", self.tag),
                hunks: ungraded,
            },
        );
        groups
    }
}

/// Whether a comment of a view is a grade (DESIGN §6): an annotation with a value for `tag`
/// that is not stale, a stale grade being no grade. One definition, so the page, the GitHub
/// export and a run's counts agree.
pub fn is_grade(comment: &Value, tag: &str, head: &str) -> bool {
    is_annotation(comment) && grades(comment, tag, head).next().is_some()
}

/// A root comment with an empty `body` and no `kind`: it holds tags for its location and is
/// not a thread.
pub fn is_annotation(comment: &Value) -> bool {
    comment.as_object().is_some_and(crate::view::is_annotation)
}

/// Whether a thread is open: its `status` is not `resolved` or `wontfix`. An `orphaned` thread
/// lost its place, it was not dealt with, so it is open.
pub fn is_open(comment: &Value) -> bool {
    !matches!(comment["status"].as_str(), Some("resolved" | "wontfix"))
}

/// Whether a tag or review is of another head than `head`; a tag without `head` is not.
pub fn is_stale(item: &Value, head: &str) -> bool {
    item["head"].as_str().is_some_and(|h| h != head)
}

/// Whether an annotation says something about `head`: one of its tags is not stale.
pub fn is_current(annotation: &Value, head: &str) -> bool {
    items(&annotation["tags"]).any(|tag| !is_stale(tag, head))
}

/// What a reader derives from a view (the spec's table, the cases' `<name>.read.json`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Derived {
    /// Every review, in the view's order.
    pub reviews: Vec<ReviewState>,
    /// Every root comment, in the view's order.
    pub roots: Vec<RootState>,
    /// The tags of the diff, then of the reviews, then of the comments.
    pub tags: Vec<TagState>,
}

/// The states of a review.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ReviewState {
    /// The review's id.
    pub id: String,
    /// It looked at another head than the diff's.
    pub stale: bool,
    /// A later review in the view has an author of the same `name`.
    pub superseded: bool,
}

/// What a root comment is.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RootState {
    /// The comment's id.
    pub id: String,
    /// Thread or annotation, with its state.
    #[serde(flatten)]
    pub kind: RootKind,
}

/// A thread with whether it is open, or an annotation with whether it is current.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "is", rename_all = "lowercase")]
pub enum RootKind {
    /// A root that is not an annotation.
    Thread {
        /// Not `resolved` and not `wontfix`.
        open: bool,
    },
    /// A root with an empty `body` and no `kind`.
    Annotation {
        /// One of its tags is not stale.
        current: bool,
    },
}

/// The states of one tag.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TagState {
    /// The tag's target as an event names it: `diff`, `review:<id>` or `comment:<id>`.
    pub on: String,
    /// The tag id.
    pub id: String,
    /// Who applied it.
    pub by: String,
    /// It was given at another head than the diff's.
    pub stale: bool,
    /// The `meaning` of the first band of its definition that holds its value.
    pub band: Option<String>,
}

/// Derive the states of a view, which has no errors.
pub fn derive(view: &Value) -> Derived {
    let head = text(&view["diff"], "head");
    let reviews: Vec<&Value> = items(&view["reviews"]).collect();
    let comments: Vec<&Value> = items(&view["comments"]).collect();
    let name = |review: &Value| review["author"]["name"].clone();
    let review_states = reviews
        .iter()
        .enumerate()
        .map(|(i, review)| ReviewState {
            id: id_of(review),
            stale: is_stale(review, head),
            superseded: reviews[i + 1..]
                .iter()
                .any(|later| name(later) == name(review)),
        })
        .collect();
    let roots = comments
        .iter()
        .filter(|c| c["reply_to"].is_null())
        .map(|c| RootState {
            id: id_of(c),
            kind: if is_annotation(c) {
                RootKind::Annotation {
                    current: is_current(c, head),
                }
            } else {
                RootKind::Thread { open: is_open(c) }
            },
        })
        .collect();
    let on = std::iter::once(("diff".to_string(), view))
        .chain(reviews.iter().map(|r| (format!("review:{}", id_of(r)), *r)))
        .chain(
            comments
                .iter()
                .map(|c| (format!("comment:{}", id_of(c)), *c)),
        );
    let mut tags = Vec::new();
    for (on, item) in on {
        for tag in items(&item["tags"]) {
            let id = text(tag, "id");
            let band = tag["value"].as_f64().and_then(|value| {
                let bands = bands_of(view, id);
                band_of(&bands, value).map(|i| bands[i].2.to_string())
            });
            tags.push(TagState {
                on: on.clone(),
                id: id.to_string(),
                by: text(tag, "by").to_string(),
                stale: is_stale(tag, head),
                band,
            });
        }
    }
    Derived {
        reviews: review_states,
        roots,
        tags,
    }
}

/// The bands of `id`'s definition, as (min, max, meaning), in the log's order.
fn bands_of<'a>(view: &'a Value, id: &str) -> Vec<(f64, f64, &'a str)> {
    items(&view["definitions"]["tags"])
        .find(|d| d["id"] == id)
        .map(|d| {
            items(&d["bands"])
                .filter_map(|b| {
                    Some((
                        b["min"].as_f64()?,
                        b["max"].as_f64()?,
                        b["meaning"].as_str().unwrap_or(""),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn collect_roots<'a>(view: &'a Value, diff: Option<&UnifiedDiff>) -> Vec<Root<'a>> {
    let comments: Vec<&Value> = items(&view["comments"]).collect();
    let parent = |c: &Value| {
        c.get("reply_to")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let by_id: BTreeMap<String, &Value> = comments
        .iter()
        .filter_map(|c| Some((c["id"].as_str()?.to_string(), *c)))
        .collect();
    // A reply belongs to the root at the end of its `reply_to` chain; a broken or cyclic chain
    // has no root and is left out, as the view's validation already reports it.
    let root_of = |c: &'a Value| -> Option<&'a Value> {
        let mut current = c;
        for _ in 0..=comments.len() {
            match parent(current) {
                None => return Some(current),
                Some(p) => current = by_id.get(&p)?,
            }
        }
        None
    };
    let mut roots: Vec<Root> = comments
        .iter()
        .filter(|c| c.get("reply_to").is_none_or(Value::is_null))
        .map(|c| Root {
            comment: c,
            replies: Vec::new(),
            place: place(c, diff),
        })
        .collect();
    for c in comments.iter().filter(|c| parent(c).is_some()) {
        if let Some(root) = root_of(c)
            && let Some(r) = roots.iter_mut().find(|r| std::ptr::eq(r.comment, root))
        {
            r.replies.push(c);
        }
    }
    roots
}

fn place(c: &Value, diff: Option<&UnifiedDiff>) -> Place {
    let Some(path) = c["path"].as_str() else {
        return Place::Whole;
    };
    if c["status"] == "orphaned" {
        return Place::Lost;
    }
    let Some(diff) = diff else {
        return if c["line"].is_null() {
            Place::File
        } else {
            Place::Lost
        };
    };
    if c["line"].is_null() {
        return if diff.files_at(path).next().is_some() {
            Place::File
        } else {
            Place::Lost
        };
    }
    let (Some(side), Some(line)) = (c["side"].as_str(), c["line"].as_u64()) else {
        return Place::Lost;
    };
    for (fi, file) in diff.files.iter().enumerate() {
        if file.anchor_path() == Some(path)
            && let Some(hi) = file.hunk_at(side, line)
        {
            return Place::Hunk(fi, hi);
        }
    }
    Place::Lost
}

/// A file as a reader names it: `old → new` for a rename.
pub(crate) fn file_label(file: &DiffFile) -> String {
    match (&file.old_path, &file.new_path) {
        (Some(old), Some(new)) if old != new => format!("{old} → {new}"),
        _ => file.anchor_path().unwrap_or("").to_string(),
    }
}

pub(crate) fn band_of(bands: &[(f64, f64, &str)], value: f64) -> Option<usize> {
    let last = bands.len().checked_sub(1)?;
    bands.iter().enumerate().position(|(i, &(min, max, _))| {
        min <= value && (value < max || (i == last && value <= max))
    })
}

/// The tags with exactly this id that carry a number and are not stale.
pub(crate) fn grades<'v>(
    c: &'v Value,
    id: &'v str,
    head: &'v str,
) -> impl Iterator<Item = (&'v Value, f64)> + 'v {
    values(c, id).filter(move |(tag, _)| !is_stale(tag, head))
}

/// The tags with exactly this id that carry a number.
pub(crate) fn values<'v>(c: &'v Value, id: &'v str) -> impl Iterator<Item = (&'v Value, f64)> + 'v {
    items(&c["tags"])
        .filter(move |t| t["id"] == id)
        .filter_map(|t| Some((t, t["value"].as_f64()?)))
}

/// A number as the log wrote it, as far as JSON parsing keeps it.
pub(crate) fn raw_number(value: &Value, parsed: f64) -> String {
    if value.is_number() {
        value.to_string()
    } else {
        fmt_f64(parsed)
    }
}

pub(crate) fn fmt_f64(v: f64) -> String {
    serde_json::Number::from_f64(v).map_or_else(|| v.to_string(), |n| n.to_string())
}

pub(crate) fn items(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

pub(crate) fn text<'v>(item: &'v Value, key: &str) -> &'v str {
    item[key].as_str().unwrap_or("")
}

pub(crate) fn id_of(c: &Value) -> String {
    match &c["id"] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
