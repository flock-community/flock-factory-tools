//! The write check at the quiet point: deny rules are best effort inside a shell, this isn't.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::error::{Error, io};

/// Whether `path` (relative, `/`-separated) matches `pattern`: `**` is any number of path
/// segments, `*` any characters within one segment, `?` one character. Nothing else is special.
/// A pattern without a `/` matches at any depth; one with a `/`, `./x` included, is anchored at
/// the workspace root.
pub fn matches(pattern: &str, path: &str) -> bool {
    // Claude Code's path rules follow gitignore, where only a slash anchors a pattern.
    let anchored = pattern.contains('/');
    let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
    let mut pattern: Vec<&str> = pattern.split('/').collect();
    if !anchored {
        pattern.insert(0, "**");
    }
    let path: Vec<&str> = path.split('/').collect();
    segments(&pattern, &path)
}

fn segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| segments(rest, &path[skip..])),
        Some((first, rest)) => match path.split_first() {
            Some((segment, path_rest)) => {
                segment_matches(first.as_bytes(), segment.as_bytes()) && segments(rest, path_rest)
            }
            None => false,
        },
    }
}

fn segment_matches(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) => (0..=text.len()).any(|skip| segment_matches(rest, &text[skip..])),
        Some((b'?', rest)) => {
            // One character, not one byte.
            let width = text.first().map_or(0, |b| utf8_width(*b)).min(text.len());
            width > 0 && segment_matches(rest, &text[width..])
        }
        Some((c, rest)) => text.first() == Some(c) && segment_matches(rest, &text[1..]),
    }
}

fn utf8_width(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

/// The paths a worker may change: its `Edit(…)`/`Write(…)` allow patterns minus its
/// `Edit(…)`/`Write(…)` deny patterns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritePolicy {
    /// `write` from `worker.json`.
    pub write: Vec<String>,
    /// The `Edit(…)` and `Write(…)` deny patterns from `settings.json`.
    pub deny: Vec<String>,
}

impl WritePolicy {
    /// Reads `worker.json` and `settings.json` from a worker's synced directory,
    /// `<product-repo>/.factory/workers/<name>/`.
    pub fn load(worker_dir: &Path) -> Result<Self, Error> {
        let worker = read_json(&worker_dir.join("worker.json"))?;
        let settings = read_json(&worker_dir.join("settings.json"))?;
        let write = strings(&worker["write"]);
        let mut deny: Vec<String> = Vec::new();
        for rule in strings(&settings["permissions"]["deny"]) {
            if let Some(pattern) = write_pattern(&rule)
                && !deny.iter().any(|p| p == pattern)
            {
                deny.push(pattern.to_string());
            }
        }
        Ok(WritePolicy { write, deny })
    }

    /// Whether a changed path (relative to the workspace root) is one this worker may change.
    pub fn covers(&self, relative_path: &str) -> bool {
        self.write.iter().any(|p| matches(p, relative_path))
            && !self.deny.iter().any(|p| matches(p, relative_path))
    }
}

/// The pattern of an `Edit(<pattern>)` or `Write(<pattern>)` rule.
pub(crate) fn write_pattern(rule: &str) -> Option<&str> {
    ["Edit(", "Write("]
        .iter()
        .find_map(|prefix| rule.strip_prefix(prefix))
        .and_then(|rest| rest.strip_suffix(')'))
}

fn read_json(path: &Path) -> Result<Value, Error> {
    let text = fs::read_to_string(path).map_err(|e| io(path, e))?;
    serde_json::from_str(&text).map_err(|e| Error::Io(format!("{}: {e}", path.display())))
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}
