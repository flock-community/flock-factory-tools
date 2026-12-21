//! The GitHub export (ORF "GitHub mapping", DESIGN §6 "GitHub"): which requests post a view on a
//! pull request. Pure: what the pull request has is given, the requests are returned, and the
//! command line does the I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use serde_json::{Map, Value, json};

use crate::diff::UnifiedDiff;
use crate::reading::{
    Place, Reading, Root, file_label, id_of, is_annotation, is_current, is_open, is_stale, items,
    raw_number, text, values,
};

const MARK: &str = "<!-- open-review-format: ";
const MARK_END: &str = " -->";
/// Uncommitted work: `WORKTREE`, then `WORKTREE:<label>`. GitHub has no commit for it.
fn is_worktree(head: &str) -> bool {
    head == "WORKTREE" || head.starts_with("WORKTREE:")
}

/// What the pull request already has, as GitHub lists it: its reviews and its review comments.
#[derive(Clone, Debug, Default)]
pub struct OnGitHub {
    pub reviews: Vec<Value>,
    pub comments: Vec<Value>,
}

/// One request to send, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Create a review: `id` is the ORF review's, `None` for the export's own review.
    Review { id: Option<String>, body: Value },
    /// Reply to the inline comment of the ORF root `root`. `comment_id` is that comment's
    /// GitHub id when it is already known; otherwise it exists once its review is posted.
    Reply {
        id: String,
        root: String,
        comment_id: Option<u64>,
        body: String,
    },
}

impl Request {
    /// The `gh api` endpoint; a reply needs its root's GitHub id, or shows `{comment_id}`.
    pub fn endpoint(&self, pr: u64, comment_id: Option<u64>) -> String {
        match self {
            Request::Review { .. } => format!("repos/{{owner}}/{{repo}}/pulls/{pr}/reviews"),
            Request::Reply {
                comment_id: own, ..
            } => match comment_id.or(*own) {
                Some(id) => format!("repos/{{owner}}/{{repo}}/pulls/{pr}/comments/{id}/replies"),
                None => {
                    format!("repos/{{owner}}/{{repo}}/pulls/{pr}/comments/{{comment_id}}/replies")
                }
            },
        }
    }

    /// The JSON body sent.
    pub fn payload(&self) -> Value {
        match self {
            Request::Review { body, .. } => body.clone(),
            Request::Reply { body, .. } => json!({ "body": body }),
        }
    }

    /// The request as one line of `--dry-run`.
    pub fn to_json(&self, pr: u64) -> Value {
        let mut line = Map::new();
        line.insert("method".into(), json!("POST"));
        line.insert("endpoint".into(), json!(self.endpoint(pr, None)));
        if let Request::Reply {
            root,
            comment_id: None,
            ..
        } = self
        {
            line.insert("comment_id".into(), json!({ "orf": root }));
        }
        line.insert("body".into(), self.payload());
        Value::Object(line)
    }

    /// What the request posts, for a person.
    pub fn label(&self) -> String {
        match self {
            Request::Review { id: Some(id), .. } => format!("review {id}"),
            Request::Review { id: None, .. } => "the review of threads outside any review".into(),
            Request::Reply { id, root, .. } => format!("reply {id} to {root}"),
        }
    }
}

/// The requests that post `view` on a pull request, and notes for the person.
#[derive(Clone, Debug, Default)]
pub struct Export {
    pub requests: Vec<Request>,
    pub notes: Vec<String>,
}

impl Export {
    /// Ends every body with a blank line and `footer`, above the hidden block: the mapping puts
    /// that block at the end of the body, and a second post finds it there.
    pub fn with_footer(mut self, footer: &str) -> Export {
        let footer = footer.trim();
        if footer.is_empty() {
            return self;
        }
        let foot = |body: &mut Value| {
            if let Some(text) = body.as_str() {
                *body = json!(footed(text, footer));
            }
        };
        for request in &mut self.requests {
            match request {
                Request::Review { body, .. } => {
                    foot(&mut body["body"]);
                    // Not `body["comments"]`: indexing for writing would add the key as null,
                    // and GitHub refuses a review whose `comments` is not a list.
                    if let Some(comments) = body.get_mut("comments").and_then(Value::as_array_mut) {
                        for c in comments {
                            foot(&mut c["body"]);
                        }
                    }
                }
                Request::Reply { body, .. } => *body = footed(body, footer),
            }
        }
        self
    }
}

fn footed(body: &str, footer: &str) -> String {
    match body.rfind(MARK) {
        Some(at) => format!("{}{footer}\n\n{}", &body[..at], &body[at..]),
        None => format!("{}\n\n{footer}\n", body.trim_end()),
    }
}

/// The last hidden block of a GitHub body, parsed. The last one is the exporter's: a body
/// written by a person comes before it.
pub fn hidden_block(body: &str) -> Option<Value> {
    let start = body.rfind(MARK)? + MARK.len();
    let rest = &body[start..];
    let end = rest.find(MARK_END)?;
    serde_json::from_str(&rest[..end]).ok()
}

/// GitHub ids of the inline comments that start a thread, by the ORF id in their hidden block.
pub fn inline_comment_ids(comments: &[Value]) -> BTreeMap<String, u64> {
    comments
        .iter()
        .filter(|c| c["in_reply_to_id"].is_null())
        .filter_map(|c| {
            let hidden = hidden_block(c["body"].as_str()?)?;
            Some((hidden["id"].as_str()?.to_string(), c["id"].as_u64()?))
        })
        .collect()
}

/// Map `view` onto the pull request whose diff is `diff`.
///
/// `poster_is_author`: GitHub refuses a verdict from the pull request's author, so every review
/// then becomes a `COMMENT`. `tag` orders the hunks in the export's own review, as on the page.
pub fn github_export(
    view: &Value,
    diff: &UnifiedDiff,
    on_github: &OnGitHub,
    poster_is_author: bool,
    tag: &str,
) -> Export {
    let reading = Reading::new(view, Some(diff), tag);
    let there = There::read(on_github);
    let head = text(&view["diff"], "head");
    let mut export = Export::default();
    let mut writer = Writer {
        reading: &reading,
        diff,
        head,
        poster_is_author,
        there: &there,
        export: &mut export,
    };

    for review in items(&view["reviews"]) {
        let id = id_of(review);
        let review_head = text(review, "head");
        if review_head != head {
            writer.export.notes.push(format!(
                "review {id} is stale: it looked at {review_head}, the diff is at {head}; not posted"
            ));
            continue;
        }
        let roots: Vec<&Root> = reading
            .roots
            .iter()
            .filter(|r| r.comment["review_id"].as_str() == Some(id.as_str()))
            .collect();
        writer.review(review, &roots);
    }
    let outside: Vec<&Root> = reading
        .roots
        .iter()
        .filter(|r| r.comment["review_id"].as_str().is_none() && !is_annotation(r.comment))
        .collect();
    writer.own_review(&outside);
    export
}

/// What earlier exports left on the pull request, read from their hidden blocks.
struct There {
    reviews: BTreeSet<(String, String)>,
    own_review_heads: BTreeSet<String>,
    comments: BTreeSet<String>,
    inline: BTreeMap<String, u64>,
}

impl There {
    fn read(on_github: &OnGitHub) -> There {
        let mut there = There {
            reviews: BTreeSet::new(),
            own_review_heads: BTreeSet::new(),
            comments: BTreeSet::new(),
            inline: inline_comment_ids(&on_github.comments),
        };
        for review in &on_github.reviews {
            let Some(hidden) = review["body"].as_str().and_then(hidden_block) else {
                continue;
            };
            let head = text(&hidden, "head").to_string();
            match hidden["id"].as_str() {
                Some(id) => {
                    there.reviews.insert((id.to_string(), head));
                }
                None => {
                    there.own_review_heads.insert(head);
                }
            }
            for c in items(&hidden["comments"]) {
                if let Some(id) = c["id"].as_str() {
                    there.comments.insert(id.to_string());
                }
            }
        }
        for c in &on_github.comments {
            if let Some(id) = c["body"]
                .as_str()
                .and_then(hidden_block)
                .and_then(|h| h["id"].as_str().map(str::to_string))
            {
                there.comments.insert(id);
            }
        }
        there
    }
}

struct Writer<'w, 'a> {
    reading: &'w Reading<'a>,
    diff: &'w UnifiedDiff,
    head: &'w str,
    poster_is_author: bool,
    there: &'w There,
    export: &'w mut Export,
}

/// A thread root as it goes into a review: on its line, or a line of the body.
struct Posted<'r, 'a> {
    root: &'r Root<'a>,
    inline: bool,
}

impl<'a> Writer<'_, 'a> {
    /// An ORF review with its roots.
    fn review(&mut self, review: &Value, roots: &[&Root<'a>]) {
        let id = id_of(review);
        let (open, closed): (Vec<&Root>, Vec<&Root>) = roots
            .iter()
            .partition(|r| is_open(r.comment) || r.comment["status"] == "orphaned");
        if !closed.is_empty() {
            self.export.notes.push(format!(
                "review {id}: {} left out",
                closed_count(closed.len())
            ));
        }
        if self
            .there
            .reviews
            .contains(&(id.clone(), self.head.to_string()))
        {
            self.export
                .notes
                .push(format!("review {id} is already on the pull request"));
            let posted: Vec<Posted> = open
                .iter()
                .map(|r| Posted {
                    root: r,
                    inline: self.there.inline.contains_key(&id_of(r.comment)),
                })
                .collect();
            self.replies(&posted, &format!("review {id}"));
            return;
        }
        let posted: Vec<Posted> = open
            .iter()
            .map(|r| Posted {
                root: r,
                inline: self.fits_inline(r.comment),
            })
            .collect();

        let verdict = text(review, "verdict");
        let mut body = String::new();
        if self.poster_is_author {
            writeln!(body, "**Verdict: {verdict}**\n").unwrap();
        }
        writeln!(body, "{}", author_line(&review["author"])).unwrap();
        if let Some(text) = review["body"].as_str().filter(|b| !b.is_empty()) {
            write!(body, "\n{text}\n").unwrap();
        }
        let hidden_comments = self.body_lines(&mut body, &posted);
        if !closed.is_empty() {
            write!(body, "\n{}\n", closed_sentence(closed.len())).unwrap();
        }
        if let Some(tags) = tag_line(review) {
            write!(body, "\n{tags}\n").unwrap();
        }
        let mut hidden = Map::new();
        hidden.insert("id".into(), json!(id));
        hidden.insert("head".into(), json!(self.head));
        hidden.insert("verdict".into(), json!(verdict));
        hidden.insert("author".into(), review["author"].clone());
        copy(&mut hidden, review, &["submitted_at", "tags"]);
        if !hidden_comments.is_empty() {
            hidden.insert("comments".into(), Value::Array(hidden_comments));
        }
        let event = if self.poster_is_author {
            "COMMENT"
        } else {
            match verdict {
                "APPROVE" => "APPROVE",
                "REJECT" => "REQUEST_CHANGES",
                _ => "COMMENT",
            }
        };
        self.push_review(Some(id.clone()), body, hidden, event, &posted);
        self.replies(&posted, &format!("review {id}"));
    }

    /// The export's own `COMMENT` review: open threads outside any review, the diff's tags of
    /// its head, the hunks by group with their grades, and the other current annotations.
    fn own_review(&mut self, roots: &[&Root<'a>]) {
        let (open, closed): (Vec<&Root>, Vec<&Root>) = roots
            .iter()
            .partition(|r| is_open(r.comment) || r.comment["status"] == "orphaned");
        if !closed.is_empty() {
            self.export.notes.push(format!(
                "{} outside any review left out",
                closed_count(closed.len())
            ));
        }
        let (old, new): (Vec<&Root>, Vec<&Root>) = open
            .into_iter()
            .partition(|r| self.there.comments.contains(&id_of(r.comment)));
        let view = self.reading.view;
        let diff_tags = current_tags(view, self.head);
        let annotations = self.annotations();
        let tags = !diff_tags.is_empty() || !annotations.is_empty();
        let posted_before = self.there.own_review_heads.contains(self.head);
        if !old.is_empty() {
            self.export.notes.push(format!(
                "{} outside any review already on the pull request",
                count(old.len(), "thread", "threads")
            ));
        } else if new.is_empty() && tags && posted_before {
            self.export.notes.push(
                "the review of threads outside any review is already on the pull request".into(),
            );
        }
        let old_posted: Vec<Posted> = old
            .iter()
            .map(|r| Posted {
                root: r,
                inline: self.there.inline.contains_key(&id_of(r.comment)),
            })
            .collect();
        self.replies(&old_posted, "the review of threads outside any review");
        if new.is_empty() && (!tags || posted_before) {
            return;
        }
        let posted: Vec<Posted> = new
            .iter()
            .map(|r| Posted {
                root: r,
                inline: self.fits_inline(r.comment),
            })
            .collect();

        let mut body = String::from("**Threads outside any review**, posted by `orf github`.\n");
        if let Some(tags) = tags_line(&diff_tags) {
            write!(body, "\n{tags}\n").unwrap();
        }
        self.groups(&mut body);
        if !annotations.is_empty() {
            body.push_str("\n**Annotations**\n\n");
            for annotation in annotations {
                let place = match annotation["path"].as_str() {
                    None => "the whole change".to_string(),
                    Some(_) => location(annotation),
                };
                let tags = tags_line(&current_tags(annotation, self.head)).unwrap_or_default();
                writeln!(body, "- {place}: {tags}").unwrap();
            }
        }
        let hidden_comments = self.body_lines(&mut body, &posted);
        if !closed.is_empty() {
            write!(body, "\n{}\n", closed_sentence(closed.len())).unwrap();
        }
        let mut hidden = Map::new();
        hidden.insert("head".into(), json!(self.head));
        if !diff_tags.is_empty() {
            let tags = diff_tags.into_iter().cloned().collect();
            hidden.insert("tags".into(), Value::Array(tags));
        }
        if !hidden_comments.is_empty() {
            hidden.insert("comments".into(), Value::Array(hidden_comments));
        }
        self.push_review(None, body, hidden, "COMMENT", &posted);
        self.replies(&posted, "the review of threads outside any review");
    }

    fn push_review(
        &mut self,
        id: Option<String>,
        mut body: String,
        hidden: Map<String, Value>,
        event: &str,
        posted: &[Posted],
    ) {
        write!(body, "\n{}\n", hidden_text(&Value::Object(hidden))).unwrap();
        let mut request = Map::new();
        if !is_worktree(self.head) {
            request.insert("commit_id".into(), json!(self.head));
        }
        request.insert("body".into(), json!(body));
        request.insert("event".into(), json!(event));
        let comments: Vec<Value> = posted
            .iter()
            .filter(|p| p.inline)
            .map(|p| inline_comment(p.root.comment))
            .collect();
        if !comments.is_empty() {
            request.insert("comments".into(), Value::Array(comments));
        }
        self.export.requests.push(Request::Review {
            id,
            body: Value::Object(request),
        });
    }

    /// The current annotations the groups do not already show as a hunk's grade.
    fn annotations(&self) -> Vec<&'a Value> {
        let r = self.reading;
        r.roots
            .iter()
            .filter(|root| is_annotation(root.comment) && is_current(root.comment, self.head))
            .filter(|root| !(matches!(root.place, Place::Hunk(..)) && r.is_grade(root)))
            .map(|root| root.comment)
            .collect()
    }

    /// Whether GitHub can take the root on its line: the pull request's diff shows the line,
    /// and the start line in the same hunk.
    fn fits_inline(&self, c: &Value) -> bool {
        if c["status"] == "orphaned" {
            return false;
        }
        let (Some(path), Some(side), Some(line)) =
            (c["path"].as_str(), c["side"].as_str(), c["line"].as_u64())
        else {
            return false;
        };
        let Some(at) = self.diff.hunk_of(path, side, line) else {
            return false;
        };
        match c["start_line"].as_u64() {
            None => true,
            Some(start) => {
                let start_side = c["start_side"].as_str().unwrap_or(side);
                self.diff.hunk_of(path, start_side, start) == Some(at)
            }
        }
    }

    /// The roots that are not inline, with their replies, as lines of the body; returns their
    /// hidden data.
    fn body_lines(&self, body: &mut String, posted: &[Posted]) -> Vec<Value> {
        let mut hidden = Vec::new();
        let lines: Vec<&Posted> = posted.iter().filter(|p| !p.inline).collect();
        if lines.is_empty() {
            return hidden;
        }
        body.push_str("\n**Not on a line of this pull request's diff**\n\n");
        for p in lines {
            let c = p.root.comment;
            let place = match c["path"].as_str() {
                None => "the whole change".to_string(),
                Some(_) => {
                    let mut s = location(c);
                    if c["status"] == "orphaned" {
                        s.push_str(" (orphaned)");
                    }
                    s
                }
            };
            item(
                body,
                0,
                &format!("{} on {place}", author_line(&c["author"])),
                c,
            );
            hidden.push(hidden_comment(c, true));
            for reply in &p.root.replies {
                item(body, 1, &author_line(&reply["author"]), reply);
                hidden.push(hidden_comment(reply, true));
            }
        }
        hidden
    }

    /// The replies of inline roots, each a request; those of other roots can only be lines of a
    /// review body, so when that review is already posted they are named in the notes.
    fn replies(&mut self, posted: &[Posted], review: &str) {
        for p in posted {
            let root = id_of(p.root.comment);
            for reply in &p.root.replies {
                let id = id_of(reply);
                if self.there.comments.contains(&id) {
                    self.export
                        .notes
                        .push(format!("reply {id} is already on the pull request"));
                    continue;
                }
                if !p.inline {
                    if self.there.comments.contains(&root) {
                        self.export.notes.push(format!(
                            "reply {id} to {root} is not posted: {root} is a line of the body of {review}, which is already on the pull request"
                        ));
                    }
                    continue;
                }
                self.export.requests.push(Request::Reply {
                    id,
                    root: root.clone(),
                    comment_id: self.there.inline.get(&root).copied(),
                    body: comment_body(reply),
                });
            }
        }
    }

    fn groups(&self, body: &mut String) {
        let r = self.reading;
        for group in r.groups.iter().filter(|g| !g.hunks.is_empty()) {
            write!(body, "\n### {}\n", group.title).unwrap();
            if !group.note.is_empty() {
                writeln!(body, "<sub>{}</sub>", html(&group.note)).unwrap();
            }
            body.push('\n');
            for &h in &group.hunks {
                let hunk = &r.hunks[h];
                write!(
                    body,
                    "- {} {}",
                    code(&file_label(hunk.diff_file)),
                    code(&hunk.data.header)
                )
                .unwrap();
                for root in r.roots_at(Place::Hunk(hunk.file, hunk.hunk)) {
                    if !r.is_grade(root) {
                        continue;
                    }
                    for (tag, value) in
                        values(root.comment, r.tag).filter(|(tag, _)| !is_stale(tag, self.head))
                    {
                        write!(
                            body,
                            " · **{} {}**",
                            r.tag,
                            raw_number(&tag["value"], value)
                        )
                        .unwrap();
                        if let Some(reason) = tag["reason"].as_str() {
                            write!(body, ": {}", one_line(reason)).unwrap();
                        }
                    }
                }
                body.push('\n');
            }
        }
    }
}

fn inline_comment(c: &Value) -> Value {
    let mut out = Map::new();
    copy(&mut out, c, &["path", "line", "side"]);
    let side = c["side"].as_str();
    let start_side = c["start_side"].as_str().or(side);
    // GitHub takes a range only when it spans more than one line.
    if let Some(start) = c["start_line"].as_u64()
        && (Some(start) != c["line"].as_u64() || start_side != side)
    {
        out.insert("start_line".into(), json!(start));
        out.insert("start_side".into(), json!(start_side));
    }
    out.insert("body".into(), json!(comment_body(c)));
    Value::Object(out)
}

/// The body of an inline comment or a reply.
fn comment_body(c: &Value) -> String {
    let mut body = author_line(&c["author"]);
    body.push('\n');
    let said = said(c);
    if !said.is_empty() {
        write!(body, "\n{said}\n").unwrap();
    }
    if let Some(s) = c["suggestion"].as_str() {
        write!(body, "\n{}\n", suggestion(s)).unwrap();
    }
    if let Some(tags) = tag_line(c) {
        write!(body, "\n{tags}\n").unwrap();
    }
    write!(body, "\n{}\n", hidden_text(&hidden_comment(c, false))).unwrap();
    body
}

/// One root or reply as a list item of a review body, at `depth` (0 or 1).
fn item(body: &mut String, depth: usize, lead: &str, c: &Value) {
    let indent = "  ".repeat(depth);
    let said = said(c);
    let mut text = lead.to_string();
    if !said.is_empty() {
        write!(text, ": {said}").unwrap();
    }
    if let Some(s) = c["suggestion"].as_str() {
        write!(text, "\n{}", suggestion(s)).unwrap();
    }
    if let Some(tags) = tag_line(c) {
        write!(text, "\n{tags}").unwrap();
    }
    let mut lines = text.lines();
    writeln!(body, "{indent}- {}", lines.next().unwrap_or("")).unwrap();
    for line in lines {
        if line.is_empty() {
            body.push('\n');
        } else {
            writeln!(body, "{indent}  {line}").unwrap();
        }
    }
}

/// The Conventional Comments prefix and the body.
fn said(c: &Value) -> String {
    let body = text(c, "body");
    let Some(kind) = c["kind"].as_str() else {
        return body.to_string();
    };
    let decoration = match c["blocking"].as_bool() {
        Some(true) => " (blocking)",
        Some(false) => " (non-blocking)",
        None => "",
    };
    if body.is_empty() {
        format!("**{kind}{decoration}:**")
    } else {
        format!("**{kind}{decoration}:** {body}")
    }
}

fn suggestion(s: &str) -> String {
    let longest = longest_run(s, '`');
    let fence = "`".repeat(longest.max(2) + 1);
    let s = s.strip_suffix('\n').unwrap_or(s);
    format!("{fence}suggestion\n{s}\n{fence}")
}

/// Who wrote it: one GitHub user posts for every author.
fn author_line(a: &Value) -> String {
    let mut s = format!("**{}**", text(a, "name"));
    for key in ["type", "model"] {
        if let Some(v) = a[key].as_str() {
            write!(s, " · {v}").unwrap();
        }
    }
    s
}

fn tag_line(item: &Value) -> Option<String> {
    tags_line(&items(&item["tags"]).collect::<Vec<_>>())
}

/// The tags of an item that are not stale: on the diff and on annotations the others describe
/// an earlier head.
fn current_tags<'v>(item: &'v Value, head: &str) -> Vec<&'v Value> {
    items(&item["tags"])
        .filter(|t| !is_stale(t, head))
        .collect()
}

fn tags_line(tags: &[&Value]) -> Option<String> {
    let tags: Vec<String> = tags
        .iter()
        .map(|t| {
            let id = text(t, "id");
            let label = match t["value"].as_f64() {
                Some(v) => format!("{id} {}", raw_number(&t["value"], v)),
                None => id.to_string(),
            };
            // A grade without its reason tells a reader on GitHub nothing to act on.
            match t["reason"].as_str().filter(|r| !r.trim().is_empty()) {
                Some(reason) => format!("{label}: {}", reason.trim()),
                None => label,
            }
        })
        .collect();
    (!tags.is_empty()).then(|| format!("<sub>{}</sub>", html(&tags.join(" · "))))
}

/// What GitHub has no field for. `in_body` adds where the comment pointed and which comment it
/// answers, as a line of a review body has neither.
fn hidden_comment(c: &Value, in_body: bool) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), c["id"].clone());
    out.insert("author".into(), c["author"].clone());
    let mut keys = vec![
        "reply_to",
        "kind",
        "blocking",
        "to",
        "tags",
        "status",
        "status_reason",
        "applied_in",
    ];
    if in_body {
        keys.extend(["path", "side", "line", "start_side", "start_line"]);
    }
    copy(&mut out, c, &keys);
    Value::Object(out)
}

/// The hidden block. Its JSON writes `<` and `>` as escapes, so nothing in it, `-->` and `--!>`
/// included, can end the HTML comment early, and it parses back to the same value.
fn hidden_text(value: &Value) -> String {
    let json = value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    format!("{MARK}{json}{MARK_END}")
}

fn copy(out: &mut Map<String, Value>, from: &Value, keys: &[&str]) {
    for key in keys {
        if let Some(v) = from.get(*key).filter(|v| !v.is_null()) {
            out.insert((*key).to_string(), v.clone());
        }
    }
}

fn location(c: &Value) -> String {
    let mut s = code(text(c, "path"));
    let side = c["side"].as_str();
    if let Some(side) = side {
        write!(s, " {side}").unwrap();
    }
    match (c["start_line"].as_u64(), c["line"].as_u64()) {
        (Some(start), Some(line)) => {
            if let Some(start_side) = c["start_side"].as_str().filter(|s| Some(*s) != side) {
                write!(s, " {start_side} {start}–{line}").unwrap();
            } else {
                write!(s, " {start}–{line}").unwrap();
            }
        }
        (None, Some(line)) => write!(s, " {line}").unwrap(),
        _ => {}
    }
    s
}

fn closed_count(n: usize) -> String {
    count(n, "closed thread", "closed threads")
}

fn closed_sentence(n: usize) -> String {
    if n == 1 {
        "1 closed thread is not shown.".into()
    } else {
        format!("{n} closed threads are not shown.")
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A code span that holds any text, backticks included.
fn code(s: &str) -> String {
    let fence = "`".repeat(longest_run(s, '`') + 1);
    if s.starts_with('`') || s.ends_with('`') {
        format!("{fence} {s} {fence}")
    } else {
        format!("{fence}{s}{fence}")
    }
}

fn longest_run(s: &str, ch: char) -> usize {
    let (mut best, mut run) = (0, 0);
    for c in s.chars() {
        run = if c == ch { run + 1 } else { 0 };
        best = best.max(run);
    }
    best
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
