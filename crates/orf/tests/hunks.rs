//! The hunk model of a parsed diff: what the page shows, line by line.

use orf::diff::{Hunk, HunkLine, LineKind};
use orf::{UnifiedDiff, parse_unified_diff};

const EXAMPLES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/spec/open-review-format/examples"
);

fn parse(text: &str) -> UnifiedDiff {
    parse_unified_diff(text).unwrap_or_else(|e| panic!("parse failed: {e}"))
}

fn example(name: &str) -> UnifiedDiff {
    parse(&std::fs::read_to_string(format!("{EXAMPLES}/{name}")).expect("example readable"))
}

fn line(kind: LineKind, old: Option<u64>, new: Option<u64>, text: &str) -> HunkLine {
    HunkLine {
        kind,
        old,
        new,
        text: text.to_string(),
    }
}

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

@@ -30,2 +31,2 @@
 thirty
-thirty-one
\\ No newline at end of file
+thirty-one!
\\ No newline at end of file
";

#[test]
fn each_hunk_keeps_its_header_section_and_lines_with_numbers() {
    let diff = parse(TWO_HUNKS);
    let hunks = &diff.files[0].hunks;
    assert_eq!(hunks.len(), 2);
    assert_eq!(
        hunks[0],
        Hunk {
            header: "@@ -10,3 +10,4 @@ fun a()".into(),
            old_start: 10,
            old_count: 3,
            new_start: 10,
            new_count: 4,
            section: "fun a()".into(),
            lines: vec![
                line(LineKind::Context, Some(10), Some(10), "ten"),
                line(LineKind::Removed, Some(11), None, "eleven"),
                line(LineKind::Added, None, Some(11), "eleven!"),
                line(LineKind::Added, None, Some(12), "eleven-and-a-half"),
                // The stripped space of an empty context line is not put back: the text is "".
                line(LineKind::Context, Some(12), Some(13), ""),
            ],
        }
    );
    assert_eq!(hunks[1].section, "");
    assert_eq!(
        hunks[1].lines,
        vec![
            line(LineKind::Context, Some(30), Some(31), "thirty"),
            line(LineKind::Removed, Some(31), None, "thirty-one"),
            line(LineKind::NoNewline, None, None, "No newline at end of file"),
            line(LineKind::Added, None, Some(32), "thirty-one!"),
            line(LineKind::NoNewline, None, None, "No newline at end of file"),
        ]
    );
}

#[test]
fn hunk_lines_agree_with_the_line_sets() {
    for name in ["full.diff", "rework.diff", "graded.diff"] {
        for file in example(name).files {
            let left: Vec<u64> = file
                .hunks
                .iter()
                .flat_map(|h| &h.lines)
                .filter_map(|l| l.old)
                .collect();
            let right: Vec<u64> = file
                .hunks
                .iter()
                .flat_map(|h| &h.lines)
                .filter_map(|l| l.new)
                .collect();
            assert_eq!(
                left.iter()
                    .copied()
                    .collect::<std::collections::BTreeSet<_>>(),
                file.left,
                "{name}"
            );
            assert_eq!(
                right
                    .iter()
                    .copied()
                    .collect::<std::collections::BTreeSet<_>>(),
                file.right,
                "{name}"
            );
        }
    }
}

#[test]
fn hunk_contains_a_line_on_a_side() {
    let diff = example("graded.diff");
    let service = &diff.files[1];
    assert_eq!(
        service.anchor_path(),
        Some("src/main/kotlin/PriceService.kt")
    );
    assert_eq!(service.hunks.len(), 2);
    let second = &service.hunks[1];
    assert_eq!(second.header, "@@ -38,8 +39,13 @@ class PriceService(");
    assert!(second.contains("RIGHT", 48));
    assert!(second.contains("RIGHT", 39));
    assert!(!second.contains("RIGHT", 38));
    assert!(second.contains("LEFT", 38));
    assert!(!second.contains("LEFT", 46));
    assert!(!second.contains("BOTH", 40));
    assert_eq!(service.hunk_at("RIGHT", 14), Some(0));
    assert_eq!(service.hunk_at("RIGHT", 44), Some(1));
    assert_eq!(service.hunk_at("RIGHT", 30), None);
}

#[test]
fn added_and_deleted_files_have_their_hunks_and_binary_files_none() {
    let diff = example("graded.diff");
    let test = &diff.files[3];
    assert_eq!(test.old_path, None);
    assert_eq!(test.hunks.len(), 1);
    assert_eq!(test.hunks[0].lines.len(), 8);
    assert!(
        test.hunks[0]
            .lines
            .iter()
            .all(|l| l.kind == LineKind::Added)
    );

    let binary = parse(
        "diff --git a/i.png b/i.png\nindex 1..2 100644\nBinary files a/i.png and b/i.png differ\n",
    );
    assert!(binary.files[0].hunks.is_empty());
}

#[test]
fn the_hunks_of_a_diff_come_with_their_place_and_text() {
    let deleted = "\
diff --git a/old.kt b/old.kt
deleted file mode 100644
index 1111111..0000000
--- a/old.kt
+++ /dev/null
@@ -1,2 +0,0 @@
-one
-two
";
    let diff = parse(&format!("{TWO_HUNKS}{deleted}"));
    let at: Vec<(usize, usize, &str)> = diff.hunks().map(|h| (h.file, h.hunk, h.path)).collect();
    assert_eq!(at, [(0, 0, "f.kt"), (0, 1, "f.kt"), (1, 0, "old.kt")]);
    let text: Vec<String> = diff.hunks().map(|h| h.data.text()).collect();
    assert_eq!(text[0], " ten\n-eleven\n+eleven!\n+eleven-and-a-half\n ");
    assert_eq!(
        text[1],
        " thirty\n-thirty-one\n\\ No newline at end of file\n+thirty-one!\n\\ No newline at end of file"
    );
    assert_eq!(text[2], "-one\n-two");
}
