//! The review page (DESIGN §6): one self-contained HTML file showing the change ordered for
//! reading. A pure function of its input, so the same log and diff give the same bytes.

use std::collections::BTreeMap;
use std::fmt::Write;

use serde_json::Value;

use crate::diff::{Hunk, HunkLine, LineKind, UnifiedDiff};
use crate::reading::{
    HunkRef, Place, Reading, Root, file_label, fmt_f64, id_of, is_annotation, is_open, is_stale,
    items, raw_number, text, values,
};
use crate::rule::{Diagnostic, Severity};

/// The tag the page orders hunks by unless told otherwise.
pub const DEFAULT_TAG: &str = "risk";

/// Render the page for a folded view.
///
/// `diagnostics` are those of the fold and the anchor check; all are listed at the top. Without
/// a diff there are no hunks, and threads on lines are listed with where they point.
pub fn render_page(
    view: &Value,
    diff: Option<&UnifiedDiff>,
    diagnostics: &[Diagnostic],
    tag: &str,
) -> String {
    let page = Page::new(view, diff, tag);
    let mut out = String::new();
    head(&mut out, &page.title());
    out.push_str("<header>\n");
    page.top(&mut out, diagnostics);
    out.push_str("</header>\n<main>\n");
    page.body(&mut out);
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

/// The page for a log that has no `diff` event yet: there is no view to show.
pub fn render_incomplete(diagnostics: &[Diagnostic]) -> String {
    let mut out = String::new();
    head(&mut out, "Review");
    out.push_str("<header>\n<h1>Review</h1>\n");
    out.push_str("<p class=\"note\">The log has no `diff` event yet, so there is no view.</p>\n");
    diagnostics_list(&mut out, diagnostics);
    out.push_str("</header>\n</body>\n</html>\n");
    out
}

struct Page<'a> {
    view: &'a Value,
    diff: Option<&'a UnifiedDiff>,
    tag: &'a str,
    reading: Reading<'a>,
}

impl<'a> Page<'a> {
    fn new(view: &'a Value, diff: Option<&'a UnifiedDiff>, tag: &'a str) -> Self {
        Page {
            view,
            diff,
            tag,
            reading: Reading::new(view, diff, tag),
        }
    }

    fn meaning(&self, id: &str, value: f64) -> Option<&'a str> {
        self.reading.meaning(id, value)
    }

    fn title(&self) -> String {
        let diff = &self.view["diff"];
        let mut title = String::from("Review");
        if let Some(repo) = diff["repo"].as_str() {
            write!(title, " · {repo}").unwrap();
        }
        if let Some(ticket) = diff["ticket"].as_str() {
            write!(title, " · {ticket}").unwrap();
        }
        title
    }

    fn top(&self, out: &mut String, diagnostics: &[Diagnostic]) {
        let diff = &self.view["diff"];
        writeln!(out, "<h1>{}</h1>", esc(&self.title())).unwrap();
        out.push_str("<dl class=\"diff\">");
        for key in ["repo", "base", "head", "ticket", "run"] {
            if let Some(text) = diff[key].as_str() {
                write!(out, "<div><dt>{key}</dt><dd>{}</dd></div>", esc(text)).unwrap();
            }
        }
        out.push_str("</dl>\n");
        if self.diff.is_none() {
            out.push_str("<p class=\"note\">No diff given: hunks are not shown.</p>\n");
        }

        let reviews: Vec<&Value> = items(&self.view["reviews"]).collect();
        if !reviews.is_empty() {
            out.push_str("<h3>Reviews</h3>\n<ul class=\"reviews\">\n");
            for (i, review) in reviews.iter().copied().enumerate() {
                let verdict = text(review, "verdict");
                write!(
                    out,
                    "<li><span class=\"verdict v-{}\">{}</span> {}",
                    css_word(verdict),
                    esc(verdict),
                    author(&review["author"])
                )
                .unwrap();
                let head = text(review, "head");
                if diff["head"].as_str().is_some_and(|h| h != head) {
                    write!(
                        out,
                        " <span class=\"stale\">stale: looked at {}</span>",
                        esc(head)
                    )
                    .unwrap();
                }
                let name = &review["author"]["name"];
                if reviews[i + 1..]
                    .iter()
                    .any(|later| later["author"]["name"] == *name)
                {
                    out.push_str(" <span class=\"stale\">superseded</span>");
                }
                if let Some(at) = review["submitted_at"].as_str() {
                    write!(out, " <span class=\"muted\">{}</span>", esc(at)).unwrap();
                }
                if let Some(body) = review["body"].as_str().filter(|b| !b.is_empty()) {
                    write!(out, "<div class=\"body\">{}</div>", esc(body)).unwrap();
                }
                self.tags(out, review);
                out.push_str("</li>\n");
            }
            out.push_str("</ul>\n");
        }

        let current = self.current_tags(self.view);
        if !current.is_empty() {
            out.push_str("<h3>Tags on the change</h3>\n");
            self.tag_list(out, &current);
        }

        if self.diff.is_some() {
            out.push_str("<h3>Hunks</h3>\n<ol class=\"groups\">");
            for (i, group) in self.reading.groups.iter().enumerate() {
                let n = group.hunks.len();
                write!(
                    out,
                    "<li><a href=\"#g-{i}\">{}</a> <span class=\"count\">{n}</span></li>",
                    esc(&group.title)
                )
                .unwrap();
            }
            out.push_str("</ol>\n");
        }

        let blocking: Vec<&Root> = self
            .reading
            .roots
            .iter()
            .filter(|r| is_open(r.comment) && r.comment["blocking"] == true)
            .collect();
        if !blocking.is_empty() {
            out.push_str("<h3>Open blocking</h3>\n<ul class=\"blocking\">\n");
            for root in blocking {
                let c = root.comment;
                write!(
                    out,
                    "<li><a href=\"#{}\">{}</a> {}",
                    thread_id(c),
                    esc(&id_of(c)),
                    esc(&location(c))
                )
                .unwrap();
                if let Some(kind) = c["kind"].as_str() {
                    write!(out, " <span class=\"kind\">{}</span>", esc(kind)).unwrap();
                }
                writeln!(
                    out,
                    " <span class=\"excerpt\">{}</span></li>",
                    esc(first_line(text(c, "body")))
                )
                .unwrap();
            }
            out.push_str("</ul>\n");
        }
        diagnostics_list(out, diagnostics);
    }

    fn body(&self, out: &mut String) {
        let whole: Vec<&Root> = self
            .reading
            .roots
            .iter()
            .filter(|r| r.place == Place::Whole && self.reading.is_shown(r))
            .collect();
        if !whole.is_empty() {
            out.push_str("<section class=\"off\">\n<h2>On the whole change</h2>\n");
            for root in whole {
                self.thread(out, root);
            }
            out.push_str("</section>\n");
        }
        let mut files: BTreeMap<usize, Vec<&Root>> = BTreeMap::new();
        let mut order = Vec::new();
        for root in self
            .reading
            .roots
            .iter()
            .filter(|r| r.place == Place::File && self.reading.is_shown(r))
        {
            let path = text(root.comment, "path");
            let key = order.iter().position(|p| *p == path).unwrap_or_else(|| {
                order.push(path);
                order.len() - 1
            });
            files.entry(key).or_default().push(root);
        }
        if !files.is_empty() {
            out.push_str("<section class=\"off\">\n<h2>On a file</h2>\n");
            for (key, roots) in files {
                writeln!(out, "<h3 class=\"path\">{}</h3>", esc(order[key])).unwrap();
                for root in roots {
                    self.thread(out, root);
                }
            }
            out.push_str("</section>\n");
        }

        if self.diff.is_some() {
            if let Some(def) = self.reading.definition(self.tag)
                && let Some(description) = def["description"].as_str()
            {
                writeln!(
                    out,
                    "<p class=\"tagdef\"><strong>{}</strong>: {}</p>",
                    esc(self.tag),
                    esc(description)
                )
                .unwrap();
            }
            for (gi, group) in self.reading.groups.iter().enumerate() {
                // Nothing to read in it: one line, so it doesn't look like a section to read.
                if group.hunks.is_empty() {
                    writeln!(
                        out,
                        "<p class=\"muted nohunks\" id=\"g-{gi}\">{}: no hunks</p>",
                        esc(&group.title)
                    )
                    .unwrap();
                    continue;
                }
                writeln!(
                    out,
                    "<section class=\"groupbox\" id=\"g-{gi}\">\n<h2 class=\"group\">{}</h2>",
                    esc(&group.title)
                )
                .unwrap();
                if !group.note.is_empty() {
                    writeln!(out, "<p class=\"muted\">{}</p>", esc(&group.note)).unwrap();
                }
                for &h in &group.hunks {
                    self.hunk(out, &self.reading.hunks[h]);
                }
                out.push_str("</section>\n");
            }
        }

        let lost: Vec<&Root> = self
            .reading
            .roots
            .iter()
            .filter(|r| r.place == Place::Lost && self.reading.is_shown(r))
            .collect();
        if !lost.is_empty() {
            let heading = if self.diff.is_some() {
                "Not in this diff"
            } else {
                "On lines"
            };
            writeln!(out, "<section class=\"lost\">\n<h2>{heading}</h2>").unwrap();
            for root in lost {
                let c = root.comment;
                let mut pointed = location(c);
                if let Some(status) = c["status"].as_str().filter(|s| *s == "orphaned") {
                    write!(pointed, " · {status}").unwrap();
                }
                writeln!(out, "<p class=\"pointed\">{}</p>", esc(&pointed)).unwrap();
                self.thread(out, root);
            }
            out.push_str("</section>\n");
        }
    }

    fn hunk(&self, out: &mut String, h: &HunkRef) {
        let file = h.diff_file;
        let path = file_label(file);
        write!(
            out,
            "<section class=\"hunk\" id=\"h-{}-{}\">\n<div class=\"hhead\"><span class=\"path\">{}</span> <code class=\"hh\">{}</code>",
            h.file,
            h.hunk,
            esc(&path),
            esc(&h.data.header)
        )
        .unwrap();
        if let Some(grade) = h.grade {
            write!(
                out,
                " <span class=\"hgrade\">{} {}",
                esc(self.tag),
                fmt_f64(grade)
            )
            .unwrap();
            if let Some(m) = self.meaning(self.tag, grade) {
                write!(out, " · {}", esc(m)).unwrap();
            }
            out.push_str("</span>");
        }
        out.push_str("</div>\n");

        let (grades, threads): (Vec<&Root>, Vec<&Root>) = self
            .reading
            .roots_at(Place::Hunk(h.file, h.hunk))
            .filter(|r| self.reading.is_shown(r))
            .partition(|r| self.reading.is_grade(r));
        for root in &grades {
            self.grade(out, root, h.data);
        }

        let lines = &h.data.lines;
        let mut in_range = vec![false; lines.len()];
        let mut under: Vec<Vec<&Root>> = vec![Vec::new(); lines.len()];
        for root in grades.iter().chain(threads.iter()) {
            let Some((start, end)) = span(root.comment, h.data) else {
                continue;
            };
            if is_open(root.comment) && start < end {
                in_range[start..=end].iter_mut().for_each(|m| *m = true);
            }
            if !grades.iter().any(|g| std::ptr::eq(*g, *root)) {
                under[end].push(*root);
            }
        }
        let mut open_chunk = false;
        for (i, line) in lines.iter().enumerate() {
            if !open_chunk {
                out.push_str("<div class=\"code\"><div class=\"rows\">\n");
                open_chunk = true;
            }
            let (class, sign) = match line.kind {
                LineKind::Context => ("ctx", " "),
                LineKind::Added => ("add", "+"),
                LineKind::Removed => ("del", "-"),
                LineKind::NoNewline => ("nonl", "\\"),
            };
            let range = if in_range[i] { " range" } else { "" };
            let num = |n: Option<u64>| n.map(|n| n.to_string()).unwrap_or_default();
            writeln!(
                out,
                "<div class=\"line {class}{range}\"><span class=\"n\" data-old=\"{}\" data-new=\"{}\" data-sign=\"{}\"></span><span class=\"text\">{}</span></div>",
                num(line.old),
                num(line.new),
                esc(sign),
                esc(&line.text)
            )
            .unwrap();
            if !under[i].is_empty() {
                out.push_str("</div></div>\n<div class=\"threads\">\n");
                open_chunk = false;
                for root in &under[i] {
                    self.thread(out, root);
                }
                out.push_str("</div>\n");
            }
        }
        if open_chunk {
            out.push_str("</div></div>\n");
        }
        out.push_str("</section>\n");
    }

    fn grade(&self, out: &mut String, root: &Root, hunk: &Hunk) {
        let c = root.comment;
        writeln!(out, "<div class=\"grade\" id=\"{}\">", thread_id(c)).unwrap();
        for (tag, value) in values(c, self.tag).filter(|(tag, _)| !is_stale(tag, self.reading.head))
        {
            write!(
                out,
                "<div class=\"gline\"><span class=\"value\">{}</span>",
                esc(&raw_number(&tag["value"], value))
            )
            .unwrap();
            if let Some(m) = self.meaning(self.tag, value) {
                write!(out, " <span class=\"meaning\">{}</span>", esc(m)).unwrap();
            }
            write!(
                out,
                " <span class=\"muted\">{} · {}</span>",
                esc(self.tag),
                esc(text(tag, "by"))
            )
            .unwrap();
            if let Some((start, end)) = span(c, hunk) {
                let first = line_number(c, &hunk.lines[start], "start_side");
                let last = line_number(c, &hunk.lines[end], "side");
                let lines = if start == end {
                    format!("line {last}")
                } else {
                    format!("lines {first}–{last}")
                };
                write!(out, " <span class=\"muted\">{lines}</span>").unwrap();
            }
            out.push_str("</div>\n");
            // An annotation has no body: the reason is what the reader is asked to look at.
            if let Some(reason) = tag["reason"].as_str() {
                writeln!(out, "<div class=\"question\">{}</div>", esc(reason)).unwrap();
            }
            factors(out, tag);
        }
        let others: Vec<&Value> = self
            .current_tags(c)
            .into_iter()
            .filter(|t| t["id"] != self.tag || t["value"].as_f64().is_none())
            .collect();
        self.tag_list(out, &others);
        self.replies(out, root);
        out.push_str("</div>\n");
    }

    fn thread(&self, out: &mut String, root: &Root) {
        let c = root.comment;
        let open = is_open(c);
        if open {
            writeln!(out, "<div class=\"thread\" id=\"{}\">", thread_id(c)).unwrap();
        } else {
            write!(
                out,
                "<details class=\"thread closed\" id=\"{}\">\n<summary><span class=\"status\">{}</span>",
                thread_id(c),
                esc(text(c, "status"))
            )
            .unwrap();
            if let Some(reason) = c["status_reason"].as_str() {
                write!(out, " {}", esc(reason)).unwrap();
            }
            write!(
                out,
                " <span class=\"muted\">· {}</span>",
                esc(first_line(text(c, "body")))
            )
            .unwrap();
            out.push_str("</summary>\n");
        }
        self.comment(out, c);
        self.replies(out, root);
        out.push_str(if open { "</div>\n" } else { "</details>\n" });
    }

    fn replies(&self, out: &mut String, root: &Root) {
        for reply in &root.replies {
            out.push_str("<div class=\"reply\">\n");
            self.comment(out, reply);
            out.push_str("</div>\n");
        }
    }

    fn comment(&self, out: &mut String, c: &Value) {
        out.push_str("<div class=\"meta\">");
        if let Some(kind) = c["kind"].as_str() {
            write!(out, "<span class=\"kind\">{}</span> ", esc(kind)).unwrap();
        }
        match c["blocking"].as_bool() {
            Some(true) => out.push_str("<span class=\"blocking\">blocking</span> "),
            Some(false) => out.push_str("<span class=\"muted\">non-blocking</span> "),
            None => {}
        }
        out.push_str(&author(&c["author"]));
        if let Some(to) = c["to"].as_str() {
            write!(out, " <span class=\"muted\">to {}</span>", esc(to)).unwrap();
        }
        if let Some(at) = c["timestamp"].as_str() {
            write!(out, " <span class=\"muted\">{}</span>", esc(at)).unwrap();
        }
        out.push_str("</div>\n");
        let body = text(c, "body");
        if !body.is_empty() {
            writeln!(out, "<div class=\"body\">{}</div>", esc(body)).unwrap();
        }
        self.tags(out, c);
        if let Some(s) = c["suggestion"].as_str() {
            writeln!(out, "<pre class=\"suggestion\">{}</pre>", esc(s)).unwrap();
        }
        if let Some(commit) = c["applied_in"].as_str() {
            writeln!(out, "<div class=\"muted\">applied in {}</div>", esc(commit)).unwrap();
        }
    }

    fn tags(&self, out: &mut String, item: &Value) {
        let list = if is_annotation(item) {
            self.current_tags(item)
        } else {
            items(&item["tags"]).collect()
        };
        self.tag_list(out, &list);
    }

    /// The tags of the diff or an annotation that describe the diff's head.
    fn current_tags(&self, item: &'a Value) -> Vec<&'a Value> {
        items(&item["tags"])
            .filter(|t| !is_stale(t, self.reading.head))
            .collect()
    }

    fn tag_list(&self, out: &mut String, list: &[&Value]) {
        if list.is_empty() {
            return;
        }
        out.push_str("<ul class=\"tags\">");
        for tag in list {
            let id = text(tag, "id");
            write!(out, "<li><span class=\"tag\">{}", esc(id)).unwrap();
            if let Some(value) = tag["value"].as_f64() {
                write!(
                    out,
                    " <span class=\"tv\">{}</span>",
                    esc(&raw_number(&tag["value"], value))
                )
                .unwrap();
                if let Some(m) = self.meaning(id, value) {
                    write!(out, " · {}", esc(m)).unwrap();
                }
            }
            out.push_str("</span>");
            if let Some(by) = tag["by"].as_str() {
                write!(out, " <span class=\"muted\">{}</span>", esc(by)).unwrap();
            }
            if let Some(reason) = tag["reason"].as_str() {
                write!(out, " {}", esc(reason)).unwrap();
            }
            factors(out, tag);
            out.push_str("</li>");
        }
        out.push_str("</ul>\n");
    }
}

/// Indices of the first and last hunk line a root covers; the start falls back to the last
/// line when it is not in this hunk.
fn span(c: &Value, hunk: &Hunk) -> Option<(usize, usize)> {
    let at = |side: Option<&str>, key: &str| -> Option<usize> {
        let (side, line) = (side?, c[key].as_u64()?);
        hunk.lines.iter().position(|l| match side {
            "LEFT" => l.old == Some(line),
            "RIGHT" => l.new == Some(line),
            _ => false,
        })
    };
    let side = c["side"].as_str();
    let end = at(side, "line")?;
    let start = at(c["start_side"].as_str().or(side), "start_line")
        .filter(|s| *s <= end)
        .unwrap_or(end);
    Some((start, end))
}

fn line_number(c: &Value, line: &HunkLine, side_key: &str) -> String {
    let side = c[side_key].as_str().or(c["side"].as_str());
    let n = if side == Some("LEFT") {
        line.old
    } else {
        line.new
    };
    n.map(|n| n.to_string()).unwrap_or_default()
}

fn factors(out: &mut String, tag: &Value) {
    let Some(factors) = tag["factors"].as_object().filter(|f| !f.is_empty()) else {
        return;
    };
    out.push_str("<dl class=\"factors\">");
    for (name, value) in factors {
        let shown = value
            .as_f64()
            .map_or_else(|| value.to_string(), |v| raw_number(value, v));
        write!(
            out,
            "<div><dt>{}</dt><dd>{}</dd></div>",
            esc(name),
            esc(&shown)
        )
        .unwrap();
    }
    out.push_str("</dl>\n");
}

fn author(a: &Value) -> String {
    let mut s = format!("<span class=\"author\">{}", esc(text(a, "name")));
    if let Some(version) = a["version"].as_str() {
        write!(s, "@{}", esc(version)).unwrap();
    }
    s.push_str("</span>");
    let extra: Vec<&str> = ["role", "type"]
        .iter()
        .filter_map(|k| a[*k].as_str())
        .collect();
    if !extra.is_empty() {
        write!(
            s,
            " <span class=\"muted\">{}</span>",
            esc(&extra.join(", "))
        )
        .unwrap();
    }
    s
}

fn location(c: &Value) -> String {
    let mut s = c["path"].as_str().unwrap_or("").to_string();
    if let Some(side) = c["side"].as_str() {
        write!(s, " {side}").unwrap();
    }
    if let Some(start) = c["start_line"].as_u64() {
        if c["start_side"]
            .as_str()
            .is_some_and(|s| Some(s) != c["side"].as_str())
        {
            write!(s, " {}", text(c, "start_side")).unwrap();
        }
        write!(s, " {start}–").unwrap();
        if let Some(line) = c["line"].as_u64() {
            write!(s, "{line}").unwrap();
        }
    } else if let Some(line) = c["line"].as_u64() {
        write!(s, " {line}").unwrap();
    }
    s
}

fn diagnostics_list(out: &mut String, diagnostics: &[Diagnostic]) {
    if diagnostics.is_empty() {
        return;
    }
    out.push_str("<h3>Diagnostics</h3>\n<ul class=\"diagnostics\">\n");
    for d in diagnostics {
        let class = match d.severity() {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        writeln!(out, "<li class=\"{class}\">{}</li>", esc(&d.to_string())).unwrap();
    }
    out.push_str("</ul>\n");
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or("")
}

/// `t-` plus the comment id with every byte outside `[A-Za-z0-9-]` written as `_xx`: unique,
/// stable, and safe both as an attribute and as a URL fragment.
fn thread_id(c: &Value) -> String {
    let mut s = String::from("t-");
    for b in id_of(c).bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' {
            s.push(char::from(b));
        } else {
            write!(s, "_{b:02x}").unwrap();
        }
    }
    s
}

/// A verdict as a class name: only lower-case letters survive.
fn css_word(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Escapes for both text and quoted attributes.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn head(out: &mut String, title: &str) {
    write!(
        out,
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta name=\"color-scheme\" content=\"light dark\">\n<title>{}</title>\n<style>\n{CSS}</style>\n</head>\n<body>\n",
        esc(title)
    )
    .unwrap();
}

const CSS: &str = r#":root{--bg:#fff;--fg:#1f2328;--muted:#59636e;--line:#d1d9e0;--box:#f6f8fa;--add:#dafbe1;--del:#ffebe9;--addn:#aceebb;--deln:#ffcecb;--range:#bf8700;--block:#cf222e;--link:#0969da;--grade:#fff8c5}
@media (prefers-color-scheme: dark){:root{--bg:#0d1117;--fg:#e6edf3;--muted:#9198a1;--line:#3d444d;--box:#151b23;--add:#12261e;--del:#25171c;--addn:#1f4a2c;--deln:#4c1f24;--range:#d29922;--block:#f85149;--link:#4493f8;--grade:#2b2412}}
*{box-sizing:border-box}
body{margin:0 auto;max-width:72rem;padding:1rem;background:var(--bg);color:var(--fg);font:15px/1.45 system-ui,-apple-system,"Segoe UI",sans-serif;overflow-wrap:anywhere}
a{color:var(--link)}
h1{font-size:1.4rem;margin:.2rem 0 .6rem}
h2{font-size:1.15rem;margin:1.6rem 0 .4rem;padding-bottom:.2rem;border-bottom:2px solid var(--line)}
h3{font-size:.95rem;margin:1rem 0 .3rem}
header{border-bottom:1px solid var(--line);padding-bottom:.6rem}
ul,ol{margin:.2rem 0;padding-left:1.3rem}
dl.diff{display:flex;flex-wrap:wrap;gap:.2rem 1.2rem;margin:0}
dl.diff div{display:flex;gap:.4rem}
dt{color:var(--muted)}
dd{margin:0;font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
.muted{color:var(--muted);font-size:.9em}
.note{color:var(--muted);font-style:italic}
.verdict{font-weight:600;font-size:.85em;padding:0 .4em;border:1px solid var(--line);border-radius:4px}
.v-reject{color:var(--block);border-color:var(--block)}
.v-approve{color:#1a7f37;border-color:#1a7f37}
.stale{font-size:.85em;color:var(--range);border:1px dashed var(--range);border-radius:4px;padding:0 .3em}
.count{color:var(--muted)}
.count::before{content:"("}.count::after{content:")"}
.groups li,.blocking li{margin:.1rem 0}
.kind{font-weight:600}
.blocking,.diagnostics .error{color:var(--block)}
.diagnostics .warning{color:var(--range)}
.diagnostics li{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;font-size:.85em}
.tagdef{margin:1.2rem 0 0}
.hunk{margin:.8rem 0 1.2rem;border:1px solid var(--line);border-radius:6px;overflow:hidden}
.hhead{display:flex;flex-wrap:wrap;gap:.3rem .8rem;align-items:baseline;padding:.4rem .6rem;background:var(--box);border-bottom:1px solid var(--line)}
.path{font-weight:600}
h3.path{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;font-size:.9rem}
.hh{color:var(--muted);font-size:.85em}
.hgrade{margin-left:auto;font-weight:600;font-size:.9em}
.grade{padding:.5rem .7rem;background:var(--grade);border-bottom:1px solid var(--line)}
.gline .value{font-weight:700;font-size:1.1em;font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
.gline .meaning{font-weight:600}
.reason{margin:.1rem 0}
.question{margin:.3rem 0 .1rem;font-weight:600;white-space:pre-wrap}
.question::before{content:"? ";color:var(--muted)}
.code{overflow-x:auto;font:13px/1.5 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
.rows{display:inline-block;min-width:100%}
.line{display:flex;white-space:pre}
.line.add{background:var(--add)}
.line.del{background:var(--del)}
.line.nonl{color:var(--muted);font-style:italic}
.line.range .n{box-shadow:inset 4px 0 0 var(--range)}
.n{flex:none;display:flex;user-select:none;-webkit-user-select:none;color:var(--muted)}
.n::before{content:attr(data-old);width:4.5ch;text-align:right;padding-right:.6ch}
.n::after{content:attr(data-new) " " attr(data-sign);width:7ch;text-align:right;padding-right:1ch;white-space:pre}
.add .n{background:var(--addn)}
.del .n{background:var(--deln)}
.text{padding-right:1rem}
.threads{padding:.4rem .6rem;border-top:1px solid var(--line);border-bottom:1px solid var(--line);background:var(--box)}
.thread{margin:.3rem 0;padding:.4rem .6rem;border:1px solid var(--line);border-radius:6px;background:var(--bg)}
.off .thread,.lost .thread{margin:.4rem 0}
details.thread>summary{cursor:pointer;color:var(--muted)}
details.thread .status{font-weight:600;color:var(--fg)}
.meta{font-size:.9em;margin-bottom:.15rem}
.author{font-weight:600}
.body{white-space:pre-wrap}
.reply{margin:.4rem 0 0 .8rem;padding-left:.6rem;border-left:3px solid var(--line)}
.tags{list-style:none;padding:0;margin:.25rem 0;font-size:.88em}
.tags li{margin:.1rem 0}
.tv{font-weight:700}
.tag{display:inline-block;padding:0 .4em;border:1px solid var(--line);border-radius:999px;background:var(--box)}
.factors{display:flex;flex-wrap:wrap;gap:0 1rem;margin:.1rem 0;font-size:.88em}
.factors div{display:flex;gap:.3rem}
.suggestion{margin:.3rem 0;padding:.4rem .6rem;overflow-x:auto;background:var(--add);border-radius:4px;font:13px/1.5 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
.pointed{margin:.8rem 0 0;font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;font-size:.85em;color:var(--muted)}
@media (max-width:600px){body{padding:.5rem;font-size:14px}.hgrade{margin-left:0}.n::before{width:3.5ch}.n::after{width:6ch}}
"#;
