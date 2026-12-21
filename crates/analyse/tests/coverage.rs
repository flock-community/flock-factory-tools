//! `factory analyse coverage` on the reports in `fixtures/`: what it says per hunk and on the
//! whole diff.

use std::path::{Path, PathBuf};

use analyse::{Format, coverage};
use serde_json::{Value, json};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// A hunk whose new side starts at `start`; `text` is its lines.
fn hunk(id: &str, path: &str, start: u64, text: &str) -> Value {
    let count = |marks: [char; 2]| text.lines().filter(|l| l.starts_with(marks)).count();
    json!({ "id": id, "path": path, "old": { "start": start, "lines": count([' ', '-']) },
            "new": { "start": start, "lines": count([' ', '+']) }, "text": text })
}

fn run(format: Format, globs: &[&str], hunks: &[Value]) -> Result<Value, String> {
    let input = json!({ "base": "b", "head": "h", "hunks": hunks }).to_string();
    let globs: Vec<String> = globs.iter().map(ToString::to_string).collect();
    coverage(&input, &fixtures(), format, &globs)
}

fn jacoco(globs: &[&str], hunks: &[Value]) -> Value {
    run(Format::Jacoco, globs, hunks).unwrap()
}

const PRICE: &str = "src/main/kotlin/shop/price/Price.kt";
/// New lines 11 to 20, of which the report counts 11 to 14, 16 and 20.
const TEN: &str = " a\n+1\n+2\n+3\n+4\n+5\n+6\n+7\n+8\n+9\n+10\n z";

#[test]
fn a_hunks_value_is_the_share_of_its_counted_added_lines_no_test_ran() {
    let out = jacoco(
        &["unit.xml"],
        &[
            hunk("h1", PRICE, 10, TEN),
            // Line 31 ran; the added line 30 is not counted.
            hunk("h2", PRICE, 30, "+a\n+b"),
            // The report counts line 3, but it was not added.
            hunk("h3", PRICE, 3, " a\n-b\n+c"),
        ],
    );
    assert_eq!(
        out,
        json!({
            "hunks": [
                { "id": "h1", "tags": [{ "id": "untested", "value": 4.0 / 6.0,
                    "reason": "no test ran lines 12-14, 20", "x_lines": 6, "x_uncovered": 4 }] },
                { "id": "h2", "tags": [{ "id": "untested", "value": 0.0,
                    "reason": "tests ran every added line the report counts",
                    "x_lines": 1, "x_uncovered": 0 }] },
            ],
            "diff": [{ "id": "untested", "value": 4.0 / 7.0,
                "reason": "no test ran 4 of the 7 added lines the report counts",
                "x_lines": 7, "x_uncovered": 4, "x_uncounted": 0 }],
        })
    );
}

#[test]
fn a_line_any_report_ran_is_covered() {
    let h1 = [hunk("h1", PRICE, 10, TEN)];
    let expected = "no test ran lines 12-13, 20";
    for globs in [
        &["*.xml"][..],
        &["unit.xml", "end-to-end.xml"],
        &["./unit.xml", "**/end-*.xml", "unit.xml"],
    ] {
        let out = jacoco(globs, &h1);
        assert_eq!(out["hunks"][0]["tags"][0]["reason"], expected, "{globs:?}");
        assert_eq!(out["hunks"][0]["tags"][0]["value"], json!(0.5), "{globs:?}");
    }
}

#[test]
fn nothing_is_claimed_about_files_the_report_does_not_list() {
    let out = jacoco(
        &["unit.xml"],
        &[
            hunk("h1", "README.md", 1, "+Hello."),
            hunk("h2", "README.md", 9, "+Bye."),
            // Only removes lines, and a deleted file: neither has a line a test could run.
            hunk("h3", "src/Other.kt", 4, "-x"),
            json!({ "id": "h4", "path": "src/main/kotlin/old/shop/price/Price.kt",
                    "old": { "start": 1, "lines": 1 }, "new": { "start": 0, "lines": 0 },
                    "text": "-gone" }),
        ],
    );
    assert_eq!(
        out,
        json!({ "hunks": [], "diff": [{ "id": "untested", "value": 0.0,
            "reason": "the report counts none of the added lines; 1 changed file with added lines is not in it, or can't be told from another",
            "x_lines": 0, "x_uncovered": 0, "x_uncounted": 1 }] })
    );
}

/// A deleted file no longer competes for an entry; one that is there does.
#[test]
fn an_entry_two_changed_files_fit_claims_nothing() {
    let twin = "app/shop/price/Price.kt";
    let deleted = json!({ "id": "h2", "path": twin, "old": { "start": 1, "lines": 1 },
                          "new": { "start": 0, "lines": 0 }, "text": "-gone" });
    let out = jacoco(&["unit.xml"], &[hunk("h1", PRICE, 10, TEN), deleted]);
    assert_eq!(out["hunks"].as_array().unwrap().len(), 1);

    let out = jacoco(
        &["unit.xml"],
        &[hunk("h1", PRICE, 10, TEN), hunk("h2", twin, 10, "+a\n+b")],
    );
    assert_eq!(out["hunks"], json!([]));
    assert_eq!(out["diff"][0]["x_uncounted"], 2);
    assert_eq!(
        out["diff"][0]["reason"],
        "the report counts none of the added lines; 2 changed files with added lines are not in it, or can't be told from another"
    );
}

#[test]
fn lcov_is_read_the_same_way() {
    let hunks = [
        hunk("h1", "web/src/cart.ts", 1, "+a\n+b\n+c\n+d\n+e"),
        hunk("h2", "web/src/new.ts", 1, "+a"),
    ];
    let out = run(Format::Lcov, &["*.lcov"], &hunks).unwrap();
    assert_eq!(
        out,
        json!({
            "hunks": [{ "id": "h1", "tags": [{ "id": "untested", "value": 0.5,
                "reason": "no test ran lines 2-3", "x_lines": 4, "x_uncovered": 2 }] }],
            "diff": [{ "id": "untested", "value": 0.5,
                "reason": "no test ran 2 of the 4 added lines the report counts; 1 changed file with added lines is not in it, or can't be told from another",
                "x_lines": 4, "x_uncovered": 2, "x_uncounted": 1 }],
        })
    );
}

#[test]
fn an_empty_diff_has_only_the_diffs_tag() {
    let out = jacoco(&["unit.xml"], &[]);
    assert_eq!(out["hunks"], json!([]));
    assert_eq!(out["diff"][0]["value"], json!(0.0));
    assert_eq!(out["diff"][0]["x_uncounted"], 0);
}

#[test]
fn without_a_report_it_fails_and_names_the_globs() {
    let why = run(Format::Jacoco, &["build/**/*.xml", "none.xml"], &[]).unwrap_err();
    assert!(why.starts_with("no coverage report: no file in "), "{why}");
    assert!(why.ends_with(" matches build/**/*.xml, none.xml"), "{why}");
}

#[test]
fn a_report_of_the_other_format_or_a_broken_input_is_an_error() {
    let why = run(Format::Jacoco, &["web.lcov"], &[]).unwrap_err();
    assert!(why.starts_with("web.lcov: not a JaCoCo report"), "{why}");
    let why = run(Format::Lcov, &["unit.xml"], &[]).unwrap_err();
    assert!(why.starts_with("unit.xml: not an LCOV report"), "{why}");
    let why = coverage("{}", &fixtures(), Format::Jacoco, &["unit.xml".to_string()]).unwrap_err();
    assert!(why.contains("stdin is not an analyser's input"), "{why}");
}
