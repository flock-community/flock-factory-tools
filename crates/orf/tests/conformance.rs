//! The spec's shared cases (`examples/invalid`, `examples/valid`), every one, against this crate.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use orf::{
    Appended, Diagnostic, Rule, Severity, check_anchors, check_append, derive, fold_sources,
    parse_event, parse_log, parse_unified_diff, to_pretty, validate_event_schema, validate_view,
    validate_view_schema,
};
use serde::Deserialize;
use serde_json::Value;

const FOLDERS: [&str; 2] = ["invalid", "valid"];

/// The number of cases at the vendored commit, so a case that fails to load cannot go unnoticed.
const CASES: usize = 157;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Fold,
    Append,
    View,
    Anchors,
    Read,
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
    written: Option<bool>,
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

/// Codes as a multiset: a code listed twice must be reported twice.
fn count<'a>(codes: impl IntoIterator<Item = &'a str>) -> BTreeMap<&'a str, usize> {
    let mut counted = BTreeMap::new();
    for code in codes {
        *counted.entry(code).or_insert(0) += 1;
    }
    counted
}

impl Case {
    fn label(&self) -> String {
        format!("{}/{}", self.folder, self.name)
    }

    fn file(&self, extension: &str) -> String {
        format!("{}.{extension}", self.name)
    }

    fn path(&self, extension: &str) -> PathBuf {
        examples().join(self.folder).join(self.file(extension))
    }

    fn text(&self, extension: &str) -> String {
        let path = self.path(extension);
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// A log's bytes: one of its lines may be no text.
    fn log(&self, extension: &str) -> Vec<u8> {
        let path = self.path(extension);
        fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    fn json(&self, extension: &str) -> Value {
        serde_json::from_str(&self.text(extension))
            .unwrap_or_else(|e| panic!("{} .{extension}: {e}", self.label()))
    }

    fn kind(&self) -> Kind {
        self.manifest.case
    }

    fn is(&self, names: &[&str]) -> bool {
        names.iter().any(|name| match name.strip_suffix('*') {
            Some(prefix) => self.name.starts_with(prefix),
            None => self.name == *name,
        })
    }

    /// `review.jsonl`, then `2.review.jsonl`, `3.review.jsonl`, … as long as they exist.
    fn sources(&self) -> Vec<String> {
        let mut sources = vec!["review.jsonl".to_string()];
        if self.kind() == Kind::Fold {
            for n in 2.. {
                let extension = format!("{n}.review.jsonl");
                if !self.path(&extension).exists() {
                    break;
                }
                sources.push(extension);
            }
        }
        sources
    }

    fn expected(&self) -> BTreeMap<&str, usize> {
        count(self.manifest.expect.iter().map(|e| e.code.as_str()))
    }

    fn expects(&self, rule: Rule) -> bool {
        self.expected().contains_key(rule.code())
    }

    fn expects_an_error(&self) -> bool {
        self.manifest.expect.iter().any(|e| e.severity == "error")
    }

    fn files(&self) -> Vec<String> {
        let inputs: Vec<String> = match self.kind() {
            Kind::Fold if self.manifest.view == Some(true) => {
                let mut inputs = self.sources();
                inputs.push("review.json".into());
                inputs
            }
            Kind::Fold => self.sources(),
            Kind::Append => vec!["review.jsonl".into(), "event.json".into()],
            Kind::View => vec!["review.json".into()],
            Kind::Anchors => vec!["review.json".into(), "diff".into()],
            Kind::Read => vec!["review.json".into(), "read.json".into()],
        };
        std::iter::once("case.json".to_string())
            .chain(inputs)
            .map(|extension| self.file(&extension))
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
    assert_eq!(cases.len(), CASES, "cases under {}", examples().display());
    cases
}

/// What this crate makes of a case's input.
struct Outcome {
    diagnostics: Vec<Diagnostic>,
    refused: Option<bool>,
    written: Option<bool>,
    /// For a fold: the view as `orf view` would print it, or `None` without a `diff` event.
    view: Option<Option<String>>,
    /// For a read: what the reader derives.
    read: Option<Value>,
}

impl Outcome {
    fn of(diagnostics: Vec<Diagnostic>) -> Self {
        Outcome {
            diagnostics,
            refused: None,
            written: None,
            view: None,
            read: None,
        }
    }
}

/// Read every source, then fold them in the order given.
fn fold_logs(logs: &[Vec<u8>]) -> (Vec<Diagnostic>, Option<String>) {
    let mut diagnostics = Vec::new();
    let mut sources = Vec::new();
    for log in logs {
        let (events, found) = parse_log(log);
        diagnostics.extend(found);
        sources.push(events);
    }
    let folded = fold_sources(&sources);
    diagnostics.extend(folded.diagnostics);
    (diagnostics, folded.view.as_ref().map(to_pretty))
}

/// The fold of the sources in the given order and in reverse; the spec makes both the same.
fn run_fold(case: &Case) -> (Outcome, Outcome) {
    let mut logs: Vec<Vec<u8>> = case.sources().iter().map(|s| case.log(s)).collect();
    let (diagnostics, view) = fold_logs(&logs);
    let forward = Outcome {
        view: Some(view),
        ..Outcome::of(diagnostics)
    };
    logs.reverse();
    let (diagnostics, view) = fold_logs(&logs);
    let reversed = Outcome {
        view: Some(view),
        ..Outcome::of(diagnostics)
    };
    (forward, reversed)
}

fn run(case: &Case) -> Vec<Outcome> {
    match case.kind() {
        Kind::Fold => {
            let (forward, reversed) = run_fold(case);
            vec![forward, reversed]
        }
        Kind::Append => {
            // A log may hold events no fold applies; the writer works on those it can read.
            let (existing, _) = parse_log(&case.log("review.jsonl"));
            let (diagnostics, refused, written) =
                match check_append(&existing, &case.json("event.json")) {
                    Ok(Appended::Written) => (Vec::new(), false, None),
                    Ok(Appended::AlreadyPresent) => (Vec::new(), false, Some(false)),
                    Err(diagnostics) => (diagnostics, true, None),
                };
            vec![Outcome {
                refused: Some(refused),
                written,
                ..Outcome::of(diagnostics)
            }]
        }
        Kind::View => vec![Outcome::of(validate_view(&case.json("review.json")))],
        Kind::Anchors => {
            let diff = parse_unified_diff(&case.text("diff"))
                .unwrap_or_else(|e| panic!("{}: {e}", case.label()));
            vec![Outcome::of(check_anchors(&case.json("review.json"), &diff))]
        }
        Kind::Read => {
            let read = serde_json::to_value(derive(&case.json("review.json"))).unwrap();
            vec![Outcome {
                read: Some(read),
                ..Outcome::of(Vec::new())
            }]
        }
    }
}

fn failures(case: &Case, outcome: &Outcome) -> Vec<String> {
    let mut failures = Vec::new();
    let reported = count(outcome.diagnostics.iter().map(|d| d.rule.code()));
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
    if outcome.written != case.manifest.written {
        failures.push(format!(
            "expected written {:?}, got {:?}",
            case.manifest.written, outcome.written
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
    if let Some(read) = &outcome.read {
        let expected = case.json("read.json");
        if *read != expected {
            failures.push(format!(
                "the reader derives\n{}\nnot\n{}",
                to_pretty(read),
                to_pretty(&expected)
            ));
        }
    }
    failures
}

#[test]
fn every_case_gives_what_it_expects() {
    let mut failed = Vec::new();
    let mut ran = BTreeMap::new();
    for case in cases() {
        *ran.entry(format!("{:?}", case.kind())).or_insert(0) += 1;
        for (pass, outcome) in run(&case).iter().enumerate() {
            for failure in failures(&case, outcome) {
                let order = if pass == 0 { "" } else { ", sources reversed" };
                failed.push(format!(
                    "{}{order} ({}): {failure}",
                    case.label(),
                    case.manifest.about
                ));
            }
        }
    }
    println!(
        "ran {} cases: {ran:?}",
        ran.values().copied().sum::<usize>()
    );
    assert_eq!(ran.len(), 5, "every kind of case ran: {ran:?}");
    assert!(failed.is_empty(), "\n{}", failed.join("\n\n"));
}

#[test]
fn every_file_in_the_set_belongs_to_a_case() {
    let cases = cases();
    for folder in FOLDERS {
        let expected: std::collections::BTreeSet<String> = cases
            .iter()
            .filter(|case| case.folder == folder)
            .flat_map(Case::files)
            .collect();
        let found: std::collections::BTreeSet<String> = file_names(folder).into_iter().collect();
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
        let append = case.kind() == Kind::Append;
        assert_eq!(case.expects_an_error(), invalid, "{label}: errors expected");
        assert_eq!(
            manifest.refused,
            append.then_some(invalid),
            "{label}: `refused`"
        );
        assert!(
            manifest.written.is_none() || (append && !invalid && manifest.written == Some(false)),
            "{label}: `written`"
        );
        assert_eq!(
            manifest.view.is_some(),
            case.kind() == Kind::Fold,
            "{label}: `view`"
        );
        if invalid && case.kind() == Kind::Fold {
            assert_eq!(
                manifest.view,
                Some(true),
                "{label}: an invalid log has a view"
            );
        }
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
        assert!(covered, "{} has no case in {folder}", rule.code());
    }
}

/// Whether every non-blank line of a log is a JSON object that matches the event schema.
fn lines_match_the_event_schema(text: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(text) else {
        return false;
    };
    text.lines()
        .filter(|line| !line.trim_matches([' ', '\t', '\r']).is_empty())
        .all(|line| match parse_event(line) {
            Ok(event @ Value::Object(_)) => validate_event_schema(&event).is_empty(),
            _ => false,
        })
}

// A case about a duplicate id must not fail on a typo first: only the cases that are about a
// schema may break one.
#[test]
fn inputs_match_the_schemas_unless_the_case_is_about_them() {
    let render = |diagnostics: Vec<Diagnostic>| -> Vec<String> {
        diagnostics.iter().map(ToString::to_string).collect()
    };
    let bad_logs = [
        "event-schema*",
        "invalid-json*",
        "errors-do-not-stop-the-fold",
    ];
    for case in cases() {
        let label = case.label();
        let kind = case.kind();
        if matches!(kind, Kind::Fold | Kind::Append) {
            let all_match = case
                .sources()
                .iter()
                .all(|source| lines_match_the_event_schema(&case.log(source)));
            let about_the_log = match kind {
                Kind::Fold => case.is(&bad_logs),
                _ => case.is(&["append-to-log-with-errors"]),
            };
            assert_eq!(all_match, !about_the_log, "{label}: the log");
        }
        if kind == Kind::Append {
            if !case.is(&["append-to-log-with-errors"]) {
                let (events, _) = parse_log(&case.log("review.jsonl"));
                let errors: Vec<Diagnostic> = orf::fold(&events)
                    .diagnostics
                    .into_iter()
                    .filter(|d| d.severity() == Severity::Error)
                    .collect();
                assert_eq!(render(errors), Vec::<String>::new(), "{label}: the log");
            }
            let event = validate_event_schema(&case.json("event.json"));
            assert_eq!(
                event.is_empty(),
                !case.is(&["event-schema-on-append"]),
                "{label}: the event"
            );
        }
        if case.files().contains(&case.file("review.json")) {
            let view = case.json("review.json");
            let schema = validate_view_schema(&view);
            assert_eq!(
                schema.is_empty(),
                !case.is(&["view-schema*"]),
                "{label}: the view"
            );
            if matches!(kind, Kind::Anchors | Kind::Read) {
                let errors: Vec<Diagnostic> = validate_view(&view)
                    .into_iter()
                    .filter(|d| d.severity() == Severity::Error)
                    .collect();
                assert_eq!(render(errors), Vec::<String>::new(), "{label}: the view");
            }
        }
    }
}
