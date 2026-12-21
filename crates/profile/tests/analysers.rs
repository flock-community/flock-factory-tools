//! `x-analysers` and `x-analyse` (profile §13), as the loader reads and refuses them.

mod common;

use common::{clean, edit, fixture, render, single};
use profile::{Analyse, Analyser, Check, Rule};

/// The example factory with `declared` after `x-version`, and `analyse` as the risk stage's
/// `x-analyse`.
fn with(name: &str, declared: &str, analyse: &str) -> std::path::PathBuf {
    let dir = fixture(name);
    edit(
        &dir,
        "factory.yaml",
        "x-version: \"2.0.0\"\n",
        &format!("x-version: \"2.0.0\"\n{declared}"),
    );
    if !analyse.is_empty() {
        edit(
            &dir,
            "factory.yaml",
            "      prompt: { file: stages/risk.md }\n",
            &format!("      prompt: {{ file: stages/risk.md }}\n      x-analyse: {analyse}\n"),
        );
    }
    dir
}

const COVERAGE: &str =
    "x-analysers:\n  - { id: coverage, run: cover, tags: [untested], timeout: 1800 }\n";

fn analyse(factory: &profile::Factory) -> Analyse {
    let stages = &factory.blueprint.stages;
    let risk = stages.iter().find(|s| s.name == "risk").unwrap();
    risk.analyse.clone().unwrap()
}

#[test]
fn analysers_and_the_stage_that_runs_them_load_as_written() {
    let factory = clean(&with(
        "analysers",
        COVERAGE,
        "{ analysers: [coverage], require: { checks: [{ orf: { tagBelow: { id: untested, value: 0.5 } } }, { run: ./after }], onFail: build } }",
    ));
    let coverage = Analyser {
        id: "coverage".into(),
        run: "cover".into(),
        tags: vec!["untested".into()],
        timeout: Some(1800),
    };
    assert_eq!(factory.analyser("coverage"), Some(&coverage));
    assert_eq!(factory.analyser("area"), None);
    assert_eq!(factory.analysers, [coverage]);
    let analyse = analyse(&factory);
    assert_eq!(analyse.analysers, ["coverage"]);
    assert_eq!(analyse.on_fail, "build");
    assert!(matches!(analyse.require[0], Check::TagBelow { .. }));
    assert!(matches!(analyse.require[1], Check::Run { .. }));
}

#[test]
fn a_factory_without_analysers_has_none() {
    let factory = clean(&fixture("no-analysers"));
    assert_eq!(factory.analysers, []);
    let stages = &factory.blueprint.stages;
    assert!(stages.iter().all(|s| s.analyse.is_none()));
}

/// Without `onFail` the stage itself handles a failure, with or without a `require`; the
/// default is never judged as if someone wrote it.
#[test]
fn a_missing_on_fail_is_the_stage_itself() {
    for (name, written) in [
        ("on-fail-no-require", "{ analysers: [coverage] }"),
        (
            "on-fail-omitted",
            "{ analysers: [coverage], require: { checks: [{ run: ./after }] } }",
        ),
    ] {
        let factory = clean(&with(name, COVERAGE, written));
        assert_eq!(analyse(&factory).on_fail, "risk", "{written}");
    }
}

#[test]
fn on_fail_must_be_a_sibling() {
    let found = single(&with(
        "on-fail-unknown",
        COVERAGE,
        "{ analysers: [coverage], require: { checks: [{ run: ./after }], onFail: builder } }",
    ));
    assert_eq!(found.rule, Rule::UnknownOnFailStage);
    assert!(
        found.to_string().contains(
            " /blueprint/stages/risk/x-analyse/require/onFail: onFail `builder` is not a stage"
        ),
        "{found}"
    );
}

/// `ns/*` covers what `x-tags` defines under `ns/`; an exact id is that id alone.
#[test]
fn an_analyser_declares_its_ids_and_the_defined_ids_of_its_namespaces() {
    let factory = clean(&with(
        "declares",
        "x-tags:
  - { id: area/web, description: Web. }
  - { id: area/db/schema, description: Schema. }
  - { id: areas/x, description: Not an area. }
x-analysers:
  - { id: area, run: area, tags: [area/*] }
  - { id: coverage, run: cover, tags: [untested] }
",
        "",
    ));
    let by = |tag: &str| factory.declared_by(tag).map(|a| a.id.as_str());
    assert_eq!(by("area/web"), Some("area"));
    assert_eq!(by("area/db/schema"), Some("area"));
    assert_eq!(by("untested"), Some("coverage"));
    for free in ["area", "area/undefined", "areas/x", "attention"] {
        assert_eq!(by(free), None, "{free}");
    }
}

#[test]
fn a_namespace_that_covers_no_defined_tag_is_refused() {
    let found = single(&with(
        "empty-namespace",
        "x-tags:\n  - { id: areas/x, description: Not an area. }\nx-analysers:\n  - { id: area, run: area, tags: [area/*] }\n",
        "",
    ));
    assert_eq!(found.rule, Rule::AnalyserTagUndefined);
    assert!(
        found
            .to_string()
            .contains("/x-analysers/0/tags/0: `area/*` covers no tag that x-tags defines"),
        "{found}"
    );
}

/// What the schema says: each mutation is one `factory-schema` error at `pointer`.
#[test]
fn the_schema_refuses_an_analyser_or_a_require_it_cannot_run() {
    let one = |entry: &str| format!("x-analysers:\n  - {entry}\n");
    let stage = "/blueprint/stages/risk/x-analyse";
    for (what, declared, analyse, pointer) in [
        (
            "no analysers",
            "x-analysers: []\n".to_string(),
            "",
            "/x-analysers".to_string(),
        ),
        (
            "an id that is no slug",
            one("{ id: Coverage, run: cover, tags: [untested] }"),
            "",
            "/x-analysers/0/id".into(),
        ),
        (
            "no tags",
            one("{ id: coverage, run: cover, tags: [] }"),
            "",
            "/x-analysers/0/tags".into(),
        ),
        (
            "an empty run",
            one("{ id: coverage, run: \"\", tags: [untested] }"),
            "",
            "/x-analysers/0/run".into(),
        ),
        (
            "a timeout of 0",
            one("{ id: coverage, run: cover, tags: [untested], timeout: 0 }"),
            "",
            "/x-analysers/0/timeout".into(),
        ),
        (
            "a stage that names none",
            COVERAGE.into(),
            "{ analysers: [] }",
            format!("{stage}/analysers"),
        ),
        (
            "a require without checks",
            COVERAGE.into(),
            "{ analysers: [coverage], require: { checks: [] } }",
            format!("{stage}/require/checks"),
        ),
    ] {
        let loaded = profile::load(&with("analysers-schema", &declared, analyse));
        let errors = render(&loaded.diagnostics);
        assert_eq!(errors.len(), 1, "{what}: {errors:#?}");
        assert!(
            errors[0].starts_with("error[factory-schema] factory.yaml:")
                && errors[0].contains(&format!(" {pointer}: ")),
            "{what}: {errors:#?}"
        );
    }
}
