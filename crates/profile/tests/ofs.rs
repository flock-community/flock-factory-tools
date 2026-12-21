//! The OFS files these tools validate and never run (DESIGN §8), and the OFS rules around
//! repositories, workers and suites. Each test names the SPEC section it holds the loader to.

mod common;

use common::{clean, edit, fixture, render, write};
use profile::{Diagnostic, NotRun, Rule};

fn found(dir: &std::path::Path) -> Vec<(Rule, String, Option<usize>, String)> {
    let loaded = profile::load(dir);
    assert_eq!(
        loaded.factory.is_none(),
        loaded.has_errors(),
        "{:#?}",
        render(&loaded.diagnostics)
    );
    loaded
        .diagnostics
        .iter()
        .map(|d: &Diagnostic| (d.rule, d.file.clone(), d.line, d.path.clone()))
        .collect()
}

fn one(
    rule: Rule,
    file: &str,
    line: usize,
    path: &str,
) -> Vec<(Rule, String, Option<usize>, String)> {
    vec![(rule, file.to_string(), Some(line), path.to_string())]
}

const RUNNER: &str = "runners/linux-docker.yaml";
const OPS_WATCH: &str = "automations/ops-watch/automation.md";
const RETRO: &str = "automations/retro-after-merge/automation.md";

#[test]
fn the_example_tree_has_automations_and_a_runner_that_are_not_run() {
    let factory = clean(&common::example());
    assert_eq!(
        factory.not_run,
        NotRun {
            automations: vec![
                "define-on-idea".into(),
                "deliver-on-approved".into(),
                "ops-watch".into(),
                "retro-after-merge".into(),
            ],
            runners: vec!["linux-docker".into()],
            webhooks: vec![],
            scorers: vec![],
        }
    );
    assert_eq!(
        factory.not_run.summary().as_deref(),
        Some("4 automations, 1 runner")
    );
    assert_eq!(NotRun::default().summary(), None);
}

#[test]
fn webhooks_and_scorers_are_counted() {
    let dir = fixture("not-run");
    write(
        &dir,
        "webhooks/jira.yaml",
        "secretName: JIRA_WEBHOOK_SECRET\n",
    );
    write(
        &dir,
        "scorers/review-quality/scorer.md",
        "---\nname: review-quality\nscopeMode: task\npassingScore: 0.5\nlabels:\n  - { value: good, score: 1 }\n  - { value: poor, score: 0 }\n---\nWas it right?\n",
    );
    let factory = clean(&dir);
    assert_eq!(
        factory.not_run.summary().as_deref(),
        Some("4 automations, 1 runner, 1 webhook, 1 scorer")
    );
}

// --- §3: duplicate keys in every YAML file ---

#[test]
fn spec_3_duplicate_keys_are_rejected_in_runners_webhooks_automations_and_scorers() {
    let dir = fixture("duplicate-runner");
    edit(
        &dir,
        RUNNER,
        "  arch: x86_64\n",
        "  arch: x86_64\n  arch: aarch64\n",
    );
    let d = found(&dir);
    assert_eq!(d, one(Rule::InvalidYaml, RUNNER, 6, ""), "{d:#?}");

    let dir = fixture("duplicate-webhook");
    write(&dir, "webhooks/jira.yaml", "secretName: A\nsecretName: B\n");
    assert_eq!(
        found(&dir),
        one(Rule::InvalidYaml, "webhooks/jira.yaml", 2, "")
    );

    let dir = fixture("duplicate-automation");
    edit(
        &dir,
        OPS_WATCH,
        "worker: ops\n",
        "worker: ops\nworker: retro\n",
    );
    assert_eq!(found(&dir), one(Rule::InvalidYaml, OPS_WATCH, 4, ""));

    let dir = fixture("duplicate-scorer");
    write(
        &dir,
        "scorers/review-quality/scorer.md",
        "---\nname: a\nname: b\n---\nWas it right?\n",
    );
    assert_eq!(
        found(&dir),
        one(Rule::InvalidYaml, "scorers/review-quality/scorer.md", 3, "")
    );
}

// --- §5.5 runners ---

#[test]
fn spec_5_5_a_linux_runner_needs_a_docker_image() {
    let dir = fixture("runner-no-image");
    edit(
        &dir,
        RUNNER,
        "  linux:\n    dockerImage: eclipse-temurin:21-jdk\n",
        "",
    );
    assert_eq!(found(&dir), one(Rule::RunnerSchema, RUNNER, 3, "/platform"));

    // `platform.os` defaults to linux, so a runner without `platform` needs one too.
    let dir = fixture("runner-no-platform");
    write(&dir, RUNNER, "description: Anything.\n");
    assert_eq!(found(&dir), one(Rule::RunnerSchema, RUNNER, 1, ""));
}

#[test]
fn spec_5_5_a_linux_runner_declares_no_mac_and_a_windows_runner_neither() {
    let dir = fixture("runner-linux-mac");
    edit(
        &dir,
        RUNNER,
        "  arch: x86_64\n",
        "  arch: x86_64\n  mac: { version: \"15\" }\n",
    );
    assert_eq!(found(&dir), one(Rule::RunnerSchema, RUNNER, 3, "/platform"));

    let dir = fixture("runner-windows");
    edit(&dir, RUNNER, "os: linux", "os: windows");
    assert_eq!(found(&dir), one(Rule::RunnerSchema, RUNNER, 3, "/platform"));
}

// --- §5.4 automations ---

#[test]
fn spec_5_4_an_automation_needs_a_trigger() {
    let dir = fixture("automation-no-trigger");
    write(
        &dir,
        OPS_WATCH,
        "---\nworker: ops\ntriggers: []\n---\nLook.\n",
    );
    assert_eq!(
        found(&dir),
        one(Rule::AutomationSchema, OPS_WATCH, 3, "/triggers")
    );
}

#[test]
fn spec_5_4_a_stage_targeted_automation_takes_no_per_run_override() {
    for line in [
        "model: claude-haiku-5",
        "runner: linux-docker",
        "secrets: [JIRA_TOKEN]",
        "requiredRepos: [{ owner: flock, name: price-service }]",
    ] {
        let dir = fixture("automation-stage-override");
        let file = "automations/define-on-idea/automation.md";
        edit(
            &dir,
            file,
            "stage: ticket\n",
            &format!("stage: ticket\n{line}\n"),
        );
        assert_eq!(
            found(&dir),
            one(Rule::AutomationSchema, file, 2, ""),
            "{line}"
        );
    }
}

#[test]
fn spec_5_4_a_schedule_belongs_to_a_schedule_trigger_only() {
    let dir = fixture("schedule-missing");
    edit(
        &dir,
        OPS_WATCH,
        "    schedule: { cron: \"0 7 * * 1-5\" }\n",
        "",
    );
    assert_eq!(
        found(&dir),
        one(Rule::AutomationSchema, OPS_WATCH, 5, "/triggers/0")
    );

    let dir = fixture("schedule-extra");
    edit(
        &dir,
        RETRO,
        "    event: pull_request_merged\n",
        "    event: pull_request_merged\n    schedule: { cron: \"@daily\" }\n",
    );
    assert_eq!(
        found(&dir),
        one(Rule::AutomationSchema, RETRO, 5, "/triggers/0")
    );

    // Two schedules, each with a name, may live side by side.
    let dir = fixture("schedule-named");
    edit(
        &dir,
        OPS_WATCH,
        "    schedule: { cron: \"0 7 * * 1-5\" }\n",
        "    schedule: { cron: \"0 7 * * 1-5\" }\n  - provider: schedule\n    event: cron_fired\n    schedule: { name: noon, cron: \"0 12 * * 1-5\" }\n",
    );
    clean(&dir);
}

#[test]
fn spec_5_1_an_automations_required_repos_are_attached() {
    let dir = fixture("automation-repos");
    edit(
        &dir,
        RETRO,
        "worker: retro\n",
        "worker: retro\nrequiredRepos: [{ owner: flock, name: stock-service }]\n",
    );
    assert_eq!(
        found(&dir),
        one(Rule::UnknownRepository, RETRO, 4, "/requiredRepos/0")
    );
}

// --- §5.6 webhooks ---

#[test]
fn spec_5_6_a_webhook_names_its_secret_and_a_signature_scheme_only_when_signed() {
    let dir = fixture("webhook-no-secret");
    write(&dir, "webhooks/jira.yaml", "authMode: url-token\n");
    assert_eq!(
        found(&dir),
        one(Rule::WebhookSchema, "webhooks/jira.yaml", 1, "")
    );

    let dir = fixture("webhook-unsigned");
    write(
        &dir,
        "webhooks/jira.yaml",
        "authMode: signature\nsecretName: JIRA_WEBHOOK_SECRET\n",
    );
    assert_eq!(
        found(&dir),
        one(Rule::WebhookSchema, "webhooks/jira.yaml", 1, "")
    );

    let dir = fixture("webhook-signed");
    write(
        &dir,
        "webhooks/jira.yaml",
        "authMode: signature\nsignatureScheme: standard-webhooks\nsecretName: JIRA_WEBHOOK_SECRET\ndeliveryIdHeader: X-Delivery-Id\n",
    );
    clean(&dir);
}

#[test]
fn spec_5_6_a_delivery_id_header_is_a_header_name_without_credentials() {
    for header in ["X Delivery", "cookie", "Proxy-Authorization"] {
        let dir = fixture("webhook-header");
        write(
            &dir,
            "webhooks/jira.yaml",
            &format!("secretName: JIRA_WEBHOOK_SECRET\ndeliveryIdHeader: {header}\n"),
        );
        assert_eq!(
            found(&dir),
            one(
                Rule::WebhookDeliveryHeader,
                "webhooks/jira.yaml",
                2,
                "/deliveryIdHeader"
            ),
            "{header}"
        );
    }
}

// --- §5.7 scorers ---

fn scorer(target: &str, labels: &str) -> String {
    format!(
        "---\nname: review-quality\n{target}\npassingScore: 0.5\nlabels:\n{labels}---\nWas it right?\n"
    )
}

const LABELS: &str = "  - { value: good, score: 1 }\n  - { value: poor, score: 0 }\n";
const SCORER: &str = "scorers/review-quality/scorer.md";

#[test]
fn spec_5_7_a_scorer_targets_exactly_one_of_workers_stages_and_scope_mode() {
    let dir = fixture("scorer-two-targets");
    write(
        &dir,
        SCORER,
        &scorer("workers: [reviewer]\nscopeMode: task", LABELS),
    );
    assert_eq!(found(&dir), one(Rule::ScorerSchema, SCORER, 2, ""));
}

#[test]
fn spec_5_7_a_scorer_names_existing_workers_and_stages() {
    let dir = fixture("scorer-worker");
    write(&dir, SCORER, &scorer("workers: [reviewer, critic]", LABELS));
    assert_eq!(
        found(&dir),
        one(Rule::MissingWorker, SCORER, 3, "/workers/1")
    );

    let dir = fixture("scorer-stage");
    write(
        &dir,
        SCORER,
        &scorer("stages: [review-full, review-half]", LABELS),
    );
    assert_eq!(found(&dir), one(Rule::UnknownStage, SCORER, 3, "/stages/1"));
}

#[test]
fn spec_5_7_label_values_are_unique_and_one_label_fails() {
    let dir = fixture("scorer-repeated-label");
    write(
        &dir,
        SCORER,
        &scorer(
            "scopeMode: task",
            "  - { value: good, score: 1 }\n  - { value: good, score: 0 }\n",
        ),
    );
    assert_eq!(
        found(&dir),
        one(Rule::ScorerLabels, SCORER, 7, "/labels/1/value")
    );

    let dir = fixture("scorer-no-pass");
    write(
        &dir,
        SCORER,
        &scorer(
            "scopeMode: task",
            "  - { value: good, score: 0.4 }\n  - { value: poor, score: 0 }\n",
        ),
    );
    assert_eq!(found(&dir), one(Rule::ScorerLabels, SCORER, 5, "/labels"));
}

// --- §5.1 repositories ---

#[test]
fn spec_5_1_a_workers_required_repos_match_a_declared_repository() {
    let dir = fixture("worker-repos");
    edit(
        &dir,
        "workers/qa/worker.md",
        "x-version: \"1.0.0\"\n",
        "x-version: \"1.0.0\"\nrequiredRepos: [{ owner: flock, name: price-service }, { owner: flock, name: stock-service }]\n",
    );
    assert_eq!(
        found(&dir),
        one(
            Rule::UnknownRepository,
            "workers/qa/worker.md",
            5,
            "/requiredRepos/1"
        )
    );
}

#[test]
fn spec_5_1_a_reference_names_its_forge_when_owner_and_name_are_on_two() {
    let dir = fixture("two-forges");
    edit(
        &dir,
        "factory.yaml",
        "  - { owner: flock-community, name: flock-factory }   # this tree; hooks live here\n  - { owner: flock, name: price-service }\n\nsecrets:",
        "  - { owner: flock-community, name: flock-factory, codeForge: github }\n  - { owner: flock-community, name: flock-factory, codeForge: gitlab }\ncodeForges: [github, gitlab]\nsecrets:",
    );
    let d = found(&dir);
    let ambiguous: Vec<_> = d
        .iter()
        .map(|(r, f, _, p)| (*r, f.as_str(), p.as_str()))
        .collect();
    // The factory's own hook and every worker's: none names a forge.
    assert!(
        ambiguous
            .iter()
            .all(|(r, _, p)| *r == Rule::UnknownRepository && p.ends_with("/repository")),
        "{d:#?}"
    );
    assert!(ambiguous.contains(&(
        Rule::UnknownRepository,
        "factory.yaml",
        "/hooks/0/repository"
    )));

    edit(
        &dir,
        "factory.yaml",
        "repository: { owner: flock-community, name: flock-factory }",
        "repository: { owner: flock-community, name: flock-factory, codeForge: gitlab }",
    );
    assert!(
        !found(&dir).iter().any(|(_, f, _, _)| f == "factory.yaml"),
        "naming the forge resolves it"
    );
}

#[test]
fn spec_4_a_hook_source_names_an_attached_repository() {
    let dir = fixture("hook-repository");
    edit(
        &dir,
        "workers/builder/worker.md",
        "name: flock-factory }",
        "name: flock-hooks }",
    );
    assert_eq!(
        found(&dir),
        one(
            Rule::UnknownRepository,
            "workers/builder/worker.md",
            8,
            "/hooks/0/repository"
        )
    );
}

// --- §5.2 spawnableBy ---

#[test]
fn spec_5_2_spawnable_by_names_workers_and_is_absent_with_a_blueprint() {
    let dir = fixture("spawnable-by");
    edit(
        &dir,
        "workers/qa/worker.md",
        "x-version: \"1.0.0\"\n",
        "x-version: \"1.0.0\"\nspawnableBy: [foreman, critic]\n",
    );
    let file = "workers/qa/worker.md".to_string();
    assert_eq!(
        found(&dir),
        vec![
            (
                Rule::MissingWorker,
                file.clone(),
                Some(5),
                "/spawnableBy/1".to_string()
            ),
            (
                Rule::SpawnableByWithBlueprint,
                file,
                Some(5),
                "/spawnableBy".to_string()
            ),
        ]
    );
}

// --- §5.8 suites ---

const SUITE: &str = "benchmarks/core/suite.yaml";

#[test]
fn spec_5_8_a_task_is_listed_once() {
    let dir = fixture("task-twice");
    edit(
        &dir,
        SUITE,
        "tasks: [unknown-store]",
        "tasks: [unknown-store, unknown-store]",
    );
    assert_eq!(
        found(&dir),
        one(Rule::BenchmarkSuiteSchema, SUITE, 4, "/tasks")
    );
}

#[test]
fn spec_5_8_configurations_name_existing_workers() {
    let dir = fixture("configuration-worker");
    edit(
        &dir,
        SUITE,
        "tasks: [unknown-store]\n",
        "tasks: [unknown-store]\nconfigurations:\n  - name: cheap\n    workers:\n      - { worker: builder, model: claude-haiku-5 }\n      - { worker: tester, model: claude-haiku-5 }\n",
    );
    assert_eq!(
        found(&dir),
        one(
            Rule::MissingWorker,
            SUITE,
            9,
            "/configurations/0/workers/1/worker"
        )
    );
}

#[test]
fn hidden_tests_go_inside_the_workspace() {
    for to in ["/tmp/hidden", "src/../../hidden"] {
        let dir = fixture("hidden-to");
        edit(
            &dir,
            "benchmarks/core/tasks/unknown-store.yaml",
            "to: src/acceptanceTest/kotlin/hidden",
            &format!("to: {to}"),
        );
        assert_eq!(
            found(&dir),
            one(
                Rule::HiddenTestsOutsideWorkspace,
                "benchmarks/core/tasks/unknown-store.yaml",
                12,
                "/x-hidden-tests/to"
            ),
            "{to}"
        );
    }
}
