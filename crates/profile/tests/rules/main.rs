//! One test per `Rule`: the exhaustive match below makes a missing case a compile error.
//! Each case is the example tree with one minimal mutation.

#[path = "../common/mod.rs"]
mod common;

use common::{edit, fixture, remove, render, write};
use profile::{Diagnostic, Rule, Severity};

/// What one mutation produced, and where the rule must point.
struct Case {
    diagnostics: Vec<Diagnostic>,
    file: &'static str,
    line: Option<usize>,
}

/// The last edge of the `merge` stage, the end of `factory.yaml`.
const MERGE_EDGES: &str = "x-when: { gate: merge, answer: merge } }\n";

/// `x-tags` after `x-version`, from line 7: `risk` at 8, its bands at 11 and 12.
fn with_tags(dir: &std::path::Path, tags: &str) {
    edit(
        dir,
        "factory.yaml",
        "x-version: \"2.0.0\"\n",
        &format!("x-version: \"2.0.0\"\n{tags}"),
    );
}

const TAGS: &str = "x-tags:
  - id: risk
    description: How carefully to read.
    bands:
      - { min: 0.0, max: 0.3, meaning: Skim }
      - { min: 0.3, max: 1.0, meaning: Read }
";

/// A scorer of the reviewer: its name at line 2, its labels at 5, the rubric at 9.
const SCORER: &str = "---
name: review-quality
workers: [reviewer]
passingScore: 0.5
labels:
  - { value: good, score: 1.0 }
  - { value: poor, score: 0.0 }
---
Did the review find the problems a person found later?
";

const SECOND_SCHEDULE: &str = "    schedule: { cron: \"0 7 * * 1-5\" }\n";

fn case(rule: Rule) -> Case {
    let dir = fixture(rule.code());
    let (file, line) = match rule {
        Rule::MissingFactoryYaml => {
            remove(&dir, "factory.yaml");
            ("factory.yaml", None)
        }
        Rule::InvalidYaml => {
            edit(
                &dir,
                "factory.yaml",
                "name: flock-factory\n",
                "name: [flock-factory\n",
            );
            ("factory.yaml", Some(4))
        }
        Rule::UnsupportedYaml => {
            edit(
                &dir,
                "factory.yaml",
                "runner: linux-docker",
                "runner: &r linux-docker",
            );
            ("factory.yaml", Some(26))
        }
        Rule::InvalidFrontmatter => {
            let path = dir.join("workers/qa/worker.md");
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, text.strip_prefix("---\n").unwrap()).unwrap();
            ("workers/qa/worker.md", Some(1))
        }
        Rule::UnsupportedSchemaVersion => {
            edit(
                &dir,
                "factory.yaml",
                "schemaVersion: \"0.2.0\"",
                "schemaVersion: \"0.3.0\"",
            );
            ("factory.yaml", Some(2))
        }
        Rule::UnsupportedProfile => {
            edit(
                &dir,
                "factory.yaml",
                "open-factory-profile@0.1",
                "open-factory-profile@0.2",
            );
            ("factory.yaml", Some(5))
        }
        Rule::FactorySchema => {
            edit(&dir, "factory.yaml", "x-max-rounds: 3", "x-max-rounds: 0");
            ("factory.yaml", Some(107))
        }
        Rule::WorkerSchema => {
            edit(
                &dir,
                "workers/risk/worker.md",
                "workerRole: review",
                "workerRole: reviewer",
            );
            ("workers/risk/worker.md", Some(3))
        }
        Rule::UnsupportedFeature => {
            edit(
                &dir,
                "factory.yaml",
                "  - format: claude-code",
                "  - format: cursor",
            );
            ("factory.yaml", Some(19))
        }
        Rule::MissingWorker => {
            edit(&dir, "factory.yaml", "worker: builder", "worker: build-bot");
            ("factory.yaml", Some(104))
        }
        Rule::MissingPromptFile => {
            remove(&dir, "stages/risk.md");
            ("factory.yaml", Some(127))
        }
        Rule::PathOutsideFactory => {
            edit(
                &dir,
                "factory.yaml",
                "file: stages/risk.md",
                "file: ../risk.md",
            );
            ("factory.yaml", Some(127))
        }
        Rule::MissingHookDir => {
            remove(&dir, "hooks/claude-code/builder");
            ("workers/builder/worker.md", Some(7))
        }
        Rule::InvalidHookSettings => {
            write(
                &dir,
                "hooks/claude-code/guard/settings.json",
                "{\n  \"permissions\": [\n",
            );
            ("hooks/claude-code/guard/settings.json", Some(3))
        }
        Rule::UnknownEdgeTarget => {
            edit(&dir, "factory.yaml", "to: risk\n", "to: risky\n");
            ("factory.yaml", Some(123))
        }
        Rule::UnknownOnFailStage => {
            edit(
                &dir,
                "factory.yaml",
                "        onFail: build\n      to: risk",
                "        onFail: builder\n      to: risk",
            );
            ("factory.yaml", Some(122))
        }
        Rule::UnknownJoinStage => {
            edit(
                &dir,
                "factory.yaml",
                "x-join: [build, acceptance-tests]",
                "x-join: [build, acceptance-test]",
            );
            ("factory.yaml", Some(119))
        }
        Rule::JoinNotReached => {
            edit(
                &dir,
                "factory.yaml",
                "      prompt: { file: stages/acceptance-tests.md }\n      outputs: Acceptance tests under src/acceptanceTest, committed on the branch.\n      to: verify-build",
                "      prompt: { file: stages/acceptance-tests.md }\n      outputs: Acceptance tests under src/acceptanceTest, committed on the branch.\n      to: risk",
            );
            ("factory.yaml", Some(114))
        }
        Rule::UnknownGate => {
            edit(
                &dir,
                "factory.yaml",
                MERGE_EDGES,
                &format!(
                    "{MERGE_EDGES}        - {{ stage: end, when: \"Approved.\", x-when: {{ gate: approve, answer: approved }} }}\n"
                ),
            );
            ("factory.yaml", Some(177))
        }
        Rule::UnknownGateAnswer => {
            edit(
                &dir,
                "factory.yaml",
                MERGE_EDGES,
                &format!(
                    "{MERGE_EDGES}        - {{ stage: end, when: \"Merged.\", x-when: {{ gate: merge, answer: merged }} }}\n"
                ),
            );
            ("factory.yaml", Some(177))
        }
        Rule::GateAnswerWithoutEdge => {
            edit(
                &dir,
                "factory.yaml",
                "x-answers: [merge, rework]",
                "x-answers: [merge, rework, park]",
            );
            ("factory.yaml", Some(173))
        }
        Rule::EdgeWithoutGateAnswer => {
            edit(
                &dir,
                "factory.yaml",
                MERGE_EDGES,
                &format!(
                    "{MERGE_EDGES}        - {{ stage: review-full, when: \"The diff changed since review.\" }}\n"
                ),
            );
            ("factory.yaml", Some(177))
        }
        Rule::Foreman => {
            edit(
                &dir,
                "workers/foreman/worker.md",
                "workerRole: foreman",
                "workerRole: custom",
            );
            ("factory.yaml", Some(72))
        }
        Rule::ParallelSingleEdge => {
            edit(
                &dir,
                "factory.yaml",
                "      to: qa-run\n",
                "      x-parallel: true\n      to: qa-run\n",
            );
            ("factory.yaml", Some(129))
        }
        Rule::EndUnreachable => {
            edit(
                &dir,
                "factory.yaml",
                "{ stage: end,    when: \"The gate answered 'approved'.\"",
                "{ stage: prepare, when: \"The gate answered 'approved'.\"",
            );
            edit(
                &dir,
                "factory.yaml",
                "{ stage: end,   when: \"The gate answered 'merge'.\"",
                "{ stage: build, when: \"The gate answered 'merge'.\"",
            );
            ("factory.yaml", Some(73))
        }
        Rule::UnreachableStage => {
            edit(
                &dir,
                "factory.yaml",
                "    merge:\n      worker: foreman\n",
                "    orphan:\n      worker: foreman\n      prompt: Nothing leads here.\n      to: end\n\n    merge:\n      worker: foreman\n",
            );
            ("factory.yaml", Some(166))
        }
        Rule::LessCheckingWithoutXWhen => {
            edit(
                &dir,
                "factory.yaml",
                "          when: \"Otherwise.\"\n",
                "          when: \"Otherwise.\"\n        - { stage: merge, when: \"A trivial change.\" }\n",
            );
            ("factory.yaml", Some(144))
        }
        Rule::MissingRunner => {
            remove(&dir, "runners/linux-docker.yaml");
            ("factory.yaml", Some(26))
        }
        Rule::MissingBenchmarkSuite => {
            edit(&dir, "factory.yaml", "suite: core", "suite: smoke");
            ("factory.yaml", Some(68))
        }
        Rule::MissingBenchmarkTask => {
            remove(&dir, "benchmarks/core/tasks/unknown-store.yaml");
            ("benchmarks/core/suite.yaml", Some(4))
        }
        Rule::BenchmarkTaskSchema => {
            edit(
                &dir,
                "benchmarks/core/tasks/unknown-store.yaml",
                "x-hidden-tests:",
                "x-hidden-test:",
            );
            ("benchmarks/core/tasks/unknown-store.yaml", Some(10))
        }
        Rule::BenchmarkSuiteSchema => {
            edit(
                &dir,
                "benchmarks/core/suite.yaml",
                "stage: prepare\n",
                "stage: prepare\nrounds: 2\n",
            );
            ("benchmarks/core/suite.yaml", Some(4))
        }
        Rule::UnlistedBenchmarkTask => {
            edit(
                &dir,
                "benchmarks/core/suite.yaml",
                "tasks: [unknown-store]",
                "tasks: []",
            );
            ("benchmarks/core/tasks/unknown-store.yaml", Some(1))
        }
        Rule::StartingRepoInBothLists => {
            edit(
                &dir,
                "benchmarks/core/tasks/unknown-store.yaml",
                "x-hidden-tests:",
                &format!(
                    "x-starting-repo-refs: [\"github:flock/price-service@{}\"]\nx-hidden-tests:",
                    "ab".repeat(32)
                ),
            );
            ("benchmarks/core/tasks/unknown-store.yaml", Some(10))
        }
        Rule::MissingHiddenTests => {
            remove(&dir, "benchmarks/core/hidden/unknown-store");
            ("benchmarks/core/tasks/unknown-store.yaml", Some(11))
        }
        Rule::SkillSchema => {
            edit(
                &dir,
                "skills/write-orf/SKILL.md",
                "version: \"1.0.0\"",
                "version: \"1.0\"",
            );
            ("skills/write-orf/SKILL.md", Some(5))
        }
        Rule::UnknownStage => {
            edit(
                &dir,
                "automations/define-on-idea/automation.md",
                "stage: ticket",
                "stage: tickets",
            );
            ("automations/define-on-idea/automation.md", Some(3))
        }
        Rule::TagDefinedTwice => {
            with_tags(
                &dir,
                &format!("{TAGS}  - id: risk\n    description: Read it again.\n"),
            );
            ("factory.yaml", Some(13))
        }
        Rule::TagBands => {
            with_tags(
                &dir,
                &TAGS.replace("min: 0.3, max: 1.0", "min: 0.2, max: 1.0"),
            );
            ("factory.yaml", Some(12))
        }
        Rule::AutomationSchema => {
            edit(
                &dir,
                "automations/ops-watch/automation.md",
                "displayName: Production watch\n",
                "displayName: Production watch\npriority: high\n",
            );
            ("automations/ops-watch/automation.md", Some(3))
        }
        Rule::RunnerSchema => {
            edit(&dir, "runners/linux-docker.yaml", "os: linux", "os: macos");
            ("runners/linux-docker.yaml", Some(3))
        }
        Rule::WebhookSchema => {
            write(
                &dir,
                "webhooks/jira.yaml",
                "secretName: JIRA_WEBHOOK_SECRET\nsignatureScheme: github\n",
            );
            ("webhooks/jira.yaml", Some(1))
        }
        Rule::ScorerSchema => {
            write(
                &dir,
                "scorers/review-quality/scorer.md",
                &SCORER.replace("workers:", "colour: red\nworkers:"),
            );
            ("scorers/review-quality/scorer.md", Some(3))
        }
        Rule::UnnamedSchedules => {
            edit(
                &dir,
                "automations/ops-watch/automation.md",
                SECOND_SCHEDULE,
                &format!(
                    "{SECOND_SCHEDULE}  - provider: schedule\n    event: cron_fired\n    schedule: {{ cron: \"0 12 * * 1-5\" }}\n"
                ),
            );
            ("automations/ops-watch/automation.md", Some(10))
        }
        Rule::WebhookDeliveryHeader => {
            write(
                &dir,
                "webhooks/jira.yaml",
                "secretName: JIRA_WEBHOOK_SECRET\ndeliveryIdHeader: Authorization\n",
            );
            ("webhooks/jira.yaml", Some(2))
        }
        Rule::EmptyScorerRubric => {
            write(
                &dir,
                "scorers/review-quality/scorer.md",
                SCORER
                    .split_inclusive('\n')
                    .take(8)
                    .collect::<String>()
                    .as_str(),
            );
            ("scorers/review-quality/scorer.md", None)
        }
        Rule::ScorerNamedTwice => {
            write(&dir, "scorers/a/scorer.md", SCORER);
            write(&dir, "scorers/b/scorer.md", SCORER);
            ("scorers/b/scorer.md", Some(2))
        }
        Rule::ScorerLabels => {
            write(
                &dir,
                "scorers/review-quality/scorer.md",
                &SCORER.replace("score: 0.0", "score: 0.7"),
            );
            ("scorers/review-quality/scorer.md", Some(5))
        }
        Rule::UnknownRepository => {
            edit(
                &dir,
                "factory.yaml",
                "    repository: { owner: flock-community, name: flock-factory }\n",
                "    repository: { owner: flock-community, name: flock-hooks }\n",
            );
            ("factory.yaml", Some(21))
        }
        Rule::MissingCodeForge => {
            edit(
                &dir,
                "factory.yaml",
                "  - { owner: flock, name: price-service }\n\nsecrets:",
                "  - { owner: flock, name: price-service, codeForge: github }\ncodeForges: [github, gitlab]\nsecrets:",
            );
            ("factory.yaml", Some(9))
        }
        Rule::SpawnableByWithBlueprint => {
            edit(
                &dir,
                "workers/qa/worker.md",
                "x-version: \"1.0.0\"\n",
                "x-version: \"1.0.0\"\nspawnableBy: [foreman]\n",
            );
            ("workers/qa/worker.md", Some(5))
        }
        Rule::SuiteNamedTwice => {
            write(
                &dir,
                "benchmarks/smoke/suite.yaml",
                "name: core\nstage: prepare\ntasks: []\n",
            );
            ("benchmarks/smoke/suite.yaml", Some(1))
        }
        Rule::ConfigurationNamedTwice => {
            edit(
                &dir,
                "benchmarks/core/suite.yaml",
                "tasks: [unknown-store]\n",
                "tasks: [unknown-store]\nconfigurations:\n  - name: opus\n  - name: opus\n",
            );
            ("benchmarks/core/suite.yaml", Some(7))
        }
        Rule::HiddenTestsOutsideWorkspace => {
            edit(
                &dir,
                "benchmarks/core/tasks/unknown-store.yaml",
                "to: src/acceptanceTest/kotlin/hidden",
                "to: ../hidden",
            );
            ("benchmarks/core/tasks/unknown-store.yaml", Some(12))
        }
        Rule::RequirementNamedTwice => {
            with_tags(
                &dir,
                "x-stacks:
  shell:
    when: \"*.sh\"
    gate:
      - { kind: lint, name: shellcheck, run: \"true\" }
      - { kind: static-analysis, name: shellcheck, run: \"true\" }
",
            );
            ("factory.yaml", Some(12))
        }
        Rule::AnalyserNamedTwice => {
            with_tags(
                &dir,
                "x-analysers:
  - { id: coverage, run: \"true\", tags: [untested] }
  - { id: coverage, run: \"false\", tags: [attention] }
",
            );
            ("factory.yaml", Some(9))
        }
        Rule::UnknownAnalyser => {
            edit(
                &dir,
                "factory.yaml",
                "      prompt: { file: stages/risk.md }\n",
                "      prompt: { file: stages/risk.md }\n      x-analyse: { analysers: [coverage] }\n",
            );
            ("factory.yaml", Some(128))
        }
        Rule::MissingXTickets => {
            edit(
                &dir,
                "factory.yaml",
                "      x-questions: true\n",
                "      x-questions: true\n      x-check: { checks: [{ tickets: sized }] }\n",
            );
            ("factory.yaml", Some(84))
        }
        Rule::UnknownSkill => {
            edit(
                &dir,
                "workers/builder/worker.md",
                "workerRole: implement\n",
                "workerRole: implement\nx-required-skills: [write-orf, kotlin-craft]\n",
            );
            ("workers/builder/worker.md", Some(4))
        }
        Rule::AnalyserTagUndefined => {
            with_tags(
                &dir,
                "x-analysers:
  - { id: coverage, run: \"true\", tags: [untested, uncovered] }
",
            );
            ("factory.yaml", Some(8))
        }
        Rule::ReservedTag => {
            with_tags(
                &dir,
                "x-tags:
  - { id: catcher/lint, description: Ours. }
",
            );
            ("factory.yaml", Some(8))
        }
        Rule::ClassifyWithJudgement => {
            edit(
                &dir,
                "factory.yaml",
                "      prompt: { file: stages/risk.md }\n",
                "      prompt: { file: stages/risk.md }\n      x-classify: true\n      x-review: true\n",
            );
            ("factory.yaml", Some(128))
        }
    };
    let loaded = profile::load(&dir);
    assert!(
        loaded.factory.is_none(),
        "{}: errors must withhold the factory",
        rule.code()
    );
    Case {
        diagnostics: loaded.diagnostics,
        file,
        line,
    }
}

/// The errors are exactly this rule, and each names the expected file and line.
fn assert_case(rule: Rule) {
    let case = case(rule);
    let rendered = render(&case.diagnostics);
    let errors: Vec<&Diagnostic> = case
        .diagnostics
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(!errors.is_empty(), "{}: no error reported", rule.code());
    for e in &errors {
        assert_eq!(e.rule, rule, "{}: unexpected {rendered:#?}", rule.code());
        assert_eq!(
            (e.file.as_str(), e.line),
            (case.file, case.line),
            "{}: wrong place {rendered:#?}",
            rule.code()
        );
        assert!(!e.message.is_empty());
    }
}

macro_rules! rule_tests {
    ($($name:ident => $rule:ident),+ $(,)?) => {
        $( #[test] fn $name() { assert_case(Rule::$rule); } )+

        #[test]
        fn every_rule_has_a_test() {
            let tested = [$(Rule::$rule),+];
            assert_eq!(tested.as_slice(), Rule::ALL);
        }
    };
}

rule_tests! {
    missing_factory_yaml => MissingFactoryYaml,
    invalid_yaml => InvalidYaml,
    unsupported_yaml => UnsupportedYaml,
    invalid_frontmatter => InvalidFrontmatter,
    unsupported_schema_version => UnsupportedSchemaVersion,
    unsupported_profile => UnsupportedProfile,
    factory_schema => FactorySchema,
    worker_schema => WorkerSchema,
    unsupported_feature => UnsupportedFeature,
    missing_worker => MissingWorker,
    missing_prompt_file => MissingPromptFile,
    path_outside_factory => PathOutsideFactory,
    missing_hook_dir => MissingHookDir,
    invalid_hook_settings => InvalidHookSettings,
    unknown_edge_target => UnknownEdgeTarget,
    unknown_on_fail_stage => UnknownOnFailStage,
    unknown_join_stage => UnknownJoinStage,
    join_not_reached => JoinNotReached,
    unknown_gate => UnknownGate,
    unknown_gate_answer => UnknownGateAnswer,
    gate_answer_without_edge => GateAnswerWithoutEdge,
    edge_without_gate_answer => EdgeWithoutGateAnswer,
    foreman => Foreman,
    parallel_single_edge => ParallelSingleEdge,
    end_unreachable => EndUnreachable,
    unreachable_stage => UnreachableStage,
    less_checking_without_x_when => LessCheckingWithoutXWhen,
    missing_runner => MissingRunner,
    missing_benchmark_suite => MissingBenchmarkSuite,
    missing_benchmark_task => MissingBenchmarkTask,
    benchmark_task_schema => BenchmarkTaskSchema,
    benchmark_suite_schema => BenchmarkSuiteSchema,
    unlisted_benchmark_task => UnlistedBenchmarkTask,
    starting_repo_in_both_lists => StartingRepoInBothLists,
    missing_hidden_tests => MissingHiddenTests,
    skill_schema => SkillSchema,
    unknown_stage => UnknownStage,
    tag_defined_twice => TagDefinedTwice,
    tag_bands => TagBands,
    automation_schema => AutomationSchema,
    runner_schema => RunnerSchema,
    webhook_schema => WebhookSchema,
    scorer_schema => ScorerSchema,
    unnamed_schedules => UnnamedSchedules,
    webhook_delivery_header => WebhookDeliveryHeader,
    empty_scorer_rubric => EmptyScorerRubric,
    scorer_named_twice => ScorerNamedTwice,
    scorer_labels => ScorerLabels,
    unknown_repository => UnknownRepository,
    missing_code_forge => MissingCodeForge,
    spawnable_by_with_blueprint => SpawnableByWithBlueprint,
    suite_named_twice => SuiteNamedTwice,
    configuration_named_twice => ConfigurationNamedTwice,
    hidden_tests_outside_workspace => HiddenTestsOutsideWorkspace,
    requirement_named_twice => RequirementNamedTwice,
    analyser_named_twice => AnalyserNamedTwice,
    unknown_analyser => UnknownAnalyser,
    unknown_skill => UnknownSkill,
    analyser_tag_undefined => AnalyserTagUndefined,
    reserved_tag => ReservedTag,
    classify_with_judgement => ClassifyWithJudgement,
    missing_x_tickets => MissingXTickets,
}
