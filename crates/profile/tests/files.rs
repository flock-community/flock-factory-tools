//! The M5 rules on the files around the blueprint (runners, benchmarks, skills, automations),
//! beyond their one fixture each.

mod common;

use common::{clean, edit, fixture, remove, single, write};
use profile::Rule;

fn place(d: &profile::Diagnostic) -> (Rule, &str, Option<usize>, &str) {
    (d.rule, d.file.as_str(), d.line, d.path.as_str())
}

#[test]
fn an_automation_naming_a_missing_worker() {
    let dir = fixture("automation-worker");
    edit(
        &dir,
        "automations/ops-watch/automation.md",
        "worker: ops",
        "worker: opps",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::MissingWorker,
            "automations/ops-watch/automation.md",
            Some(3),
            "/worker"
        )
    );
}

#[test]
fn an_automation_naming_a_missing_runner() {
    let dir = fixture("automation-runner");
    edit(
        &dir,
        "automations/ops-watch/automation.md",
        "worker: ops\n",
        "worker: ops\nrunner: mac-mini\n",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::MissingRunner,
            "automations/ops-watch/automation.md",
            Some(4),
            "/runner"
        )
    );
}

#[test]
fn an_automation_without_frontmatter() {
    let dir = fixture("automation-frontmatter");
    write(&dir, "automations/ops-watch/automation.md", "worker: ops\n");
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::InvalidFrontmatter,
            "automations/ops-watch/automation.md",
            Some(1),
            ""
        )
    );
}

#[test]
fn a_worker_naming_a_missing_runner() {
    let dir = fixture("worker-runner");
    edit(
        &dir,
        "workers/ops/worker.md",
        "workerRole: triage\n",
        "workerRole: triage\nrunner: mac-mini\n",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::MissingRunner,
            "workers/ops/worker.md",
            Some(4),
            "/runner"
        )
    );
}

#[test]
fn the_learning_proposer_must_be_a_worker() {
    let dir = fixture("proposer");
    edit(
        &dir,
        "factory.yaml",
        "proposer: retro",
        "proposer: retrospective",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::MissingWorker,
            "factory.yaml",
            Some(57),
            "/x-learning/proposer"
        )
    );
}

#[test]
fn a_suite_targeting_a_missing_stage_or_worker() {
    let dir = fixture("suite-stage");
    edit(
        &dir,
        "benchmarks/core/suite.yaml",
        "stage: prepare",
        "stage: prep",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::UnknownStage,
            "benchmarks/core/suite.yaml",
            Some(3),
            "/stage"
        )
    );

    let dir = fixture("suite-worker");
    edit(
        &dir,
        "benchmarks/core/suite.yaml",
        "stage: prepare",
        "worker: tester",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::MissingWorker,
            "benchmarks/core/suite.yaml",
            Some(3),
            "/worker"
        )
    );
}

#[test]
fn accept_names_a_suite_by_its_folder_not_its_name() {
    // The profile schema: `accept.suite` is a slug. OFS §2: the slug is the stable path, the
    // name only a display identity.
    let dir = fixture("suite-slug");
    std::fs::rename(dir.join("benchmarks/core"), dir.join("benchmarks/replay")).unwrap();
    edit(
        &dir,
        "benchmarks/replay/tasks/unknown-store.yaml",
        "from: benchmarks/core/hidden",
        "from: benchmarks/replay/hidden",
    );
    let d = single(&dir);
    assert_eq!(
        (d.rule, d.file.as_str(), d.line),
        (Rule::MissingBenchmarkSuite, "factory.yaml", Some(68)),
        "{d}"
    );
    edit(&dir, "factory.yaml", "suite: core", "suite: replay");
    let factory = clean(&dir);
    assert_eq!(factory.accept.as_ref().unwrap().suite, "replay");
    let suite = factory.suite("replay").expect("found by its folder");
    assert_eq!(
        (suite.slug.as_str(), suite.name.as_str()),
        ("replay", "core")
    );
    assert!(factory.suite("core").is_none(), "not by its name");
}

#[test]
fn a_suite_yaml_that_is_not_yaml() {
    let dir = fixture("suite-yaml");
    edit(
        &dir,
        "benchmarks/core/suite.yaml",
        "tasks: [unknown-store]",
        "tasks: [unknown-store",
    );
    let d = single(&dir);
    assert_eq!(d.rule, Rule::InvalidYaml, "{d}");
    assert_eq!(d.file, "benchmarks/core/suite.yaml");
}

#[test]
fn every_task_file_is_checked_even_one_no_suite_lists() {
    let dir = fixture("unlisted-task");
    write(
        &dir,
        "benchmarks/core/tasks/extra.yaml",
        "title: Extra\nprompt: Do it.\n",
    );
    let loaded = profile::load(&dir);
    let found: Vec<_> = loaded.diagnostics.iter().map(place).collect();
    assert_eq!(
        found,
        [
            (
                Rule::BenchmarkTaskSchema,
                "benchmarks/core/tasks/extra.yaml",
                Some(1),
                ""
            ),
            (
                Rule::UnlistedBenchmarkTask,
                "benchmarks/core/tasks/extra.yaml",
                Some(1),
                ""
            ),
        ]
    );
}

#[test]
fn a_worker_skill_is_checked_like_a_shared_one() {
    let dir = fixture("worker-skill");
    write(
        &dir,
        "workers/builder/skills/tdd/SKILL.md",
        "---\nname: tdd\ndescription: Red, green, refactor.\n---\n\nWrite the failing test first.\n",
    );
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::SkillSchema,
            "workers/builder/skills/tdd/SKILL.md",
            Some(2),
            ""
        )
    );
}

#[test]
fn a_skill_without_frontmatter() {
    let dir = fixture("skill-frontmatter");
    remove(&dir, "skills/write-orf/SKILL.md");
    write(&dir, "skills/write-orf/SKILL.md", "# Write ORF\n");
    let d = single(&dir);
    assert_eq!(
        place(&d),
        (
            Rule::InvalidFrontmatter,
            "skills/write-orf/SKILL.md",
            Some(1),
            ""
        )
    );
}
