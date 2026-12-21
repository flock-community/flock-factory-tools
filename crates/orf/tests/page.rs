//! The review page (DESIGN §6 "The page"): one HTML string from a view and a diff.

use orf::{
    Diagnostic, Rule, UnifiedDiff, check_anchors, fold, is_grade, parse_log, parse_unified_diff,
    render_incomplete, render_page,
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

fn graded() -> String {
    render_page(
        &example_view("graded"),
        Some(&example_diff("graded")),
        &[],
        "risk",
    )
}

/// The `id`s of elements with this class, in page order.
fn ids_of(html: &str, class: &str) -> Vec<String> {
    let needle = format!("class=\"{class}\" id=\"");
    html.match_indices(&needle)
        .map(|(at, _)| {
            let rest = &html[at + needle.len()..];
            rest[..rest.find('"').unwrap()].to_string()
        })
        .collect()
}

fn texts_of(html: &str, class: &str) -> Vec<String> {
    let needle = format!("<h2 class=\"{class}\">");
    html.match_indices(&needle)
        .map(|(at, _)| {
            let rest = &html[at + needle.len()..];
            rest[..rest.find('<').unwrap()].to_string()
        })
        .collect()
}

/// Every group in page order: its heading, and whether it has hunks. A group without hunks is
/// one muted line, not a section.
fn groups(html: &str) -> Vec<(String, bool)> {
    let section = "<h2 class=\"group\">";
    let empty = "<p class=\"muted nohunks\" id=\"";
    let mut found: Vec<(usize, String, bool)> = html
        .match_indices(section)
        .map(|(at, _)| {
            let rest = &html[at + section.len()..];
            (at, rest[..rest.find('<').unwrap()].to_string(), true)
        })
        .collect();
    for (at, _) in html.match_indices(empty) {
        let rest = &html[at + empty.len()..];
        let rest = &rest[rest.find('>').unwrap() + 1..];
        let line = &rest[..rest.find('<').unwrap()];
        let title = line
            .strip_suffix(": no hunks")
            .unwrap_or_else(|| panic!("not a line without hunks: {line}"));
        found.push((at, title.to_string(), false));
    }
    found.sort();
    found
        .into_iter()
        .map(|(_, title, any)| (title, any))
        .collect()
}

fn position(html: &str, needle: &str) -> usize {
    html.find(needle)
        .unwrap_or_else(|| panic!("{needle} not on the page"))
}

const DIFF: &str = "\
diff --git a/f.kt b/f.kt
index 1111111..2222222 100644
--- a/f.kt
+++ b/f.kt
@@ -10,3 +10,4 @@ fun a()
 ten
-eleven
+eleven!
+eleven-and-a-half
 twelve
@@ -30,2 +31,2 @@
 thirty
-thirty-one
+thirty-one!
";

fn view(comments: Value) -> Value {
    json!({
        "format": "open-review-format",
        "version": "0.1",
        "diff": { "base": "b1", "head": "h1" },
        "comments": comments,
    })
}

fn root(id: &str, extra: Value) -> Value {
    let mut c = json!({ "id": id, "author": { "type": "human", "name": "ann" }, "body": format!("body of {id}") });
    c.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    c
}

/// An annotation: a root with an empty body and no kind, as grades are.
fn annotation(id: &str, extra: Value) -> Value {
    let mut c = root(id, extra);
    c["body"] = json!("");
    c
}

fn page(view: &Value) -> String {
    render_page(view, Some(&parse_unified_diff(DIFF).unwrap()), &[], "risk")
}

// ---- order

#[test]
fn graded_hunks_come_read_carefully_not_graded_read_skim() {
    let html = graded();
    assert_eq!(
        texts_of(&html, "group"),
        ["Read carefully", "Not graded", "Read", "Skim"]
    );
    // Files in diff order: 0 PriceController, 1 PriceService (two hunks), 2 application.yaml,
    // 3 PriceServiceTest. Within Skim the test (0.1) comes before the import (0.05).
    assert_eq!(
        ids_of(&html, "hunk"),
        ["h-1-1", "h-2-0", "h-0-0", "h-3-0", "h-1-0"]
    );
}

#[test]
fn without_a_definition_there_is_one_group_and_ungraded_hunks_come_second() {
    let comments = json!([annotation(
        "a",
        json!({ "path": "f.kt", "side": "RIGHT", "line": 31,
            "tags": [{ "id": "risk", "by": "x@1", "value": 0.2 }] })
    ),]);
    let html = page(&view(comments));
    assert_eq!(texts_of(&html, "group"), ["risk", "Not graded"]);
    assert_eq!(ids_of(&html, "hunk"), ["h-0-1", "h-0-0"]);
}

#[test]
fn the_grade_is_the_highest_value_on_an_annotation_and_threads_do_not_count() {
    let comments = json!([
        annotation(
            "a",
            json!({ "path": "f.kt", "side": "RIGHT", "line": 10,
            "tags": [{ "id": "risk", "by": "x@1", "value": 0.2 }, { "id": "risk", "by": "y@1", "value": 0.4 }] })
        ),
        root(
            "b",
            json!({ "path": "f.kt", "side": "RIGHT", "line": 31, "status": "resolved",
            "tags": [{ "id": "risk", "by": "x@1", "value": 0.9 }] })
        ),
        annotation(
            "c",
            json!({ "path": "f.kt", "side": "RIGHT", "line": 32,
            "tags": [{ "id": "risk", "by": "x@1", "value": 0.3 }] })
        ),
    ]);
    let html = page(&view(comments));
    // 0.4 beats 0.3; the thread's 0.9 is not a grade.
    assert_eq!(ids_of(&html, "hunk"), ["h-0-0", "h-0-1"]);
    assert_eq!(texts_of(&html, "group"), ["risk"], "both hunks are graded");
}

#[test]
fn tag_orders_by_another_tag() {
    let view = example_view("full");
    let html = render_page(&view, Some(&example_diff("full")), &[], "attention");
    assert_eq!(
        groups(&html),
        // `attention 0.8` is on c1, a thread: a grade is an annotation, so no hunk is graded.
        [
            ("A decision the story did not cover".to_string(), false),
            ("Not graded".to_string(), true),
            ("Routine change, skim".to_string(), false)
        ]
    );
    assert_eq!(ids_of(&html, "hunk"), ["h-0-0"]);
    // The top's count still links to a group without hunks.
    assert!(html.contains(
        "<p class=\"muted nohunks\" id=\"g-0\">A decision the story did not cover: no hunks</p>"
    ));
    assert!(!html.contains("No hunks."), "no section for an empty group");
}

// ---- top

#[test]
fn the_top_shows_the_diff_reviews_tags_counts_and_open_blocking_threads() {
    let html = graded();
    let top = &html[..position(&html, "class=\"group\"")];
    for text in [
        "flock/price-service",
        "a1b2c3d",
        "f0e1d2c",
        "PRICE-131",
        "REJECT",
        "One blocking issue: the new setting is never read.",
        "The highest hunk; it changes a public signature.",
        "href=\"#t-c2\"",
        "href=\"#g-0\"",
    ] {
        assert!(top.contains(text), "{text} not in the top");
    }
    assert!(!top.contains("href=\"#t-c3\""), "c3 is not blocking");
}

#[test]
fn a_stale_or_superseded_review_is_marked() {
    let html = render_page(
        &example_view("rework"),
        Some(&example_diff("rework")),
        &[],
        "risk",
    );
    // r1 and r2 looked at the earlier head, and r3 and r4 are their authors' later reviews.
    assert_eq!(html.matches("stale: looked at d4e5f6a").count(), 2);
    assert_eq!(html.matches(">superseded</span>").count(), 2);
    assert_eq!(html.matches("class=\"stale\"").count(), 4);
    // The diff's only tag is of the earlier head.
    assert!(!html.contains("Tags on the change"));
}

#[test]
fn annotations_that_are_not_current_are_left_out_and_orphaned_threads_are_open() {
    let mut v = view(json!([
        annotation(
            "old",
            json!({ "path": "f.kt", "side": "RIGHT", "line": 10,
            "tags": [{ "id": "risk", "by": "x@1", "value": 0.9, "head": "h0" }] })
        ),
        annotation(
            "now",
            json!({ "path": "f.kt", "tags": [{ "id": "note/x", "by": "x@1", "head": "h1" },
                { "id": "note/gone", "by": "x@1", "head": "h0" }] })
        ),
        root(
            "orph",
            json!({ "path": "f.kt", "side": "RIGHT", "line": 10, "status": "orphaned",
                "blocking": true })
        ),
    ]));
    v["diff"]["head"] = json!("h1");
    let html = page(&v);
    assert!(!html.contains("id=\"t-old\""), "a stale grade is no grade");
    assert_eq!(texts_of(&html, "group"), ["Not graded"]);
    assert!(html.contains("id=\"t-now\"") && html.contains("note/x"));
    assert!(
        !html.contains("note/gone"),
        "a stale tag on an annotation is left out"
    );
    assert!(
        html.contains("<div class=\"thread\" id=\"t-orph\">"),
        "open, not folded"
    );
    assert!(html.contains("href=\"#t-orph\""), "an open blocking thread");
}

#[test]
fn every_diagnostic_is_listed_at_the_top() {
    let view = view(json!([root(
        "a",
        json!({ "path": "g.kt", "side": "RIGHT", "line": 3 })
    )]));
    let diff = parse_unified_diff(DIFF).unwrap();
    let mut diagnostics = check_anchors(&view, &diff);
    diagnostics.push(Diagnostic {
        rule: Rule::StaleReview,
        at: "/reviews/0".into(),
        message: "review r1 looked at <old>.".into(),
    });
    let html = render_page(&view, Some(&diff), &diagnostics, "risk");
    let top = &html[..position(&html, "<main>")];
    assert!(top.contains("error[path-not-in-diff] /comments/0/path"));
    assert!(top.contains("warning[stale-review] /reviews/0: review r1 looked at &lt;old&gt;."));
}

// ---- a hunk

#[test]
fn a_grade_shows_its_value_as_written_its_band_who_why_and_the_question() {
    let html = graded();
    let hunk = &html[position(&html, "id=\"h-1-1\"")..position(&html, "id=\"h-2-0\"")];
    for text in [
        "src/main/kotlin/PriceService.kt",
        "@@ -38,8 +39,13 @@ class PriceService(",
        "<span class=\"value\">0.7</span> <span class=\"meaning\">Read carefully</span>",
        "risk-agent@1.0",
        "Changes a public signature and adds a lookup that can throw.",
        "public-api",
        "0.8",
        "Should an unknown store be a 404 or a 400 for the caller?",
    ] {
        assert!(hunk.contains(text), "{text} not in the hunk");
    }
    let skim = &html[position(&html, "id=\"h-1-0\"")..];
    assert!(skim.contains("<span class=\"value\">0.05</span> <span class=\"meaning\">Skim</span>"));
}

#[test]
fn threads_sit_under_the_line_they_point_at_and_closed_ones_are_folded() {
    let html = graded();
    // c3 on new line 40 (`private val stores`), c1 (resolved) on new line 44.
    let line40 = position(&html, "    private val stores: StoreRepository,");
    let line41 = position(&html, "data-new=\"41\"");
    let c3 = position(&html, "id=\"t-c3\"");
    assert!(line40 < c3 && c3 < line41);
    assert!(html.contains("<details class=\"thread closed\" id=\"t-c1\">"));
    let c1 = &html[position(&html, "id=\"t-c1\"")..];
    let c1 = &c1[..c1.find("</details>").unwrap()];
    assert!(c1.contains("resolved") && c1.contains("Confirmed with the product owner"));
    assert!(
        c1.contains("Agreed: an unknown store is an error."),
        "the reply"
    );
    // c3's reply follows it.
    let c3_block = &html[c3..position(&html, "Renaming in the next commit.")];
    assert!(c3_block.contains("nitpick") && c3_block.contains("non-blocking"));
}

#[test]
fn a_multi_line_comment_sits_under_its_last_line_and_marks_its_range() {
    let comments = json!([root(
        "m",
        json!({ "path": "f.kt", "side": "RIGHT",
        "start_side": "RIGHT", "start_line": 11, "line": 12, "kind": "issue" })
    )]);
    let html = page(&view(comments));
    let thread = position(&html, "id=\"t-m\"");
    assert!(position(&html, "eleven-and-a-half") < thread);
    assert!(thread < position(&html, ">twelve<"));
    let marked: Vec<&str> = html
        .match_indices("class=\"line add range\"")
        .map(|(at, _)| &html[at..at + 80])
        .collect();
    assert_eq!(marked.len(), 2, "{marked:?}");
    assert!(
        !html.contains("class=\"line ctx range\""),
        "ten and twelve are outside"
    );
}

#[test]
fn line_numbers_are_attributes_so_they_are_not_selected_with_the_code() {
    let html = page(&view(json!([])));
    assert!(html.contains("data-old=\"10\" data-new=\"10\""));
    assert!(html.contains("user-select:none"));
}

// ---- not on a hunk

#[test]
fn whole_diff_and_file_threads_come_first_lost_ones_last() {
    let comments = json!([
        root(
            "lost",
            json!({ "path": "f.kt", "side": "RIGHT", "line": 99 })
        ),
        root(
            "orph",
            json!({ "path": "f.kt", "side": "RIGHT", "line": 10, "status": "orphaned" })
        ),
        root("gone", json!({ "path": "g.kt", "side": "LEFT", "line": 1 })),
        root("file", json!({ "path": "f.kt" })),
        root("whole", json!({})),
    ]);
    let html = page(&view(comments));
    let first_hunk = position(&html, "class=\"hunk\"");
    assert!(position(&html, "id=\"t-whole\"") < first_hunk);
    assert!(position(&html, "id=\"t-file\"") < first_hunk);
    let last_hunk = html.rfind("class=\"hunk\"").unwrap();
    let lost = position(&html, "class=\"lost\"");
    assert!(last_hunk < lost);
    for id in ["lost", "orph", "gone"] {
        assert!(position(&html, &format!("id=\"t-{id}\"")) > lost, "{id}");
    }
    let tail = &html[lost..];
    assert!(tail.contains("f.kt RIGHT 99") && tail.contains("g.kt LEFT 1"));
}

// ---- safety and robustness

#[test]
fn everything_from_the_log_and_the_diff_is_escaped() {
    let comments = json!([root(
        "x\" onmouseover=\"alert(1)",
        json!({ "path": "f.kt", "side": "RIGHT", "line": 10,
            "kind": "<b>kind</b>", "blocking": true,
            "body": "<script>alert(\"x\")</script> & 'q'",
            "tags": [{ "id": "risk\"><i>", "by": "<by>", "value": 0.5, "reason": "<r>" }] })
    ),]);
    let mut v = view(comments);
    v["diff"]["repo"] = json!("<repo>");
    let diff = parse_unified_diff(&DIFF.replace("eleven!", "<script>eleven</script>")).unwrap();
    let html = render_page(&v, Some(&diff), &[], "risk\"><i>");
    assert!(!html.contains("<script"), "no script tag");
    assert!(!html.contains("<b>") && !html.contains("<i>") && !html.contains("<by>"));
    assert!(html.contains("&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#39;q&#39;"));
    assert!(html.contains("&lt;script&gt;eleven&lt;/script&gt;"));
    assert!(
        !html.contains("onmouseover=\""),
        "an id cannot leave its attribute"
    );
}

#[test]
fn the_page_is_self_contained_and_deterministic() {
    for name in ["full", "rework", "graded"] {
        let view = example_view(name);
        let diff = example_diff(name);
        let html = render_page(&view, Some(&diff), &[], "risk");
        assert_eq!(html, render_page(&view, Some(&diff), &[], "risk"), "{name}");
        assert!(html.starts_with("<!DOCTYPE html>"));
        for banned in [
            "<script", "http:", "https:", "url(", "@import", "src=", "<link",
        ] {
            assert!(!html.contains(banned), "{name}: {banned}");
        }
        assert!(html.contains("prefers-color-scheme: dark"));
    }
}

#[test]
fn unknown_kinds_tags_and_x_fields_do_not_break_the_page() {
    let comments = json!([root(
        "a",
        json!({ "path": "f.kt", "side": "RIGHT", "line": 10,
        "kind": "wish", "x_tool": { "deep": [1, 2] },
        "tags": [{ "id": "vendor/odd", "by": "z", "value": 1 }, { "id": "plain", "by": "z" }] })
    )]);
    let mut v = view(comments);
    v["x_extra"] = json!("ignored");
    v["definitions"] = json!({ "tags": [{ "id": "risk", "description": "d",
        "bands": [{ "min": 0.0, "max": 0.5, "meaning": "low" }] }] });
    let html = page(&v);
    assert!(html.contains("wish") && html.contains("vendor/odd") && html.contains("plain"));
    assert!(!html.contains("x_tool") && !html.contains("ignored"));
}

#[test]
fn nonsense_shapes_do_not_panic() {
    let diff = parse_unified_diff(DIFF).unwrap();
    for v in [
        json!({}),
        json!({ "diff": 3, "comments": "no", "reviews": [1], "tags": {} }),
        json!({ "diff": {}, "comments": [{ "id": 1, "line": "x", "side": 2, "tags": [3] }],
            "definitions": { "tags": [{ "id": "risk", "bands": [{ "min": "a" }] }] } }),
        json!({ "diff": {}, "comments": [
            { "id": "a", "reply_to": "b" }, { "id": "b", "reply_to": "a" },
            { "id": "c", "path": "f.kt", "side": "RIGHT", "line": 10,
              "tags": [{ "id": "risk", "value": 2.5 }] } ],
            "definitions": { "tags": [{ "id": "risk", "bands": [{ "min": 0.0, "max": 0.3, "meaning": "x" }] }] } }),
    ] {
        let _ = render_page(&v, Some(&diff), &[], "risk");
        let _ = render_page(&v, None, &[], "risk");
    }
}

#[test]
fn a_value_outside_every_band_gets_a_group_after_the_bands() {
    let mut v = view(json!([annotation(
        "c",
        json!({ "path": "f.kt", "side": "RIGHT", "line": 10,
        "tags": [{ "id": "risk", "by": "x", "value": 0.8 }] })
    )]));
    v["definitions"] = json!({ "tags": [{ "id": "risk", "description": "d",
        "bands": [{ "min": 0.0, "max": 0.3, "meaning": "low" }, { "min": 0.3, "max": 0.6, "meaning": "mid" }] }] });
    let html = page(&v);
    assert_eq!(
        groups(&html),
        [
            ("mid".to_string(), false),
            ("Not graded".to_string(), true),
            ("low".to_string(), false),
            ("risk outside the bands".to_string(), true)
        ]
    );
    assert_eq!(
        texts_of(&html, "group"),
        ["Not graded", "risk outside the bands"]
    );
    assert_eq!(ids_of(&html, "hunk"), ["h-0-1", "h-0-0"]);
}

// ---- every example, and the log without a diff

#[test]
fn every_example_renders_from_its_folded_log() {
    for name in ["minimal", "full", "rework", "graded"] {
        let (events, _) = parse_log(&read(&format!("{name}.review.jsonl")));
        let folded = fold(&events);
        let view = folded.view.unwrap();
        let diff = (name != "minimal").then(|| example_diff(name));
        let html = render_page(&view, diff.as_ref(), &folded.diagnostics, "risk");
        assert!(html.ends_with("</html>\n"), "{name}");
        for comment in view["comments"].as_array().unwrap() {
            if comment["reply_to"].is_null() {
                let id = comment["id"].as_str().unwrap();
                assert!(html.contains(&format!("id=\"t-{id}\"")), "{name}: {id}");
            }
        }
    }
}

#[test]
fn without_a_diff_line_threads_are_listed_with_where_they_point() {
    let html = render_page(&example_view("minimal"), None, &[], "risk");
    assert!(!html.contains("class=\"hunk\""));
    let tail = &html[position(&html, "class=\"lost\"")..];
    assert!(tail.contains("src/main/kotlin/PriceService.kt RIGHT 44"));
    assert!(tail.contains("Rename this to unitPrice."));
}

#[test]
fn the_incomplete_page_says_there_is_no_diff_event() {
    let html = render_incomplete(&[Diagnostic {
        rule: Rule::InvalidJson,
        at: "line 2".into(),
        message: "<bad>".into(),
    }]);
    assert!(html.contains("no `diff` event"));
    assert!(html.contains("error[invalid-json] line 2: &lt;bad&gt;"));
    assert!(!html.contains("<script"));
}

#[test]
fn a_grade_is_a_current_annotation_with_a_value_for_the_tag() {
    let view = example_view("graded");
    let head = view["diff"]["head"].as_str().unwrap();
    let grades = |tag: &str, head: &str| -> Vec<&str> {
        view["comments"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| is_grade(c, tag, head))
            .map(|c| c["id"].as_str().unwrap())
            .collect()
    };
    assert_eq!(grades("risk", head), ["g1", "g2", "g3", "g4"]);
    // `c1` has the tag without a value, and is a thread.
    assert!(grades("assumption", head).is_empty());
    // A stale grade is no grade.
    assert!(grades("risk", "other").is_empty());

    let grade = json!({ "id": "g", "body": "", "tags": [{ "id": "risk", "by": "risk", "value": 0.4, "head": "h" }] });
    assert!(is_grade(&grade, "risk", "h"));
    assert!(!is_grade(&grade, "risk", "h2"));
    for (key, value) in [("body", "Why?"), ("kind", "note"), ("reply_to", "c2")] {
        let mut other = grade.clone();
        other[key] = json!(value);
        assert!(!is_grade(&other, "risk", "h"), "{key}");
    }
}
