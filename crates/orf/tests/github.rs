//! The GitHub export (ORF "GitHub mapping", DESIGN §6 "GitHub"): from a view, the pull
//! request's diff and what the pull request already has, the requests to send.

use orf::{
    Export, OnGitHub, Request, UnifiedDiff, github_export, hidden_block, parse_unified_diff,
};
use serde_json::{Value, json};

const EXAMPLES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/spec/open-review-format/examples"
);

fn read(name: &str) -> String {
    std::fs::read_to_string(format!("{EXAMPLES}/{name}")).expect("example readable")
}

fn example_view(name: &str) -> Value {
    serde_json::from_str(&read(&format!("{name}.review.json"))).unwrap()
}

fn example_diff(name: &str) -> UnifiedDiff {
    parse_unified_diff(&read(&format!("{name}.diff"))).unwrap()
}

const DIFF: &str = "\
diff --git a/src/A.kt b/src/A.kt
index 1111111..2222222 100644
--- a/src/A.kt
+++ b/src/A.kt
@@ -1,4 +1,5 @@ class A
 one
-two
+TWO
+three
 four
 five
@@ -20,3 +21,3 @@ fun b()
 twenty
-old
+new
 end
";

fn diff() -> UnifiedDiff {
    parse_unified_diff(DIFF).unwrap()
}

fn author(name: &str) -> Value {
    json!({ "name": name, "type": "agent", "model": "claude-opus-5-5", "version": "1.0" })
}

fn view(reviews: Value, comments: Value) -> Value {
    json!({
        "format": "open-review-format",
        "version": "0.1",
        "diff": { "base": "a1", "head": "h2" },
        "reviews": reviews,
        "comments": comments,
    })
}

fn review(id: &str, head: &str, verdict: &str) -> Value {
    json!({ "id": id, "author": author("reviewer"), "head": head, "verdict": verdict,
            "body": format!("Review {id}.") })
}

fn comment(id: &str, review: Option<&str>, extra: Value) -> Value {
    let mut c = json!({ "id": id, "author": author("reviewer"), "body": format!("Body of {id}.") });
    if let Some(r) = review {
        c["review_id"] = json!(r);
    }
    for (k, v) in extra.as_object().unwrap() {
        c[k] = v.clone();
    }
    c
}

fn on_line(path: &str, line: u64) -> Value {
    json!({ "path": path, "side": "RIGHT", "line": line })
}

fn export(view: &Value, diff: &UnifiedDiff) -> Export {
    github_export(view, diff, &OnGitHub::default(), false, "risk")
}

fn reviews(export: &Export) -> Vec<&Value> {
    export
        .requests
        .iter()
        .filter_map(|r| match r {
            Request::Review { body, .. } => Some(body),
            Request::Reply { .. } => None,
        })
        .collect()
}

fn the_review<'e>(export: &'e Export, id: &str) -> &'e Value {
    export
        .requests
        .iter()
        .find_map(|r| match r {
            Request::Review { id: Some(i), body } if i == id => Some(body),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no review {id} in {:#?}", export.requests))
}

fn own_review(export: &Export) -> Option<&Value> {
    export.requests.iter().find_map(|r| match r {
        Request::Review { id: None, body } => Some(body),
        _ => None,
    })
}

fn inline<'v>(review: &'v Value, id: &str) -> Option<&'v Value> {
    review["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| hidden_block(c["body"].as_str().unwrap()).is_some_and(|h| h["id"] == id))
}

fn body(review: &Value) -> &str {
    review["body"].as_str().unwrap()
}

/// What GitHub would list after the requests were sent: reviews and review comments with ids.
fn github_after(before: &OnGitHub, export: &Export, poster: &str) -> OnGitHub {
    let mut reviews = before.reviews.clone();
    let mut comments = before.comments.clone();
    let mut next = 1000 + reviews.len() as u64 + comments.len() as u64;
    for request in &export.requests {
        next += 1;
        match request {
            Request::Review { body, .. } => {
                let review_id = next;
                reviews.push(
                    json!({ "id": review_id, "body": body["body"], "commit_id": body["commit_id"],
                                     "user": { "login": poster } }),
                );
                for c in body["comments"].as_array().into_iter().flatten() {
                    next += 1;
                    comments.push(json!({ "id": next, "pull_request_review_id": review_id,
                                          "body": c["body"], "path": c["path"], "line": c["line"] }));
                }
            }
            Request::Reply {
                root,
                comment_id,
                body,
                ..
            } => {
                let target = comment_id.unwrap_or_else(|| {
                    comments
                        .iter()
                        .find(|c| {
                            c["in_reply_to_id"].is_null()
                                && hidden_block(c["body"].as_str().unwrap())
                                    .is_some_and(|h| h["id"] == *root)
                        })
                        .and_then(|c| c["id"].as_u64())
                        .expect("the root's inline comment exists before its reply")
                });
                comments.push(json!({ "id": next, "in_reply_to_id": target, "body": body }));
            }
        }
    }
    OnGitHub { reviews, comments }
}

#[test]
fn a_current_review_becomes_one_github_review_on_its_commit_with_the_mapped_verdict() {
    for (verdict, event) in [
        ("APPROVE", "APPROVE"),
        ("REJECT", "REQUEST_CHANGES"),
        ("COMMENT", "COMMENT"),
    ] {
        let v = view(json!([review("r1", "h2", verdict)]), json!([]));
        let out = export(&v, &diff());
        assert_eq!(out.requests.len(), 1, "{verdict}");
        let r = the_review(&out, "r1");
        assert_eq!(r["event"], event);
        assert_eq!(r["commit_id"], "h2");
        assert!(body(r).contains("Review r1."));
    }
}

#[test]
fn a_worktree_review_has_no_commit_id() {
    let mut v = view(json!([review("r1", "WORKTREE", "COMMENT")]), json!([]));
    v["diff"]["head"] = json!("WORKTREE");
    let out = export(&v, &diff());
    let r = the_review(&out, "r1");
    assert!(r.get("commit_id").is_none(), "{r}");
}

#[test]
fn a_stale_review_is_not_posted_and_is_named_in_the_notes() {
    let v = view(
        json!([
            review("r0", "old1", "REJECT"),
            review("r1", "h2", "APPROVE")
        ]),
        json!([comment("c1", Some("r0"), on_line("src/A.kt", 2))]),
    );
    let out = export(&v, &diff());
    assert_eq!(reviews(&out).len(), 1);
    the_review(&out, "r1");
    let notes = out.notes.join("\n");
    assert!(
        notes.contains("r0") && notes.contains("old1") && notes.contains("stale"),
        "{notes}"
    );
    assert!(!format!("{:?}", out.requests).contains("Body of c1"));
}

#[test]
fn open_threads_outside_any_review_go_into_one_comment_review_of_the_tools_own() {
    let mut v = view(
        json!([review("r1", "h2", "APPROVE")]),
        json!([
            comment(
                "g1",
                None,
                json!({ "path": "src/A.kt", "side": "RIGHT", "line": 3, "body": "",
                "tags": [{ "id": "risk", "by": "risk@1", "value": 0.7, "reason": "Adds a line.", "head": "h2" }] })
            ),
            comment("n1", None, json!({ "body": "Note on the whole change." })),
            comment("c1", Some("r1"), on_line("src/A.kt", 22)),
        ]),
    );
    v["tags"] = json!([{ "id": "risk", "by": "risk@1", "value": 0.7 }, { "id": "untested", "by": "coder@1" },
        { "id": "old", "by": "x@1", "head": "h1" }]);
    let out = export(&v, &diff());
    assert_eq!(reviews(&out).len(), 2);
    let own = own_review(&out).expect("the tool's own review");
    assert_eq!(own["event"], "COMMENT");
    assert_eq!(own["commit_id"], "h2");
    assert!(inline(own, "g1").is_none(), "an annotation is not a thread");
    assert!(
        inline(own, "c1").is_none(),
        "no thread of someone else's review"
    );
    let text = body(own);
    assert!(text.contains("Note on the whole change."), "{text}");
    assert!(
        text.contains("<sub>risk 0.7 · untested</sub>"),
        "the diff's tags: {text}"
    );
    // The hunks by group, each with file, header, grade and reason.
    let first = text.find("### risk").expect("the graded group");
    let second = text.find("### Not graded").expect("the ungraded group");
    assert!(first < second, "{text}");
    assert!(
        text.contains("- `src/A.kt` `@@ -1,4 +1,5 @@ class A` · **risk 0.7**: Adds a line."),
        "{text}"
    );
    assert!(
        text.contains("- `src/A.kt` `@@ -20,3 +21,3 @@ fun b()`"),
        "{text}"
    );
    assert!(
        !text.contains("old"),
        "a stale diff tag is not posted: {text}"
    );
    // The review it belongs to is r1's, posted first.
    assert!(matches!(&out.requests[0], Request::Review { id: Some(id), .. } if id == "r1"));
}

#[test]
fn without_such_threads_and_diff_tags_there_is_no_review_of_the_tools_own() {
    let v = view(json!([review("r1", "h2", "APPROVE")]), json!([]));
    assert!(own_review(&export(&v, &diff())).is_none());
    let mut tagged = v.clone();
    tagged["tags"] = json!([{ "id": "risk", "by": "risk@1", "value": 0.2 }]);
    let out = export(&tagged, &diff());
    let own = own_review(&out).expect("the diff's tags alone make one");
    assert!(body(own).contains("<sub>risk 0.2</sub>"));
    let mut stale = v.clone();
    stale["tags"] = json!([{ "id": "risk", "by": "risk@1", "value": 0.2, "head": "h1" }]);
    assert!(
        own_review(&export(&stale, &diff())).is_none(),
        "stale diff tags make none"
    );
}

#[test]
fn current_annotations_alone_make_the_tools_review_and_stale_ones_do_not() {
    let note = |head: &str| {
        comment(
            "a1",
            None,
            json!({ "body": "", "tags": [{ "id": "untested", "by": "coder@1", "head": head }] }),
        )
    };
    let v = view(json!([review("r1", "h2", "APPROVE")]), json!([note("h2")]));
    let out = export(&v, &diff());
    let own = own_review(&out).expect("a current annotation makes one");
    assert!(inline(own, "a1").is_none());
    let text = body(own);
    assert!(
        text.contains("- the whole change: <sub>untested</sub>"),
        "{text}"
    );
    let stale = view(json!([review("r1", "h2", "APPROVE")]), json!([note("h1")]));
    assert!(own_review(&export(&stale, &diff())).is_none());
}

#[test]
fn a_labelled_worktree_head_has_no_commit_id() {
    let mut v = view(json!([review("r1", "WORKTREE:wip", "COMMENT")]), json!([]));
    v["diff"]["head"] = json!("WORKTREE:wip");
    let out = export(&v, &diff());
    assert!(the_review(&out, "r1").get("commit_id").is_none());
}

#[test]
fn the_tools_review_lists_the_groups_of_graded_in_reading_order() {
    let out = export(&example_view("graded"), &example_diff("graded"));
    let text = body(own_review(&out).unwrap()).to_string();
    let at = |s: &str| text.find(s).unwrap_or_else(|| panic!("{s} not in {text}"));
    assert!(at("### Read carefully") < at("### Not graded"));
    assert!(at("### Not graded") < at("### Read\n"));
    assert!(at("### Read\n") < at("### Skim"));
    // Highest first within a group: the test (0.1) before the import (0.05).
    assert!(at("PriceServiceTest.kt") < at("@@ -12,6 +12,7 @@"));
    assert!(text.contains("**risk 0.45**: A path variable goes straight to the service."));
}

#[test]
fn a_comment_is_inline_only_when_the_diff_has_its_line_and_start_line() {
    let v = view(
        json!([review("r1", "h2", "COMMENT")]),
        json!([
            comment("in", Some("r1"), on_line("src/A.kt", 3)),
            comment(
                "range",
                Some("r1"),
                json!({ "path": "src/A.kt", "side": "RIGHT",
                "start_side": "RIGHT", "start_line": 2, "line": 4 })
            ),
            comment(
                "left",
                Some("r1"),
                json!({ "path": "src/A.kt", "side": "LEFT", "line": 2 })
            ),
            comment("noline", Some("r1"), on_line("src/A.kt", 12)),
            comment(
                "nostart",
                Some("r1"),
                json!({ "path": "src/A.kt", "side": "RIGHT",
                "start_line": 10, "line": 21 })
            ),
            comment(
                "hunks",
                Some("r1"),
                json!({ "path": "src/A.kt", "side": "RIGHT",
                "start_line": 4, "line": 22 })
            ),
            comment("otherfile", Some("r1"), on_line("src/B.kt", 3)),
            comment("file", Some("r1"), json!({ "path": "src/A.kt" })),
            comment("whole", Some("r1"), json!({})),
            comment(
                "orphan",
                Some("r1"),
                json!({ "path": "src/A.kt", "side": "RIGHT", "line": 3,
                "status": "orphaned" })
            ),
        ]),
    );
    let out = export(&v, &diff());
    let r = the_review(&out, "r1");
    assert_eq!(
        inline(r, "in").unwrap(),
        &json!({ "path": "src/A.kt", "line": 3, "side": "RIGHT", "body": inline(r, "in").unwrap()["body"] })
    );
    let range = inline(r, "range").unwrap();
    assert_eq!(range["start_line"], 2);
    assert_eq!(range["start_side"], "RIGHT");
    assert_eq!(range["line"], 4);
    assert_eq!(inline(r, "left").unwrap()["side"], "LEFT");
    let text = body(r);
    for id in [
        "noline",
        "nostart",
        "hunks",
        "otherfile",
        "file",
        "whole",
        "orphan",
    ] {
        assert!(inline(r, id).is_none(), "{id} is not inline");
        assert!(
            text.contains(&format!("Body of {id}.")),
            "{id} is a line of the body: {text}"
        );
    }
    assert!(text.contains("`src/A.kt` RIGHT 12"), "{text}");
    assert!(text.contains("`src/A.kt` RIGHT 10–21"), "{text}");
    assert!(text.contains("orphaned"), "{text}");
    let hidden = hidden_block(text).unwrap();
    let ids: Vec<&str> = hidden["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "noline",
            "nostart",
            "hunks",
            "otherfile",
            "file",
            "whole",
            "orphan"
        ]
    );
}

#[test]
fn closed_threads_are_not_posted_and_the_body_counts_them() {
    let v = view(
        json!([review("r1", "h2", "COMMENT")]),
        json!([
            comment(
                "a",
                Some("r1"),
                json!({ "path": "src/A.kt", "side": "RIGHT", "line": 3, "status": "resolved" })
            ),
            comment(
                "b",
                Some("r1"),
                json!({ "status": "wontfix", "status_reason": "Later." })
            ),
            comment("b1", None, json!({ "reply_to": "b" })),
            comment("c", None, json!({ "status": "resolved" })),
            comment("d", None, json!({ "status": "wontfix" })),
            comment("e", None, json!({})),
        ]),
    );
    let out = export(&v, &diff());
    let all = format!("{:?}", out.requests);
    for id in ["a", "b", "b1", "c", "d"] {
        assert!(
            !all.contains(&format!("Body of {id}.")),
            "{id} is not posted"
        );
    }
    assert!(body(the_review(&out, "r1")).contains("2 closed threads are not shown."));
    assert!(body(own_review(&out).unwrap()).contains("2 closed threads are not shown."));
    let only_one = view(
        json!([]),
        json!([comment("c", None, json!({ "status": "resolved" }))]),
    );
    let out = export(&only_one, &diff());
    assert!(out.requests.is_empty());
    assert!(
        out.notes.join("\n").contains("1 closed thread"),
        "{:?}",
        out.notes
    );
}

#[test]
fn a_body_starts_with_its_author_and_ends_with_the_hidden_block() {
    let mut c = comment(
        "c1",
        Some("r1"),
        json!({ "path": "src/A.kt", "side": "RIGHT", "line": 3, "kind": "issue", "blocking": true,
                "to": "coding-agent", "suggestion": "THREE",
                "tags": [{ "id": "security/x", "by": "sec@1", "value": 0.55 }, { "id": "noise", "by": "me" }] }),
    );
    c["author"] = json!({ "name": "sjors", "type": "human" });
    let v = view(json!([review("r1", "h2", "REJECT")]), json!([c]));
    let out = export(&v, &diff());
    let r = the_review(&out, "r1");
    assert!(
        body(r).starts_with("**reviewer** · agent · claude-opus-5-5\n"),
        "{}",
        body(r)
    );
    let text = inline(r, "c1").unwrap()["body"].as_str().unwrap();
    assert!(
        text.starts_with("**sjors** · human\n\n**issue (blocking):** Body of c1.\n"),
        "{text}"
    );
    assert!(text.contains("\n```suggestion\nTHREE\n```\n"), "{text}");
    assert!(
        text.contains("\n<sub>security/x 0.55 · noise</sub>\n"),
        "{text}"
    );
    assert!(text.trim_end().ends_with("-->"), "{text}");
    let at_sub = text.find("<sub>").unwrap();
    let at_suggestion = text.find("```suggestion").unwrap();
    assert!(at_suggestion < at_sub && at_sub < text.find("<!-- open-review-format:").unwrap());
    let hidden = hidden_block(text).unwrap();
    assert_eq!(hidden["id"], "c1");
    assert_eq!(hidden["kind"], "issue");
    assert_eq!(hidden["blocking"], true);
    assert_eq!(hidden["to"], "coding-agent");
    assert_eq!(hidden["author"]["name"], "sjors");
    assert_eq!(hidden["tags"][0]["value"], 0.55);
    let review_hidden = hidden_block(body(r)).unwrap();
    assert_eq!(review_hidden["id"], "r1");
    assert_eq!(review_hidden["head"], "h2");
}

#[test]
fn a_tag_with_a_reason_shows_it_next_to_its_value() {
    let c = comment(
        "c1",
        Some("r1"),
        json!({ "path": "src/A.kt", "side": "RIGHT", "line": 3,
                "tags": [{ "id": "risk", "by": "risk@1", "value": 0.7, "reason": "A public signature." },
                         { "id": "untested", "by": "me", "reason": " " }] }),
    );
    let v = view(json!([review("r1", "h2", "COMMENT")]), json!([c]));
    let out = export(&v, &diff());
    let text = inline(the_review(&out, "r1"), "c1").unwrap()["body"]
        .as_str()
        .unwrap();
    assert!(
        text.contains("\n<sub>risk 0.7: A public signature. · untested</sub>\n"),
        "{text}"
    );
}

#[test]
fn the_prefix_follows_kind_and_blocking() {
    let v = view(
        json!([review("r1", "h2", "COMMENT")]),
        json!([
            comment(
                "a",
                Some("r1"),
                json!({ "kind": "nitpick", "blocking": false })
            ),
            comment("b", Some("r1"), json!({ "kind": "note" })),
            comment("c", Some("r1"), json!({})),
        ]),
    );
    let text = body(the_review(&export(&v, &diff()), "r1")).to_string();
    assert!(
        text.contains("**nitpick (non-blocking):** Body of a."),
        "{text}"
    );
    assert!(text.contains("**note:** Body of b."), "{text}");
    assert!(
        text.contains("· claude-opus-5-5 on the whole change: Body of c."),
        "{text}"
    );
}

#[test]
fn a_body_with_an_end_of_comment_cannot_end_the_hidden_block_and_its_json_parses_back() {
    let nasty = "Ends here --> and <!-- open-review-format: {\"id\":\"fake\"} --> --!> too";
    let mut c = comment("c1", Some("r1"), on_line("src/A.kt", 3));
    c["body"] = json!(nasty);
    c["tags"] = json!([{ "id": "x/y", "by": "a-->b", "reason": nasty }]);
    let mut r = review("r1", "h2", "COMMENT");
    r["body"] = json!(nasty);
    let v = view(json!([r]), json!([c]));
    let out = export(&v, &diff());
    let review = the_review(&out, "r1");
    let text = inline(review, "c1").unwrap()["body"].as_str().unwrap();
    let block = &text[text.rfind("<!-- open-review-format: ").unwrap()..];
    assert_eq!(block.matches("-->").count(), 1, "{block}");
    assert!(!block.contains("--!>"));
    let hidden = hidden_block(text).unwrap();
    assert_eq!(hidden["id"], "c1");
    assert_eq!(hidden["tags"][0]["reason"], nasty);
    assert_eq!(hidden["tags"][0]["by"], "a-->b");
    assert_eq!(hidden_block(body(review)).unwrap()["id"], "r1");
}

#[test]
fn the_pull_requests_author_posts_every_review_as_a_comment_with_the_verdict_first() {
    let v = view(
        json!([review("r1", "h2", "REJECT"), review("r2", "h2", "APPROVE")]),
        json!([]),
    );
    let out = github_export(&v, &diff(), &OnGitHub::default(), true, "risk");
    for (id, verdict) in [("r1", "REJECT"), ("r2", "APPROVE")] {
        let r = the_review(&out, id);
        assert_eq!(r["event"], "COMMENT");
        let first = body(r).lines().next().unwrap();
        assert_eq!(first, format!("**Verdict: {verdict}**"));
        assert_eq!(hidden_block(body(r)).unwrap()["verdict"], verdict);
    }
}

#[test]
fn replies_follow_their_review_and_go_to_the_roots_inline_comment() {
    let v = view(
        json!([review("r1", "h2", "COMMENT")]),
        json!([
            comment("c1", Some("r1"), on_line("src/A.kt", 3)),
            comment("c2", None, json!({ "reply_to": "c1", "kind": "question" })),
            comment("c3", None, json!({ "reply_to": "c2", "suggestion": "3" })),
            comment("c4", Some("r1"), json!({ "path": "src/A.kt" })),
            comment("c5", None, json!({ "reply_to": "c4" })),
        ]),
    );
    let out = export(&v, &diff());
    assert!(matches!(&out.requests[0], Request::Review { .. }));
    let replies: Vec<(&str, &str, Option<u64>, &str)> = out.requests[1..]
        .iter()
        .map(|r| match r {
            Request::Reply {
                id,
                root,
                comment_id,
                body,
            } => (id.as_str(), root.as_str(), *comment_id, body.as_str()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(
        (replies[0].0, replies[0].1, replies[0].2),
        ("c2", "c1", None)
    );
    assert_eq!((replies[1].0, replies[1].1), ("c3", "c1"));
    assert!(replies[0].3.contains("**question:** Body of c2."));
    assert!(replies[1].3.contains("```suggestion\n3\n```"));
    assert_eq!(hidden_block(replies[1].3).unwrap()["reply_to"], "c2");
    // A reply to a root that is a line of the body is a line under it.
    let text = body(the_review(&out, "r1"));
    let root = text.find("Body of c4.").unwrap();
    let reply = text.find("Body of c5.").unwrap();
    assert!(root < reply, "{text}");
    assert!(
        text[root..reply].contains("\n  - "),
        "nested under its root: {text}"
    );
}

#[test]
fn posting_twice_sends_nothing_the_second_time() {
    for name in ["full", "rework", "graded"] {
        let v = example_view(name);
        let d = example_diff(name);
        let first = github_export(&v, &d, &OnGitHub::default(), false, "risk");
        assert!(!first.requests.is_empty(), "{name}");
        let after = github_after(&OnGitHub::default(), &first, "poster");
        let second = github_export(&v, &d, &after, false, "risk");
        assert!(second.requests.is_empty(), "{name}: {:#?}", second.requests);
        assert!(
            second.notes.join("\n").contains("already"),
            "{name}: {:?}",
            second.notes
        );
    }
}

#[test]
fn a_review_posted_earlier_gets_only_its_new_replies() {
    let mut v = view(
        json!([review("r1", "h2", "COMMENT")]),
        json!([
            comment("c1", Some("r1"), on_line("src/A.kt", 3)),
            comment("c4", Some("r1"), json!({})),
        ]),
    );
    let first = export(&v, &diff());
    let after = github_after(&OnGitHub::default(), &first, "poster");
    let root_id = after
        .comments
        .iter()
        .find(|c| hidden_block(c["body"].as_str().unwrap()).unwrap()["id"] == "c1")
        .unwrap()["id"]
        .as_u64();
    let comments = v["comments"].as_array_mut().unwrap();
    comments.push(comment("c2", None, json!({ "reply_to": "c1" })));
    comments.push(comment("c5", None, json!({ "reply_to": "c4" })));
    let second = github_export(&v, &diff(), &after, false, "risk");
    assert_eq!(second.requests.len(), 1, "{:#?}", second.requests);
    match &second.requests[0] {
        Request::Reply { id, comment_id, .. } => {
            assert_eq!(id, "c2");
            assert_eq!(*comment_id, root_id, "the root's GitHub id is known");
        }
        other => panic!("{other:?}"),
    }
    let notes = second.notes.join("\n");
    assert!(notes.contains("c5") && notes.contains("r1"), "{notes}");
    let third = github_export(
        &v,
        &diff(),
        &github_after(&after, &second, "poster"),
        false,
        "risk",
    );
    assert!(third.requests.is_empty());
}

#[test]
fn the_same_review_id_on_a_new_head_is_a_new_review() {
    let v = view(json!([review("r1", "h2", "APPROVE")]), json!([]));
    let earlier = OnGitHub {
        reviews: vec![
            json!({ "id": 1, "body": "x\n\n<!-- open-review-format: {\"id\":\"r1\",\"head\":\"h1\"} -->" }),
        ],
        comments: vec![],
    };
    let out = github_export(&v, &diff(), &earlier, false, "risk");
    assert_eq!(out.requests.len(), 1);
}

#[test]
fn threads_outside_a_review_already_posted_are_not_posted_again() {
    let mut v = view(
        json!([]),
        json!([comment("g1", None, on_line("src/A.kt", 3))]),
    );
    let first = export(&v, &diff());
    let after = github_after(&OnGitHub::default(), &first, "poster");
    v["comments"]
        .as_array_mut()
        .unwrap()
        .push(comment("g2", None, on_line("src/A.kt", 22)));
    let second = github_export(&v, &diff(), &after, false, "risk");
    let own = own_review(&second).expect("a review for the new thread");
    assert!(inline(own, "g2").is_some());
    assert!(inline(own, "g1").is_none());
}

#[test]
fn hidden_block_reads_the_last_block_only() {
    assert_eq!(hidden_block("no block"), None);
    let text = "a <!-- open-review-format: {\"id\":\"fake\"} --> b\n\n<!-- open-review-format: {\"id\":\"real\"} -->\n";
    assert_eq!(hidden_block(text).unwrap()["id"], "real");
}

#[test]
fn every_request_has_its_endpoint_and_a_json_line() {
    let v = view(
        json!([review("r1", "h2", "COMMENT")]),
        json!([
            comment("c1", Some("r1"), on_line("src/A.kt", 3)),
            comment("c2", None, json!({ "reply_to": "c1" })),
        ]),
    );
    let out = export(&v, &diff());
    let lines: Vec<Value> = out.requests.iter().map(|r| r.to_json(7)).collect();
    assert_eq!(lines[0]["method"], "POST");
    assert_eq!(lines[0]["endpoint"], "repos/{owner}/{repo}/pulls/7/reviews");
    assert_eq!(
        lines[1]["endpoint"],
        "repos/{owner}/{repo}/pulls/7/comments/{comment_id}/replies"
    );
    assert_eq!(lines[1]["comment_id"], json!({ "orf": "c1" }));
    assert_eq!(
        out.requests[1].endpoint(7, Some(55)),
        "repos/{owner}/{repo}/pulls/7/comments/55/replies"
    );
    assert_eq!(
        lines[1]["body"],
        json!({ "body": out.requests[1].payload()["body"] })
    );
}
