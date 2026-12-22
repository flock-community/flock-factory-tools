//! `x-classify` and the reserved `catcher/*` tags (profile §14), as the loader reads and
//! refuses them.

mod common;

use common::{clean, edit, fixture, render, single};
use profile::{Catcher, Checker, Rule};

/// The example factory with `keys` on its risk stage.
fn with_stage(name: &str, keys: &str) -> std::path::PathBuf {
    let dir = fixture(name);
    let prompt = "      prompt: { file: stages/risk.md }\n";
    edit(&dir, "factory.yaml", prompt, &format!("{prompt}{keys}"));
    dir
}

/// The example factory with `declared` after `x-version`.
fn with_factory(name: &str, declared: &str) -> std::path::PathBuf {
    let dir = fixture(name);
    let version = "x-version: \"2.0.0\"\n";
    edit(
        &dir,
        "factory.yaml",
        version,
        &format!("{version}{declared}"),
    );
    dir
}

#[test]
fn a_stage_says_whether_it_classifies() {
    for (name, keys, expected) in [
        ("classify-none", "", false),
        ("classify-false", "      x-classify: false\n", false),
        ("classify-true", "      x-classify: true\n", true),
        // What isn't there can't clash with it.
        (
            "classify-false-review",
            "      x-classify: false\n      x-review: true\n",
            false,
        ),
    ] {
        let factory = clean(&with_stage(name, keys));
        assert_eq!(
            factory.blueprint.stage("risk").unwrap().classify,
            expected,
            "{name}"
        );
    }
}

#[test]
fn a_classifying_stage_has_no_review_and_no_gate() {
    let found = single(&with_stage(
        "classify-review",
        "      x-classify: true\n      x-review: true\n",
    ));
    assert_eq!(found.rule, Rule::ClassifyWithJudgement);
    assert!(
        found.to_string().contains(
            " /blueprint/stages/risk/x-classify: stage `risk` has x-classify and x-review: its \
             worker judges the findings and not the change"
        ),
        "{found}"
    );

    let dir = fixture("classify-gate");
    edit(
        &dir,
        "factory.yaml",
        "      gates:\n        merge:\n",
        "      x-classify: true\n      gates:\n        merge:\n",
    );
    let found = single(&dir);
    assert_eq!(found.rule, Rule::ClassifyWithJudgement);
    assert!(
        found.to_string().contains(
            " /blueprint/stages/merge/x-classify: stage `merge` has x-classify and a gate: "
        ),
        "{found}"
    );
}

#[test]
fn a_flag_that_is_no_boolean_fails_the_schema() {
    let loaded = profile::load(&with_stage("classify-text", "      x-classify: all\n"));
    let errors = render(&loaded.diagnostics);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].starts_with("error[factory-schema]")
            && errors[0].contains(" /blueprint/stages/risk/x-classify: "),
        "{errors:#?}"
    );
}

/// The whole namespace, not the six ids alone; an id that only looks like it is free.
#[test]
fn a_factory_neither_defines_nor_gives_away_a_catcher_tag() {
    for (name, declared, at) in [
        (
            "reserved-defined",
            "x-tags:\n  - { id: catcher/review, description: Ours. }\n",
            "/x-tags/0/id: `catcher/review` is reserved",
        ),
        (
            "reserved-other",
            "x-tags:\n  - { id: catcher/luck, description: Ours. }\n",
            "/x-tags/0/id: `catcher/luck` is reserved",
        ),
        (
            "reserved-analyser",
            "x-analysers:\n  - { id: a, run: a, tags: [untested, catcher/coverage] }\n",
            "/x-analysers/0/tags/1: `catcher/coverage` is reserved",
        ),
        (
            "reserved-namespace",
            "x-analysers:\n  - { id: a, run: a, tags: [catcher/*] }\n",
            "/x-analysers/0/tags/0: `catcher/*` is reserved",
        ),
    ] {
        let found = single(&with_factory(name, declared));
        assert_eq!(found.rule, Rule::ReservedTag, "{name}");
        assert!(found.to_string().contains(at), "{found}");
    }
    clean(&with_factory(
        "not-reserved",
        "x-tags:\n  - { id: catchers/lint, description: Ours. }\n  - { id: catcher, description: Ours. }\n",
    ));
}

#[test]
fn the_six_catchers_in_the_order_they_are_tried() {
    let tags: Vec<String> = Catcher::ALL.iter().map(|c| c.tag()).collect();
    assert_eq!(
        tags,
        [
            "catcher/lint",
            "catcher/static-analysis",
            "catcher/architecture-test",
            "catcher/coverage",
            "catcher/test",
            "catcher/review"
        ]
    );
    for catcher in Catcher::ALL {
        assert_eq!(Catcher::from_tag(&catcher.tag()), Some(catcher));
    }
    let checkers = Catcher::ALL.iter().filter_map(|c| match c {
        Catcher::Checker(kind) => Some(*kind),
        _ => None,
    });
    assert!(checkers.eq(Checker::ALL));
    for other in ["catcher/luck", "catcher/", "lint", "catcher/lint/x"] {
        assert_eq!(Catcher::from_tag(other), None, "{other}");
    }
}
