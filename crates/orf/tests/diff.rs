//! Unified diff parsing and anchor checks.

use std::collections::BTreeSet;

use orf::diff::DiffFile;
use orf::{Diagnostic, Rule, UnifiedDiff, check_anchors, parse_unified_diff};
use serde_json::{Value, json};

const EXAMPLES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/spec/open-review-format/examples"
);

fn example(name: &str) -> String {
    std::fs::read_to_string(format!("{EXAMPLES}/{name}")).expect("example readable")
}

fn parse(text: &str) -> UnifiedDiff {
    parse_unified_diff(text).unwrap_or_else(|e| panic!("parse failed: {e}"))
}

fn only_file(diff: &UnifiedDiff) -> &DiffFile {
    assert_eq!(diff.files.len(), 1, "{diff:?}");
    &diff.files[0]
}

fn set(lines: impl IntoIterator<Item = u64>) -> BTreeSet<u64> {
    lines.into_iter().collect()
}

fn paths(file: &DiffFile) -> (Option<&str>, Option<&str>) {
    (file.old_path.as_deref(), file.new_path.as_deref())
}

fn view(comments: Value) -> Value {
    json!({
        "format": "open-review-format",
        "version": "0.1",
        "diff": { "base": "b", "head": "h" },
        "comments": comments,
    })
}

fn root(id: &str, extra: Value) -> Value {
    let mut c = json!({ "id": id, "author": { "type": "human", "name": "ann" }, "body": "x" });
    let obj = c.as_object_mut().expect("object");
    for (k, v) in extra.as_object().expect("object") {
        obj.insert(k.clone(), v.clone());
    }
    c
}

fn rules(diags: &[Diagnostic]) -> Vec<(Rule, String)> {
    diags.iter().map(|d| (d.rule, d.at.clone())).collect()
}

fn check(diff: &str, comments: Value) -> Vec<(Rule, String)> {
    rules(&check_anchors(&view(comments), &parse(diff)))
}

// Old 10..=14, new 10..=14: 10 context, 11 removed, 11 added, 12 context, then a second hunk.
const TWO_HUNKS: &str = "\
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

// ---- examples

#[test]
fn full_example_view_matches_its_diff() {
    let view: Value = serde_json::from_str(&example("full.review.json")).expect("json");
    let diff = parse(&example("full.diff"));
    assert_eq!(check_anchors(&view, &diff), vec![]);
}

#[test]
fn rework_example_view_matches_its_diff() {
    let view: Value = serde_json::from_str(&example("rework.review.json")).expect("json");
    let diff = parse(&example("rework.diff"));
    assert_eq!(check_anchors(&view, &diff), vec![]);
}

#[test]
fn graded_example_view_matches_its_diff() {
    let view: Value = serde_json::from_str(&example("graded.review.json")).expect("json");
    let diff = parse(&example("graded.diff"));
    assert_eq!(check_anchors(&view, &diff), vec![]);
}

#[test]
fn rework_empty_lines_are_context_on_both_sides() {
    let diff = parse(&example("rework.diff"));
    assert_eq!(diff.files.len(), 2);
    let service = &diff.files[0];
    assert_eq!(
        paths(service),
        (
            Some("src/main/kotlin/PriceService.kt"),
            Some("src/main/kotlin/PriceService.kt")
        )
    );
    // @@ -38,8 +38,13 @@: the two empty lines are old 40 / new 41 and old 43 / new 48.
    assert_eq!(service.left, set(38..=45));
    assert_eq!(service.right, set(38..=50));
    let c = root(
        "e",
        json!({ "path": "src/main/kotlin/PriceService.kt", "side": "LEFT", "line": 40 }),
    );
    let d = root(
        "f",
        json!({ "path": "src/main/kotlin/PriceService.kt", "side": "RIGHT", "line": 48 }),
    );
    assert_eq!(check(&example("rework.diff"), json!([c, d])), vec![]);

    let test = &diff.files[1];
    assert_eq!(
        paths(test),
        (None, Some("src/test/kotlin/PriceServiceTest.kt"))
    );
    assert!(test.left.is_empty());
    assert_eq!(test.right, set(1..=8));
}

#[test]
fn every_prefix_of_the_examples_parses_without_panic() {
    for name in ["full.diff", "rework.diff", "graded.diff"] {
        let text = example(name);
        for cut in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
            let _ = parse_unified_diff(&text[..cut]);
        }
    }
}

// ---- parser features

#[test]
fn empty_input_has_no_files() {
    assert!(parse("").files.is_empty());
}

#[test]
fn several_hunks_line_sets() {
    let diff = parse(TWO_HUNKS);
    let f = only_file(&diff);
    assert_eq!(paths(f), (Some("f.kt"), Some("f.kt")));
    assert_eq!(f.left, set([10, 11, 12, 30, 31]));
    assert_eq!(f.right, set([10, 11, 12, 13, 31, 32]));
}

#[test]
fn several_files() {
    let text = "\
diff --git a/one b/one
--- a/one
+++ b/one
@@ -1 +1 @@
-a
+b
diff --git a/two b/two
--- a/two
+++ b/two
@@ -5,2 +5,2 @@
 x
-y
+z
";
    let diff = parse(text);
    assert_eq!(diff.files.len(), 2);
    assert_eq!(paths(&diff.files[0]), (Some("one"), Some("one")));
    assert_eq!(diff.files[0].left, set([1]));
    assert_eq!(diff.files[0].right, set([1]));
    assert_eq!(paths(&diff.files[1]), (Some("two"), Some("two")));
    assert_eq!(diff.files[1].left, set([5, 6]));
    assert_eq!(diff.files[1].right, set([5, 6]));
}

#[test]
fn hunk_counts_default_to_one_and_may_be_zero() {
    let text = "\
--- a/f
+++ b/f
@@ -3 +3,0 @@
-gone
@@ -7,0 +7 @@
+new
";
    let diff = parse(text);
    let f = only_file(&diff);
    assert_eq!(f.left, set([3]));
    assert_eq!(f.right, set([7]));
}

#[test]
fn added_file_from_dev_null() {
    let text = "\
diff --git a/n.kt b/n.kt
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/n.kt
@@ -0,0 +1,2 @@
+a
+b
";
    let diff = parse(text);
    let f = only_file(&diff);
    assert_eq!(paths(f), (None, Some("n.kt")));
    assert_eq!(f.right, set([1, 2]));
    assert!(f.left.is_empty());
}

#[test]
fn deleted_file_to_dev_null() {
    let text = "\
diff --git a/d.kt b/d.kt
deleted file mode 100644
index 3333333..0000000
--- a/d.kt
+++ /dev/null
@@ -1,2 +0,0 @@
-a
-b
";
    let diff = parse(text);
    let f = only_file(&diff);
    assert_eq!(paths(f), (Some("d.kt"), None));
    assert_eq!(f.left, set([1, 2]));
}

#[test]
fn quoted_paths_with_escapes() {
    let text = "\
diff --git \"a/sp ace\\tx\\\"q\\\\\\303\\251.kt\" \"b/sp ace\\tx\\\"q\\\\\\303\\251.kt\"
--- \"a/sp ace\\tx\\\"q\\\\\\303\\251.kt\"
+++ \"b/sp ace\\tx\\\"q\\\\\\303\\251.kt\"
@@ -1 +1 @@
-a
+b
";
    let diff = parse(text);
    let f = only_file(&diff);
    let name = "sp ace\tx\"q\\\u{e9}.kt";
    assert_eq!(paths(f), (Some(name), Some(name)));
}

#[test]
fn trailing_tab_and_timestamp_of_plain_diff_u() {
    let text = "\
--- old/f.txt\t2026-01-01 10:00:00.000000000 +0100
+++ new/f.txt\t2026-01-02 10:00:00.000000000 +0100
@@ -1 +1 @@
-a
+b
";
    let diff = parse(text);
    let f = only_file(&diff);
    assert_eq!(paths(f), (Some("old/f.txt"), Some("new/f.txt")));
}

#[test]
fn git_trailing_tab_after_path_with_space() {
    let text = "\
diff --git a/with space b/with space
--- a/with space\t
+++ b/with space\t
@@ -1 +1 @@
-a
+b
";
    let diff = parse(text);
    assert_eq!(
        paths(only_file(&diff)),
        (Some("with space"), Some("with space"))
    );
}

#[test]
fn pure_rename_without_hunks() {
    let text = "\
diff --git a/old.kt b/new.kt
similarity index 100%
rename from old.kt
rename to new.kt
diff --git a/x b/x
--- a/x
+++ b/x
@@ -1 +1 @@
-a
+b
";
    let diff = parse(text);
    assert_eq!(diff.files.len(), 2);
    assert_eq!(paths(&diff.files[0]), (Some("old.kt"), Some("new.kt")));
    assert!(diff.files[0].left.is_empty() && diff.files[0].right.is_empty());
}

#[test]
fn rename_with_hunk() {
    let text = "\
diff --git a/old.kt b/new.kt
similarity index 90%
rename from old.kt
rename to new.kt
index 1111111..2222222 100644
--- a/old.kt
+++ b/new.kt
@@ -2,2 +2,2 @@
 keep
-a
+b
";
    let diff = parse(text);
    let f = only_file(&diff);
    assert_eq!(paths(f), (Some("old.kt"), Some("new.kt")));
    assert_eq!(f.left, set([2, 3]));
    assert_eq!(f.right, set([2, 3]));
}

#[test]
fn copy_without_hunks() {
    let text = "\
diff --git a/src.kt b/dst.kt
similarity index 100%
copy from src.kt
copy to dst.kt
";
    let diff = parse(text);
    assert_eq!(paths(only_file(&diff)), (Some("src.kt"), Some("dst.kt")));
}

#[test]
fn mode_change_only_uses_git_header_paths() {
    let text = "\
diff --git a/run.sh b/run.sh
old mode 100644
new mode 100755
";
    let diff = parse(text);
    assert_eq!(paths(only_file(&diff)), (Some("run.sh"), Some("run.sh")));
}

#[test]
fn no_newline_at_end_of_file_markers() {
    let text = "\
--- a/f
+++ b/f
@@ -1,2 +1,2 @@
 a
-b
\\ No newline at end of file
+c
\\ No newline at end of file
";
    let diff = parse(text);
    let f = only_file(&diff);
    assert_eq!(f.left, set([1, 2]));
    assert_eq!(f.right, set([1, 2]));
}

#[test]
fn binary_files_differ_has_file_but_no_lines() {
    let text = "\
diff --git a/img.png b/img.png
index 1111111..2222222 100644
Binary files a/img.png and b/img.png differ
";
    let diff = parse(text);
    let f = only_file(&diff);
    assert_eq!(paths(f), (Some("img.png"), Some("img.png")));
    assert!(f.left.is_empty() && f.right.is_empty());
}

#[test]
fn git_binary_patch_has_file_but_no_lines() {
    let text = "\
diff --git a/img.png b/img.png
new file mode 100644
index 0000000..2222222
GIT binary patch
literal 4
LcmZQzWMT#Y01f~L

literal 0
HcmV?d00001

diff --git a/t b/t
--- a/t
+++ b/t
@@ -1 +1 @@
-a
+b
";
    let diff = parse(text);
    assert_eq!(diff.files.len(), 2);
    assert_eq!(paths(&diff.files[0]), (None, Some("img.png")));
    assert!(diff.files[0].right.is_empty());
    assert_eq!(diff.files[1].right, set([1]));
}

#[test]
fn crlf_line_endings() {
    let text = TWO_HUNKS.replace('\n', "\r\n");
    let diff = parse(&text);
    let f = only_file(&diff);
    assert_eq!(paths(f), (Some("f.kt"), Some("f.kt")));
    assert_eq!(f.right, set([10, 11, 12, 13, 31, 32]));
}

#[test]
fn crlf_empty_context_line() {
    let text = "--- a/f\r\n+++ b/f\r\n@@ -1,3 +1,3 @@\r\n a\r\n\r\n-b\r\n+c\r\n";
    let f = parse(text);
    assert_eq!(only_file(&f).right, set([1, 2, 3]));
}

#[test]
fn plain_diff_without_git_header() {
    let text = "\
--- a/one
+++ b/one
@@ -1 +1 @@
-a
+b
--- a/two
+++ b/two
@@ -1 +1 @@
-a
+b
";
    let diff = parse(text);
    assert_eq!(diff.files.len(), 2);
    assert_eq!(paths(&diff.files[1]), (Some("two"), Some("two")));
}

#[test]
fn leading_format_patch_text_is_ignored() {
    let text = "\
From 1234567890abcdef Mon Sep 17 00:00:00 2001
From: Ann <ann@example.com>
Subject: [PATCH] Change things

--- this line in the message is not a header
@@ neither is this
---
 f.kt | 2 +-
 1 file changed, 1 insertion(+), 1 deletion(-)

diff --git a/f.kt b/f.kt
--- a/f.kt
+++ b/f.kt
@@ -1 +1 @@
-a
+b
--
2.47.0
";
    let diff = parse(text);
    let f = only_file(&diff);
    assert_eq!(paths(f), (Some("f.kt"), Some("f.kt")));
    assert_eq!(f.left, set([1]));
}

#[test]
fn removed_line_that_looks_like_a_header_stays_in_the_hunk() {
    let text = "\
--- a/f.sql
+++ b/f.sql
@@ -1,2 +1,1 @@
--- a comment
 keep
";
    let diff = parse(text);
    let f = only_file(&diff);
    assert_eq!(paths(f), (Some("f.sql"), Some("f.sql")));
    assert_eq!(f.left, set([1, 2]));
    assert_eq!(f.right, set([1]));
}

#[test]
fn removed_dash_line_before_added_plus_line() {
    // Old count 2, new count 2: "--- x" is a removal and "+++ y" an addition, not a new file.
    let text = "\
--- a/f
+++ b/f
@@ -1,2 +1,2 @@
--- x
+++ y
 keep
";
    let diff = parse(text);
    let f = only_file(&diff);
    assert_eq!(f.left, set([1, 2]));
    assert_eq!(f.right, set([1, 2]));
}

// ---- malformed input

fn error(text: &str) -> String {
    match parse_unified_diff(text) {
        Ok(d) => panic!("expected an error, got {d:?}"),
        Err(e) => e,
    }
}

#[test]
fn truncated_hunk_is_an_error_with_line_number() {
    let e = error("--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n-b\n");
    assert!(e.contains("line 3"), "{e}");
}

#[test]
fn hunk_interrupted_by_other_text_is_an_error() {
    let e = error("--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\nnonsense\n b\n");
    assert!(e.contains("line 5"), "{e}");
}

#[test]
fn garbage_hunk_header_is_an_error_with_line_number() {
    let e = error("--- a/f\n+++ b/f\n@@ -x,1 +1 @@\n a\n");
    assert!(e.contains("line 3"), "{e}");
    let e = error("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1\n a\n");
    assert!(e.contains("line 4"), "{e}");
}

#[test]
fn errors_are_one_sentence() {
    let e = error("--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n");
    assert!(e.ends_with('.') && e.matches(". ").count() == 0, "{e}");
}

// ---- anchors

const F: &str = "f.kt";

#[test]
fn context_line_valid_on_both_sides_with_their_own_numbers() {
    // In the second hunk "thirty" is old 30 and new 31.
    let ok = check(
        TWO_HUNKS,
        json!([
            root(
                "a",
                json!({ "path": F, "side": "LEFT", "line": 30, "selected_text": "thirty" })
            ),
            root(
                "b",
                json!({ "path": F, "side": "RIGHT", "line": 31, "selected_text": "thirty" })
            ),
        ]),
    );
    assert_eq!(ok, vec![]);
    // Old 31 is "thirty-one", new 32 is "thirty-one!".
    let bad = check(
        TWO_HUNKS,
        json!([root(
            "a",
            json!({ "path": F, "side": "LEFT", "line": 31, "selected_text": "one!" })
        )]),
    );
    assert_eq!(
        bad,
        vec![(
            Rule::SelectedTextMismatch,
            "/comments/0/selected_text".into()
        )]
    );
}

#[test]
fn added_line_has_its_text_only_on_the_right() {
    // New 12 is "eleven-and-a-half"; old 11 is "eleven".
    let r = check(
        TWO_HUNKS,
        json!([
            root(
                "a",
                json!({ "path": F, "side": "RIGHT", "line": 12, "selected_text": "and-a-half" })
            ),
            root(
                "b",
                json!({ "path": F, "side": "LEFT", "line": 11, "selected_text": "and-a-half" })
            ),
        ]),
    );
    assert_eq!(
        r,
        vec![(
            Rule::SelectedTextMismatch,
            "/comments/1/selected_text".into()
        )]
    );
}

#[test]
fn removed_line_has_its_text_on_the_left_and_a_line_the_diff_does_not_show_is_valid() {
    // A pure removal: old 5 exists; the diff shows nothing of the new side.
    let text = "--- a/f.kt\n+++ b/f.kt\n@@ -5,1 +4,0 @@\n-gone\n";
    let r = check(
        text,
        json!([
            root(
                "a",
                json!({ "path": F, "side": "LEFT", "line": 5, "selected_text": "gone" })
            ),
            root(
                "b",
                json!({ "path": F, "side": "RIGHT", "line": 5, "selected_text": "gone" })
            ),
        ]),
    );
    assert_eq!(r, vec![]);
}

#[test]
fn a_line_of_a_modified_file_is_valid_inside_or_outside_its_hunks() {
    // First hunk: old 10..=12, new 10..=13. Second: old 30..=31, new 31..=32.
    let lines = [
        ("LEFT", 10),
        ("LEFT", 12),
        ("RIGHT", 13),
        ("RIGHT", 32),
        ("LEFT", 9),
        ("LEFT", 13),
        ("RIGHT", 20),
        ("LEFT", 20),
        ("RIGHT", 33),
        ("RIGHT", 999),
    ];
    for (side, line) in lines {
        let r = check(
            TWO_HUNKS,
            json!([root("a", json!({ "path": F, "side": side, "line": line }))]),
        );
        assert_eq!(r, vec![], "{side} {line}");
    }
}

// An added file: the diff shows all of it, three lines on the new side.
const ADDED: &str = "\
diff --git a/n.kt b/n.kt
new file mode 100644
--- /dev/null
+++ b/n.kt
@@ -0,0 +1,3 @@
+one
+two
+three
";

#[test]
fn added_file_has_no_old_side_and_no_line_after_its_last() {
    let inside = [("RIGHT", 1), ("RIGHT", 3)];
    let outside = [("RIGHT", 4), ("LEFT", 1)];
    for (side, line) in inside {
        let r = check(
            ADDED,
            json!([root(
                "a",
                json!({ "path": "n.kt", "side": side, "line": line })
            )]),
        );
        assert_eq!(r, vec![], "{side} {line}");
    }
    for (side, line) in outside {
        let r = check(
            ADDED,
            json!([root(
                "a",
                json!({ "path": "n.kt", "side": side, "line": line })
            )]),
        );
        assert_eq!(
            r,
            vec![(Rule::LineNotInFile, "/comments/0/line".into())],
            "{side} {line}"
        );
    }
}

#[test]
fn orphaned_root_is_skipped() {
    let r = check(
        TWO_HUNKS,
        json!([root(
            "a",
            json!({ "path": "gone.kt", "side": "RIGHT", "line": 99, "status": "orphaned" })
        )]),
    );
    assert_eq!(r, vec![]);
}

#[test]
fn only_open_threads_are_checked() {
    let r = check(
        TWO_HUNKS,
        json!([root("a", json!({ "path": "gone.kt", "status": "open" }))]),
    );
    assert_eq!(r, vec![(Rule::PathNotInDiff, "/comments/0/path".into())]);
    // A closed thread keeps the place it had when it was closed.
    for status in ["resolved", "wontfix", "orphaned"] {
        let r = check(
            TWO_HUNKS,
            json!([root("a", json!({ "path": "gone.kt", "status": status }))]),
        );
        assert_eq!(r, vec![], "{status}");
    }
}

#[test]
fn pathless_root_is_skipped() {
    assert_eq!(check(TWO_HUNKS, json!([root("a", json!({}))])), vec![]);
}

#[test]
fn root_with_path_only_needs_the_path() {
    assert_eq!(
        check(TWO_HUNKS, json!([root("a", json!({ "path": F }))])),
        vec![]
    );
    assert_eq!(
        check(TWO_HUNKS, json!([root("a", json!({ "path": "other.kt" }))])),
        vec![(Rule::PathNotInDiff, "/comments/0/path".into())]
    );
}

#[test]
fn missing_path_reports_only_the_path() {
    let r = check(
        TWO_HUNKS,
        json!([root(
            "a",
            json!({ "path": "other.kt", "side": "RIGHT", "line": 999, "start_side": "RIGHT", "start_line": 998 })
        )]),
    );
    assert_eq!(r, vec![(Rule::PathNotInDiff, "/comments/0/path".into())]);
}

#[test]
fn reply_with_stale_location_is_ignored() {
    let r = check(
        TWO_HUNKS,
        json!([
            root("a", json!({ "path": F, "side": "RIGHT", "line": 10 })),
            root(
                "b",
                json!({ "reply_to": "a", "path": "gone.kt", "side": "RIGHT", "line": 999 })
            ),
        ]),
    );
    assert_eq!(r, vec![]);
}

#[test]
fn null_reply_to_is_a_root() {
    let r = check(
        TWO_HUNKS,
        json!([root("a", json!({ "reply_to": null, "path": "gone.kt" }))]),
    );
    assert_eq!(r, vec![(Rule::PathNotInDiff, "/comments/0/path".into())]);
}

const RENAME: &str = "\
diff --git a/old.kt b/new.kt
similarity index 90%
rename from old.kt
rename to new.kt
--- a/old.kt
+++ b/new.kt
@@ -2,2 +3,2 @@
 keep
-a
+b
";

#[test]
fn renamed_file_new_path_on_both_sides_old_path_rejected() {
    let r = check(
        RENAME,
        json!([
            root("a", json!({ "path": "new.kt", "side": "LEFT", "line": 3 })),
            root("b", json!({ "path": "new.kt", "side": "RIGHT", "line": 4 })),
            root("c", json!({ "path": "old.kt", "side": "LEFT", "line": 3 })),
        ]),
    );
    assert_eq!(r, vec![(Rule::PathNotInDiff, "/comments/2/path".into())]);
}

#[test]
fn deleted_file_old_path_on_left() {
    let text = "\
diff --git a/d.kt b/d.kt
deleted file mode 100644
--- a/d.kt
+++ /dev/null
@@ -1,2 +0,0 @@
-a
-b
";
    let r = check(
        text,
        json!([
            root("a", json!({ "path": "d.kt", "side": "LEFT", "line": 2 })),
            root("b", json!({ "path": "d.kt", "side": "RIGHT", "line": 1 })),
        ]),
    );
    assert_eq!(r, vec![(Rule::LineNotInFile, "/comments/1/line".into())]);
}

#[test]
fn range_start_fine_end_not() {
    let r = check(
        ADDED,
        json!([root(
            "a",
            json!({ "path": "n.kt", "side": "RIGHT", "line": 4, "start_side": "RIGHT", "start_line": 2 })
        )]),
    );
    assert_eq!(r, vec![(Rule::LineNotInFile, "/comments/0/line".into())]);
}

#[test]
fn range_end_fine_start_not() {
    let r = check(
        ADDED,
        json!([root(
            "a",
            json!({ "path": "n.kt", "side": "RIGHT", "line": 2, "start_side": "LEFT", "start_line": 1 })
        )]),
    );
    assert_eq!(
        r,
        vec![(Rule::LineNotInFile, "/comments/0/start_line".into())]
    );
}

#[test]
fn range_start_on_left_end_on_right() {
    // Old 11 is removed (LEFT only); new 12 is added (RIGHT only): the rows between them are
    // "eleven", "eleven!" and "eleven-and-a-half", as the hunk lists them.
    let range = |selected: &str| {
        json!([root(
            "a",
            json!({ "path": F, "side": "RIGHT", "line": 12, "start_side": "LEFT", "start_line": 11,
                    "selected_text": selected })
        )])
    };
    assert_eq!(check(TWO_HUNKS, range("eleven!\neleven-and")), vec![]);
    assert_eq!(
        check(TWO_HUNKS, range("twelve")),
        vec![(
            Rule::SelectedTextMismatch,
            "/comments/0/selected_text".into()
        )]
    );
}

#[test]
fn message_names_comment_path_side_and_line() {
    let diags = check_anchors(
        &view(json!([root(
            "c9",
            json!({ "path": "n.kt", "side": "LEFT", "line": 77 })
        )])),
        &parse(ADDED),
    );
    assert_eq!(diags.len(), 1);
    let m = &diags[0].message;
    for needle in ["c9", "n.kt", "LEFT", "77"] {
        assert!(m.contains(needle), "{m} lacks {needle}");
    }
}
