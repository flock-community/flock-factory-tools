//! The change ordered for reading (DESIGN §6), shared by the page and the GitHub export: where
//! each thread root belongs, each hunk's grade, and the groups the hunks fall into.

use std::cmp::Ordering;
use std::collections::BTreeMap;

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
    pub roots: Vec<Root<'a>>,
    pub hunks: Vec<HunkRef<'a>>,
    pub groups: Vec<Group>,
}

impl<'a> Reading<'a> {
    pub fn new(view: &'a Value, diff: Option<&'a UnifiedDiff>, tag: &'a str) -> Self {
        let roots = collect_roots(view, diff);
        let mut hunks = Vec::new();
        for (fi, file) in diff.into_iter().flat_map(|d| d.files.iter()).enumerate() {
            for (hi, data) in file.hunks.iter().enumerate() {
                let grade = roots
                    .iter()
                    .filter(|r| r.place == Place::Hunk(fi, hi) && is_open(r.comment))
                    .flat_map(|r| values(r.comment, tag))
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
        self.definition(id)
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

    pub fn meaning(&self, id: &str, value: f64) -> Option<&'a str> {
        let bands = self.bands(id);
        band_of(&bands, value).map(|i| bands[i].2)
    }

    /// The roots at `place`, in the log's order.
    pub fn roots_at(&self, place: Place) -> impl Iterator<Item = &Root<'a>> {
        self.roots.iter().filter(move |r| r.place == place)
    }

    pub fn is_grade(&self, root: &Root) -> bool {
        is_grade(root.comment, self.tag)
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
                note: format!("no {} value on an open thread", self.tag),
                hunks: ungraded,
            },
        );
        groups
    }
}

/// Whether a comment of a view is a grade (DESIGN §6): an open thread root with a value for
/// `tag`. One definition, so the page, the GitHub export and a run's counts agree.
pub fn is_grade(comment: &Value, tag: &str) -> bool {
    comment["reply_to"].is_null() && is_open(comment) && values(comment, tag).next().is_some()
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

pub(crate) fn is_open(c: &Value) -> bool {
    matches!(c["status"].as_str(), None | Some("open"))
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
