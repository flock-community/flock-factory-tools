//! Unified diff parsing and the anchor check against it.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::event::whole_number;
use crate::rule::{Diagnostic, Rule};
use crate::view::{is_annotation, present};

/// The files of a git unified diff, each with its hunks and the lines they show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnifiedDiff {
    /// Files in diff order.
    pub files: Vec<DiffFile>,
}

/// One file of a [`UnifiedDiff`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffFile {
    /// Path before the change; `None` for an added file.
    pub old_path: Option<String>,
    /// Path after the change; `None` for a deleted file.
    pub new_path: Option<String>,
    /// Old-side (`LEFT`) line numbers in a hunk: context and removed lines.
    pub left: BTreeSet<u64>,
    /// New-side (`RIGHT`) line numbers in a hunk: context and added lines.
    pub right: BTreeSet<u64>,
    /// Hunks in diff order; none for a binary file or a pure rename.
    pub hunks: Vec<Hunk>,
}

/// One hunk of a [`DiffFile`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hunk {
    /// The `@@ -a,b +c,d @@ section` line as written.
    pub header: String,
    /// First old-side line.
    pub old_start: u64,
    /// Old-side lines the hunk declares.
    pub old_count: u64,
    /// First new-side line.
    pub new_start: u64,
    /// New-side lines the hunk declares.
    pub new_count: u64,
    /// The text after the second `@@` (usually the enclosing function), without its leading space.
    pub section: String,
    /// The body, in order.
    pub lines: Vec<HunkLine>,
}

/// One line of a [`Hunk`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HunkLine {
    /// What the line's prefix says.
    pub kind: LineKind,
    /// Old-side (`LEFT`) number: context and removed lines.
    pub old: Option<u64>,
    /// New-side (`RIGHT`) number: context and added lines.
    pub new: Option<u64>,
    /// The line without its one-character prefix.
    pub text: String,
}

/// The kind of a [`HunkLine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    /// ` `, on both sides.
    Context,
    /// `-`, old side only.
    Removed,
    /// `+`, new side only.
    Added,
    /// `\ No newline at end of file`: belongs to the line before it, on no side.
    NoNewline,
}

/// One hunk of a [`UnifiedDiff`], with its place in it.
#[derive(Clone, Copy, Debug)]
pub struct HunkAt<'a> {
    /// Its file's index in [`UnifiedDiff::files`].
    pub file: usize,
    /// Its index in the file's hunks.
    pub hunk: usize,
    /// The file's [`DiffFile::anchor_path`].
    pub path: &'a str,
    /// The file.
    pub diff_file: &'a DiffFile,
    /// The hunk.
    pub data: &'a Hunk,
}

impl Hunk {
    /// The body as the diff shows it: every line with its mark, joined by line feeds.
    pub fn text(&self) -> String {
        let lines: Vec<String> = self
            .lines
            .iter()
            .map(|line| {
                let mark = match line.kind {
                    LineKind::Context => " ",
                    LineKind::Removed => "-",
                    LineKind::Added => "+",
                    LineKind::NoNewline => "\\ ",
                };
                format!("{mark}{}", line.text)
            })
            .collect();
        lines.join("\n")
    }

    /// Whether this hunk shows `line` on `side` (`LEFT` or `RIGHT`).
    pub fn contains(&self, side: &str, line: u64) -> bool {
        self.lines.iter().any(|l| match side {
            "LEFT" => l.old == Some(line),
            "RIGHT" => l.new == Some(line),
            _ => false,
        })
    }
}

impl DiffFile {
    /// The path ORF comments use for this file: the new path, or the old one for a deleted file.
    pub fn anchor_path(&self) -> Option<&str> {
        self.new_path.as_deref().or(self.old_path.as_deref())
    }

    /// Index of the hunk that shows `line` on `side`.
    pub fn hunk_at(&self, side: &str, line: u64) -> Option<usize> {
        self.hunks.iter().position(|h| h.contains(side, line))
    }

    /// Whether the diff shows the file has no such line: any line on the old side of an added
    /// file or the new side of a deleted one, and a line after the last line of either. The
    /// diff shows all of such a file; of any other file it shows only its hunks.
    fn lacks(&self, side: &str, line: u64) -> bool {
        let shown = match (self.old_path.is_none(), self.new_path.is_none(), side) {
            (true, _, "LEFT") | (_, true, "RIGHT") => return true,
            (true, _, "RIGHT") => &self.right,
            (_, true, "LEFT") => &self.left,
            _ => return false,
        };
        // Without hunks (binary, empty) the diff does not show how long the file is.
        !self.hunks.is_empty() && shown.last().is_none_or(|last| line > *last)
    }

    /// The text of the lines from `start` to `end`, each `(side, line)`, when the diff shows
    /// every one of them: on one side, that side's lines; from one side to the other, the rows
    /// of one hunk as the diff lists them. Joined by line feeds, without the marker column.
    fn anchored_text(&self, start: (&str, u64), end: (&str, u64)) -> Option<String> {
        let rows = || {
            self.hunks
                .iter()
                .flat_map(|h| h.lines.iter())
                .filter(|l| l.kind != LineKind::NoNewline)
        };
        let number = |line: &HunkLine, side: &str| match side {
            "LEFT" => line.old,
            "RIGHT" => line.new,
            _ => None,
        };
        if start.0 == end.0 {
            let side = end.0;
            let text = (start.1..=end.1)
                .map(|n| {
                    rows()
                        .find(|l| number(l, side) == Some(n))
                        .map(|l| l.text.as_str())
                })
                .collect::<Option<Vec<&str>>>()?;
            return Some(text.join("\n"));
        }
        self.hunks.iter().find_map(|hunk| {
            let rows: Vec<&HunkLine> = hunk
                .lines
                .iter()
                .filter(|l| l.kind != LineKind::NoNewline)
                .collect();
            let first = rows
                .iter()
                .position(|l| number(l, start.0) == Some(start.1))?;
            let last = rows.iter().position(|l| number(l, end.0) == Some(end.1))?;
            (first <= last).then(|| {
                rows[first..=last]
                    .iter()
                    .map(|l| l.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        })
    }
}

impl UnifiedDiff {
    /// Every hunk, in diff order. The one reading of a diff's hunks: the checks, the page and
    /// a run's inputs all go through here, so they mean the same hunks.
    pub fn hunks(&self) -> impl Iterator<Item = HunkAt<'_>> {
        self.files.iter().enumerate().flat_map(|(file, diff_file)| {
            diff_file
                .hunks
                .iter()
                .enumerate()
                .map(move |(hunk, data)| HunkAt {
                    file,
                    hunk,
                    path: diff_file.anchor_path().unwrap_or_default(),
                    diff_file,
                    data,
                })
        })
    }

    /// Files whose [`DiffFile::anchor_path`] is `path`.
    pub fn files_at<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a DiffFile> + 'a {
        self.files
            .iter()
            .filter(move |f| f.anchor_path() == Some(path))
    }

    /// The (file, hunk) indices of the hunk that shows `line` on `side` of `path`.
    pub fn hunk_of(&self, path: &str, side: &str, line: u64) -> Option<(usize, usize)> {
        self.files.iter().enumerate().find_map(|(fi, f)| {
            if f.anchor_path() != Some(path) {
                return None;
            }
            f.hunk_at(side, line).map(|hi| (fi, hi))
        })
    }
}

#[derive(Default)]
struct FileBuilder {
    git: bool,
    header_old: Option<String>,
    header_new: Option<String>,
    // Outer `Some` = stated explicitly; inner `None` = `/dev/null`.
    old: Option<Option<String>>,
    new: Option<Option<String>>,
    created: bool,
    deleted: bool,
    has_minus_plus: bool,
    has_hunks: bool,
    binary: bool,
    left: BTreeSet<u64>,
    right: BTreeSet<u64>,
    hunks: Vec<Hunk>,
}

impl FileBuilder {
    fn finish(self, files: &mut Vec<DiffFile>) {
        let old_path = if self.created {
            None
        } else {
            self.old.unwrap_or(self.header_old)
        };
        let new_path = if self.deleted {
            None
        } else {
            self.new.unwrap_or(self.header_new)
        };
        if old_path.is_some() || new_path.is_some() {
            files.push(DiffFile {
                old_path,
                new_path,
                left: self.left,
                right: self.right,
                hunks: self.hunks,
            });
        }
    }
}

/// Parse a git unified diff (or a plain `diff -u`); errors name the 1-based line.
pub fn parse_unified_diff(text: &str) -> Result<UnifiedDiff, String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut files = Vec::new();
    let mut current: Option<FileBuilder> = None;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let n = i + 1;
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(done) = current.take() {
                done.finish(&mut files);
            }
            let (header_old, header_new) = git_header_paths(rest, n)?;
            current = Some(FileBuilder {
                git: true,
                header_old,
                header_new,
                ..FileBuilder::default()
            });
            i += 1;
            continue;
        }
        if current.as_ref().is_some_and(|b| b.binary) {
            i += 1;
            continue;
        }
        // Only a `---` directly followed by `+++` starts a file, so a commit message or
        // diffstat separator before the first file is not taken for one.
        if let (Some(minus), Some(plus)) = (
            line.strip_prefix("--- "),
            lines.get(i + 1).and_then(|l| l.strip_prefix("+++ ")),
        ) {
            let joins_git_header = current
                .as_ref()
                .is_some_and(|b| b.git && !b.has_minus_plus && !b.has_hunks);
            if !joins_git_header && let Some(done) = current.take() {
                done.finish(&mut files);
            }
            let b = current.get_or_insert_with(FileBuilder::default);
            b.old = Some(header_path(minus, "a/", n)?);
            b.new = Some(header_path(plus, "b/", n + 1)?);
            b.has_minus_plus = true;
            i += 2;
            continue;
        }
        let Some(b) = current.as_mut() else {
            i += 1;
            continue;
        };
        if line.starts_with("@@") {
            i = read_hunk(&lines, i, b)?;
            continue;
        }
        if b.git && !b.has_minus_plus && !b.has_hunks {
            if let Some(p) = line
                .strip_prefix("rename from ")
                .or_else(|| line.strip_prefix("copy from "))
            {
                b.old = Some(Some(plain_path(p, n)?));
            } else if let Some(p) = line
                .strip_prefix("rename to ")
                .or_else(|| line.strip_prefix("copy to "))
            {
                b.new = Some(Some(plain_path(p, n)?));
            } else if line.starts_with("new file mode ") {
                b.created = true;
            } else if line.starts_with("deleted file mode ") {
                b.deleted = true;
            } else if line == "GIT binary patch" {
                b.binary = true;
            }
        }
        i += 1;
    }
    if let Some(done) = current.take() {
        done.finish(&mut files);
    }
    Ok(UnifiedDiff { files })
}

/// Reads the hunk whose header is at `lines[start]`; returns the index after its body.
fn read_hunk(lines: &[&str], start: usize, b: &mut FileBuilder) -> Result<usize, String> {
    let header_n = start + 1;
    let (mut old_line, old_count, mut new_line, new_count, section) = hunk_header(lines[start])
        .ok_or_else(|| {
            format!("line {header_n}: malformed hunk header, expected `@@ -a,b +c,d @@`.")
        })?;
    b.has_hunks = true;
    let mut hunk = Hunk {
        header: lines[start].to_string(),
        old_start: old_line,
        old_count,
        new_start: new_line,
        new_count,
        section: section.strip_prefix(' ').unwrap_or(section).to_string(),
        lines: Vec::new(),
    };
    let (mut old_left, mut new_left) = (old_count, new_count);
    let mut i = start + 1;
    // The declared counts, not the line prefixes, decide where the hunk ends: a removed
    // `-- x` line reads as `--- x` and must not end it.
    while old_left > 0 || new_left > 0 {
        let Some(line) = lines.get(i) else {
            return Err(format!(
                "line {header_n}: the hunk declares {old_count} old and {new_count} new lines but the diff ends with {old_left} old and {new_left} new lines missing."
            ));
        };
        let kind = match line.as_bytes().first() {
            // An empty line is a context line whose single space was stripped.
            None | Some(b' ') if old_left > 0 && new_left > 0 => {
                b.left.insert(old_line);
                b.right.insert(new_line);
                old_left -= 1;
                new_left -= 1;
                Some((LineKind::Context, Some(old_line), Some(new_line)))
            }
            Some(b'-') if old_left > 0 => {
                b.left.insert(old_line);
                old_left -= 1;
                Some((LineKind::Removed, Some(old_line), None))
            }
            Some(b'+') if new_left > 0 => {
                b.right.insert(new_line);
                new_left -= 1;
                Some((LineKind::Added, None, Some(new_line)))
            }
            Some(b'\\') => Some((LineKind::NoNewline, None, None)),
            _ => None,
        };
        let Some((kind, old, new)) = kind else {
            return Err(format!(
                "line {}: this line does not fit the hunk declared at line {header_n}, which still expects {old_left} old and {new_left} new lines.",
                i + 1
            ));
        };
        if old.is_some() {
            old_line = old_line.saturating_add(1);
        }
        if new.is_some() {
            new_line = new_line.saturating_add(1);
        }
        let text = line.get(1..).unwrap_or_default();
        let text = match kind {
            LineKind::NoNewline => text.strip_prefix(' ').unwrap_or(text),
            _ => text,
        };
        hunk.lines.push(HunkLine {
            kind,
            old,
            new,
            text: text.to_string(),
        });
        i += 1;
    }
    // A `\ No newline` after the last counted line still belongs to this hunk.
    while let Some(line) = lines.get(i).filter(|l| l.starts_with('\\')) {
        let text = &line[1..];
        hunk.lines.push(HunkLine {
            kind: LineKind::NoNewline,
            old: None,
            new: None,
            text: text.strip_prefix(' ').unwrap_or(text).to_string(),
        });
        i += 1;
    }
    b.hunks.push(hunk);
    Ok(i)
}

/// `@@ -a[,b] +c[,d] @@ section` → (a, b, c, d, " section"); a missing count is 1.
fn hunk_header(line: &str) -> Option<(u64, u64, u64, u64, &str)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, section) = rest.split_once(" @@")?;
    let (a, b) = range(old)?;
    let (c, d) = range(new)?;
    Some((a, b, c, d, section))
}

fn range(text: &str) -> Option<(u64, u64)> {
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    Some((number(start)?, number(count)?))
}

fn number(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A `---`/`+++` path: quoted or up to a tab (timestamps follow one), `/dev/null` → `None`.
fn header_path(raw: &str, prefix: &str, n: usize) -> Result<Option<String>, String> {
    let name = if raw.starts_with('"') {
        unquote(raw, n)?.0
    } else {
        raw.split('\t').next().unwrap_or(raw).to_string()
    };
    if name == "/dev/null" {
        return Ok(None);
    }
    Ok(Some(match name.strip_prefix(prefix) {
        Some(stripped) => stripped.to_string(),
        None => name,
    }))
}

/// A `rename`/`copy` path: no prefix, possibly quoted.
fn plain_path(raw: &str, n: usize) -> Result<String, String> {
    if raw.starts_with('"') {
        Ok(unquote(raw, n)?.0)
    } else {
        Ok(raw.to_string())
    }
}

/// The two paths of `diff --git a/X b/Y`, used only when no `---`/`+++` or rename lines follow.
fn git_header_paths(rest: &str, n: usize) -> Result<(Option<String>, Option<String>), String> {
    let strip = |s: String, prefix: &str| match s.strip_prefix(prefix) {
        Some(stripped) => stripped.to_string(),
        None => s,
    };
    let (old, new) = if rest.starts_with('"') {
        let (old, after) = unquote(rest, n)?;
        let after = after.trim_start_matches(' ');
        let new = if after.starts_with('"') {
            unquote(after, n)?.0
        } else {
            after.to_string()
        };
        (old, new)
    } else if let Some((old, _)) = rest.split_once(" \"") {
        (old.to_string(), unquote(&rest[old.len() + 1..], n)?.0)
    } else if let Some(name) = symmetric(rest) {
        (format!("a/{name}"), format!("b/{name}"))
    } else if let Some((old, new)) = rest.split_once(" b/") {
        (old.to_string(), format!("b/{new}"))
    } else {
        return Ok((None, None));
    };
    Ok((Some(strip(old, "a/")), Some(strip(new, "b/"))))
}

// Unquoted names may contain spaces; when old and new are equal, `a/NAME b/NAME` splits
// unambiguously in the middle (as git itself does).
fn symmetric(rest: &str) -> Option<&str> {
    let len = rest.len().checked_sub(5)?;
    if len % 2 != 0 {
        return None;
    }
    let half = len / 2;
    let old = rest.strip_prefix("a/")?.get(..half)?;
    let new = rest.get(2 + half..)?.strip_prefix(" b/")?;
    (old == new).then_some(old)
}

/// Decodes a C-style quoted name as git writes it; returns it and the text after the quote.
fn unquote(raw: &str, n: usize) -> Result<(String, &str), String> {
    let bad = |what: &str| format!("line {n}: {what} in a quoted path.");
    let body = &raw[1..];
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let name = String::from_utf8_lossy(&out).into_owned();
                return Ok((name, &body[i + 1..]));
            }
            b'\\' => {
                let Some(&esc) = bytes.get(i + 1) else {
                    return Err(bad("unterminated escape"));
                };
                i += 2;
                out.push(match esc {
                    b'a' => 0x07,
                    b'b' => 0x08,
                    b't' => b'\t',
                    b'n' => b'\n',
                    b'v' => 0x0b,
                    b'f' => 0x0c,
                    b'r' => b'\r',
                    b'"' => b'"',
                    b'\\' => b'\\',
                    b'0'..=b'3' => {
                        let digits = bytes
                            .get(i..i + 2)
                            .ok_or_else(|| bad("short octal escape"))?;
                        if !digits.iter().all(|d| (b'0'..=b'7').contains(d)) {
                            return Err(bad("bad octal escape"));
                        }
                        i += 2;
                        ((esc - b'0') << 6) | ((digits[0] - b'0') << 3) | (digits[1] - b'0')
                    }
                    _ => return Err(bad("unknown escape")),
                });
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    Err(bad("missing closing quote"))
}

/// Check the anchors of the roots the spec checks against what the diff shows of the files.
///
/// Checked are the open threads that are not `orphaned` and the current annotations, each
/// with a `path`. A line the diff does not show is valid: only a line the diff shows the file
/// does not have is reported, and `selected_text` only where every anchored line is shown.
pub fn check_anchors(view: &Value, diff: &UnifiedDiff) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let Some(comments) = view.get("comments").and_then(Value::as_array) else {
        return out;
    };
    let head = view.get("diff").and_then(|d| d.get("head"));
    for (index, comment) in comments.iter().enumerate() {
        let Some(object) = comment.as_object() else {
            continue;
        };
        let text = |key: &str| comment.get(key).and_then(Value::as_str);
        if present(object, "reply_to") {
            continue;
        }
        let checked = if is_annotation(object) {
            // Current: at least one tag of the diff's head, or without a head.
            let tags = comment.get("tags").and_then(Value::as_array);
            tags.into_iter()
                .flatten()
                .any(|tag| tag.get("head").is_none_or(|h| Some(h) == head))
        } else {
            matches!(text("status"), None | Some("open"))
        };
        if !checked {
            continue;
        }
        let Some(path) = text("path") else {
            continue;
        };
        let id = text("id").unwrap_or("?");
        let Some(file) = diff.files_at(path).next() else {
            out.push(Diagnostic {
                rule: Rule::PathNotInDiff,
                at: format!("/comments/{index}/path"),
                message: format!("comment {id}: path {path} is not a file of the diff."),
            });
            continue;
        };
        let (Some(side), Some(line)) = (text("side"), comment.get("line").and_then(whole_number))
        else {
            continue;
        };
        let end = (side, line);
        let start = match comment.get("start_line").and_then(whole_number) {
            Some(start_line) => Some((text("start_side").unwrap_or(side), start_line)),
            None => None,
        };
        let mut lines_found = false;
        for (key, anchor) in [("start_line", start), ("line", Some(end))] {
            let Some((side, line)) = anchor else {
                continue;
            };
            if file.lacks(side, line) {
                lines_found = true;
                out.push(Diagnostic {
                    rule: Rule::LineNotInFile,
                    at: format!("/comments/{index}/{key}"),
                    message: format!(
                        "comment {id}: {path} has no {side} line {line}, as the diff shows."
                    ),
                });
            }
        }
        let Some(selected) = text("selected_text") else {
            continue;
        };
        if lines_found {
            continue;
        }
        if let Some(anchored) = file.anchored_text(start.unwrap_or(end), end)
            && !anchored.contains(selected)
        {
            out.push(Diagnostic {
                rule: Rule::SelectedTextMismatch,
                at: format!("/comments/{index}/selected_text"),
                message: format!(
                    "comment {id}: the selected text is not part of the anchored lines of {path}."
                ),
            });
        }
    }
    out
}
