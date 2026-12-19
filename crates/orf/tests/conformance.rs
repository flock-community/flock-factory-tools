//! The spec's shared cases (`examples/invalid`, `examples/valid`), every one, against this crate.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use orf::{
    Diagnostic, FoldOptions, Rule, Severity, check_anchors, check_append, fold, parse_log,
    parse_unified_diff, to_pretty, validate_event_schema, validate_view, validate_view_schema,
};
use serde::Deserialize;
use serde_json::Value;

const FOLDERS: [&str; 2] = ["invalid", "valid"];

// The spec leaves closing a thread to the consumer (its OPEN-POINTS.md), so the shared set has
// no case for the one rule this crate adds; `tests/rules` and `tests/append.rs` cover it.
const NOT_IN_THE_SPEC: [Rule; 1] = [Rule::CloseNotAllowed];

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Fold,
    Append,
    View,
    Anchors,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    code: String,
    severity: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    case: Kind,
    about: String,
    expect: Vec<Expected>,
    refused: Option<bool>,
    view: Option<bool>,
}

struct Case {
    folder: &'static str,
    name: String,
    manifest: Manifest,
}

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("spec/open-review-format/examples")
}

fn rule(code: &str) -> Option<Rule> {
    Rule::ALL.iter().copied().find(|rule| rule.code() == code)
}

impl Case {
    fn label(&self) -> String {
        format!("{}/{}", self.folder, self.name)
    }

    fn file(&self, extension: &str) -> String {
        format!("{}.{extension}", self.name)
    }

    fn text(&self, extension: &str) -> String {
        let path = examples().join(self.folder).join(self.file(extension));
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    fn json(&self, extension: &str) -> Value {
        serde_json::from_str(&self.text(extension))
            .unwrap_or_else(|e| panic!("{} .{extension}: {e}", self.label()))
    }

    fn kind(&self) -> Kind {
        self.manifest.case
    }

    fn expected(&self) -> BTreeSet<&str> {
        self.manifest
            .expect
            .iter()
            .map(|e| e.code.as_str())
            .collect()
    }

    fn expects(&self, rule: Rule) -> bool {
        self.expected().contains(rule.code())
    }

    fn expects_an_error(&self) -> bool {
        self.manifest.expect.iter().any(|e| e.severity == "error")
    }

    fn files(&self) -> Vec<String> {
        let inputs: &[&str] = match self.kind() {
            Kind::Fold if self.manifest.view == Some(true) => &["review.jsonl", "review.json"],
            Kind::Fold => &["review.jsonl"],
            Kind::Append => &["review.jsonl", "event.json"],
            Kind::View => &["review.json"],
            Kind::Anchors => &["review.json", "diff"],
        };
        std::iter::once(&"case.json")
            .chain(inputs)
            .map(|extension| self.file(extension))
            .collect()
    }
}

fn file_names(folder: &str) -> Vec<String> {
    let dir = examples().join(folder);
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for folder in FOLDERS {
        for file in file_names(folder) {
            let Some(name) = file.strip_suffix(".case.json") else {
                continue;
            };
            let text = fs::read_to_string(examples().join(folder).join(&file)).unwrap();
            let manifest = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("{folder}/{file} is not a case: {e}"));
            cases.push(Case {
                folder,
                name: name.to_string(),
                manifest,
            });
        }
    }
    assert!(!cases.is_empty(), "no cases under {}", examples().display());
    cases
}

/// What this crate makes of a case's input.
struct Outcome {
    diagnostics: Vec<Diagnostic>,
    refused: Option<bool>,
    /// For a fold: the view as `orf view` would print it, or `None` without a `diff` event.
    view: Option<Option<String>>,
}

fn run(case: &Case) -> Outcome {
    match case.kind() {
        Kind::Fold => {
            let (events, mut diagnostics) = parse_log(&case.text("review.jsonl"));
            let folded = fold(&events, FoldOptions::default());
            diagnostics.extend(folded.diagnostics);
            Outcome {
                diagnostics,
                refused: None,
                view: Some(folded.view.as_ref().map(to_pretty)),
            }
        }
        Kind::Append => {
            let (existing, unreadable) = parse_log(&case.text("review.jsonl"));
            assert!(unreadable.is_empty(), "{}: {unreadable:?}", case.label());
            let (diagnostics, refused) = match check_append(&existing, &case.json("event.json")) {
                Ok(_) => (Vec::new(), false),
                Err(diagnostics) => (diagnostics, true),
            };
            Outcome {
                diagnostics,
                refused: Some(refused),
                view: None,
            }
        }
        Kind::View => Outcome {
            diagnostics: validate_view(&case.json("review.json")),
            refused: None,
            view: None,
        },
        Kind::Anchors => {
            let diff = parse_unified_diff(&case.text("diff"))
                .unwrap_or_else(|e| panic!("{}: {e}", case.label()));
            Outcome {
                diagnostics: check_anchors(&case.json("review.json"), &diff),
                refused: None,
                view: None,
            }
        }
    }
}

fn failures(case: &Case, outcome: &Outcome) -> Vec<String> {
    let mut failures = Vec::new();
    let reported: BTreeSet<&str> = outcome.diagnostics.iter().map(|d| d.rule.code()).collect();
    if reported != case.expected() {
        failures.push(format!(
            "expected the codes {:?}, got {:?}",
            case.expected(),
            outcome
                .diagnostics
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        ));
    }
    if outcome.refused != case.manifest.refused {
        failures.push(format!(
            "expected refused {:?}, got {:?}",
            case.manifest.refused, outcome.refused
        ));
    }
    match (case.manifest.view, &outcome.view) {
        (Some(true), Some(view)) => {
            let expected = case.text("review.json");
            if view.as_deref() != Some(expected.as_str()) {
                failures.push(format!(
                    "the folded view is not the file byte for byte, got:\n{}",
                    view.as_deref().unwrap_or("no view")
                ));
            }
        }
        (Some(false), Some(Some(view))) => {
            failures.push(format!("expected no view yet, got:\n{view}"));
        }
        _ => {}
    }
    failures
}

#[test]
fn every_case_gives_what_it_expects() {
    let mut failed = Vec::new();
    for case in cases() {
        for failure in failures(&case, &run(&case)) {
            failed.push(format!(
                "{} ({}): {failure}",
                case.label(),
                case.manifest.about
            ));
        }
    }
    assert!(failed.is_empty(), "\n{}", failed.join("\n\n"));
}

#[test]
fn every_file_in_the_set_belongs_to_a_case() {
    let cases = cases();
    for folder in FOLDERS {
        let expected: BTreeSet<String> = cases
            .iter()
            .filter(|case| case.folder == folder)
            .flat_map(Case::files)
            .collect();
        let found: BTreeSet<String> = file_names(folder).into_iter().collect();
        let missing: Vec<&String> = expected.difference(&found).collect();
        let stray: Vec<&String> = found.difference(&expected).collect();
        assert!(
            missing.is_empty() && stray.is_empty(),
            "{folder}: missing {missing:?}, of no case {stray:?}"
        );
    }
}

#[test]
fn manifests_say_what_their_folder_and_kind_ask_for() {
    for case in cases() {
        let label = case.label();
        let manifest = &case.manifest;
        assert!(!manifest.about.trim().is_empty(), "{label}: no `about`");
        for expected in &manifest.expect {
            let rule = rule(&expected.code)
                .unwrap_or_else(|| panic!("{label}: unknown code {}", expected.code));
            assert_eq!(
                expected.severity,
                rule.severity().label(),
                "{label}: {}",
                expected.code
            );
        }
        let invalid = case.folder == "invalid";
        assert_eq!(case.expects_an_error(), invalid, "{label}: errors expected");
        assert_eq!(
            manifest.refused,
            (case.kind() == Kind::Append).then_some(invalid),
            "{label}: `refused`"
        );
        assert_eq!(
            manifest.view.is_some(),
            case.kind() == Kind::Fold && !invalid,
            "{label}: `view`"
        );
    }
}

#[test]
fn every_rule_the_spec_states_has_a_case() {
    let cases = cases();
    for rule in Rule::ALL.iter().copied() {
        let folder = match rule.severity() {
            Severity::Error => "invalid",
            Severity::Warning => "valid",
        };
        let covered = cases
            .iter()
            .any(|case| case.folder == folder && case.expects(rule));
        assert_eq!(
            covered,
            !NOT_IN_THE_SPEC.contains(&rule),
            "{} in {folder}",
            rule.code()
        );
    }
}

// A case about a duplicate id must not fail on a typo first: only the cases that are about a
// schema may break one.
#[test]
fn inputs_match_the_schemas_unless_the_case_is_about_them() {
    let render = |diagnostics: Vec<Diagnostic>| -> Vec<String> {
        diagnostics.iter().map(ToString::to_string).collect()
    };
    for case in cases() {
        let label = case.label();
        let kind = case.kind();
        if matches!(kind, Kind::Fold | Kind::Append) {
            let about_the_log = kind == Kind::Fold
                && (case.expects(Rule::InvalidJson) || case.expects(Rule::EventSchema));
            let (events, diagnostics) = parse_log(&case.text("review.jsonl"));
            assert_eq!(diagnostics.is_empty(), !about_the_log, "{label}: the log");
            if kind == Kind::Append {
                let errors: Vec<Diagnostic> = fold(&events, FoldOptions::default())
                    .diagnostics
                    .into_iter()
                    .filter(|d| d.severity() == Severity::Error)
                    .collect();
                assert_eq!(render(errors), Vec::<String>::new(), "{label}: the log");
                let event = validate_event_schema(&case.json("event.json"));
                assert_eq!(
                    event.is_empty(),
                    !case.expects(Rule::EventSchema),
                    "{label}: the event"
                );
            }
        }
        if case.files().contains(&case.file("review.json")) {
            let view = case.json("review.json");
            let schema = validate_view_schema(&view);
            assert_eq!(
                schema.is_empty(),
                !case.expects(Rule::ViewSchema),
                "{label}: the view"
            );
            if kind == Kind::Anchors {
                assert_eq!(
                    render(validate_view(&view)),
                    Vec::<String>::new(),
                    "{label}: the view"
                );
            }
        }
    }
}
