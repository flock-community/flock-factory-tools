//! Benchmark suites and tasks as data (profile §8 `accept`, §11), and the rules on them.

mod common;

use common::{clean, edit, example, fixture, single, write};
use profile::{Accept, AcceptRule, Check, HiddenTests, RepoRef, Rule, SuiteTarget};

const SHA1: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";
const SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn place(d: &profile::Diagnostic) -> (Rule, &str, Option<usize>, &str) {
    (d.rule, d.file.as_str(), d.line, d.path.as_str())
}

#[test]
fn suites_and_tasks_are_typed() {
    let factory = clean(&example());
    assert_eq!(factory.suites.len(), 1);
    let suite = &factory.suites[0];
    assert_eq!(suite.slug, "core");
    assert_eq!(suite.name, "core");
    assert_eq!(suite.target, SuiteTarget::Stage("prepare".into()));
    assert_eq!(suite.tasks.len(), 1);
    let task = &suite.tasks[0];
    assert_eq!(task.slug, "unknown-store");
    assert_eq!(task.title, "Reject prices for unknown stores");
    assert!(
        task.prompt.starts_with("PRICE-123. Goal:"),
        "{}",
        task.prompt
    );
    assert_eq!(
        task.starting_refs,
        [RepoRef {
            forge: "github".into(),
            owner: "flock".into(),
            repo: "price-service".into(),
            commit: SHA1.into(),
        }]
    );
    assert_eq!(
        task.hidden_tests,
        Some(HiddenTests {
            from: "benchmarks/core/hidden/unknown-store".into(),
            to: "src/acceptanceTest/kotlin/hidden".into(),
        })
    );
    assert_eq!(
        task.checks,
        Some(vec![
            Check::Run {
                command: "./gradlew check".into(),
                timeout: None,
            },
            Check::Run {
                command: "./gradlew acceptanceTest".into(),
                timeout: Some(900),
            },
        ])
    );
}

#[test]
fn accept_is_typed_and_runs_default_to_three() {
    let factory = clean(&example());
    assert_eq!(
        factory.accept,
        Some(Accept {
            suite: "core".into(),
            runs: 5,
            rule: AcceptRule::NoRegression,
        })
    );

    let dir = fixture("accept-default");
    edit(
        &dir,
        "factory.yaml",
        "{ suite: core, runs: 5, rule: no-regression }",
        "{ suite: core, rule: improves }",
    );
    let factory = clean(&dir);
    assert_eq!(
        factory.accept,
        Some(Accept {
            suite: "core".into(),
            runs: 3,
            rule: AcceptRule::Improves,
        })
    );
}

#[test]
fn a_suite_may_target_a_worker_or_the_whole_task() {
    let dir = fixture("suite-targets");
    edit(
        &dir,
        "benchmarks/core/suite.yaml",
        "stage: prepare",
        "worker: builder",
    );
    let factory = clean(&dir);
    assert_eq!(
        factory.suites[0].target,
        SuiteTarget::Worker("builder".into())
    );

    // The ticket stage is entered from start, so `prepare` stays reachable without the suite.
    edit(
        &dir,
        "benchmarks/core/suite.yaml",
        "worker: builder",
        "scopeMode: task",
    );
    let factory = clean(&dir);
    assert_eq!(
        factory.suites[0].target,
        SuiteTarget::ScopeMode("task".into())
    );
}

#[test]
fn the_object_form_and_the_sha256_list_are_starting_refs_too() {
    let dir = fixture("starting-refs");
    edit(
        &dir,
        "benchmarks/core/tasks/unknown-store.yaml",
        &format!("  - github:flock/price-service@{SHA1}\n"),
        &format!(
            "  - {{ codeForge: gitlab, owner: flock/pricing, repo: price-service, ref: {SHA1} }}\nx-starting-repo-refs:\n  - github:flock/stores@{SHA256}\n"
        ),
    );
    let factory = clean(&dir);
    assert_eq!(
        factory.suites[0].tasks[0].starting_refs,
        [
            RepoRef {
                forge: "gitlab".into(),
                owner: "flock/pricing".into(),
                repo: "price-service".into(),
                commit: SHA1.into(),
            },
            RepoRef {
                forge: "github".into(),
                owner: "flock".into(),
                repo: "stores".into(),
                commit: SHA256.into(),
            },
        ]
    );
}

#[test]
fn a_repository_in_both_starting_lists() {
    let dir = fixture("starting-twice");
    edit(
        &dir,
        "benchmarks/core/tasks/unknown-store.yaml",
        "x-hidden-tests:",
        &format!("x-starting-repo-refs:\n  - github:flock/price-service@{SHA256}\nx-hidden-tests:"),
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::StartingRepoInBothLists,
            "benchmarks/core/tasks/unknown-store.yaml",
            Some(11),
            "/x-starting-repo-refs/0"
        )
    );
    assert_eq!(
        d.message,
        "repository github:flock/price-service is also in startingRepoRefs; a task names it in one of the two lists"
    );
}

#[test]
fn hidden_tests_from_a_folder_that_is_not_there() {
    let dir = fixture("hidden-missing");
    edit(
        &dir,
        "benchmarks/core/tasks/unknown-store.yaml",
        "from: benchmarks/core/hidden/unknown-store",
        "from: benchmarks/core/secret",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::MissingHiddenTests,
            "benchmarks/core/tasks/unknown-store.yaml",
            Some(11),
            "/x-hidden-tests/from"
        )
    );
    assert_eq!(
        d.message,
        "x-hidden-tests.from `benchmarks/core/secret` is not a folder of the factory"
    );

    // A file is not a folder of tests.
    let dir = fixture("hidden-file");
    edit(
        &dir,
        "benchmarks/core/tasks/unknown-store.yaml",
        "from: benchmarks/core/hidden/unknown-store",
        "from: benchmarks/core/suite.yaml",
    );
    assert_eq!(single(&dir).rule, Rule::MissingHiddenTests);
}

#[test]
fn hidden_tests_from_outside_the_factory() {
    let dir = fixture("hidden-outside");
    edit(
        &dir,
        "benchmarks/core/tasks/unknown-store.yaml",
        "from: benchmarks/core/hidden/unknown-store",
        "from: ../hidden",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::PathOutsideFactory,
            "benchmarks/core/tasks/unknown-store.yaml",
            Some(11),
            "/x-hidden-tests/from"
        )
    );
}

#[test]
fn a_task_file_its_suite_does_not_list() {
    let dir = fixture("unlisted");
    write(
        &dir,
        "benchmarks/core/tasks/extra.yaml",
        "title: Extra\nprompt: Do it.\nsuccessCriteria: Done.\n",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::UnlistedBenchmarkTask,
            "benchmarks/core/tasks/extra.yaml",
            Some(1),
            ""
        )
    );
    assert_eq!(
        d.message,
        "task `extra` is not in the `tasks` list of benchmarks/core/suite.yaml"
    );
}

#[test]
fn a_suite_yaml_against_the_ofs_suite_schema() {
    let dir = fixture("suite-schema");
    edit(
        &dir,
        "benchmarks/core/suite.yaml",
        "stage: prepare\n",
        "stage: prepare\nworker: builder\n",
    );
    let d = single(&dir);
    assert_eq!(
        (d.rule, d.file.as_str(), d.path.as_str()),
        (Rule::BenchmarkSuiteSchema, "benchmarks/core/suite.yaml", "")
    );

    let dir = fixture("suite-key");
    edit(
        &dir,
        "benchmarks/core/suite.yaml",
        "stage: prepare\n",
        "stage: prepare\nrounds: 2\n",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::BenchmarkSuiteSchema,
            "benchmarks/core/suite.yaml",
            Some(4),
            "/rounds"
        )
    );
}
