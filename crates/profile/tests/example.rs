//! The first fixture: the flock-factory tree loads clean, with the facts the runtime relies on.

mod common;

use std::fs;

use common::{clean, example, real_tree, render};
use profile::{Check, Edges, Factory, Target, When};
use serde_json::json;

fn stage_names(factory: &Factory) -> Vec<&str> {
    factory
        .blueprint
        .stages
        .iter()
        .map(|s| s.name.as_str())
        .collect()
}

fn targets(edges: &Edges) -> Vec<Target> {
    edges.targets().into_iter().cloned().collect()
}

fn stage(name: &str) -> Target {
    Target::Stage(name.into())
}

#[test]
fn the_example_tree_loads_clean() {
    let factory = clean(&example());
    assert_eq!(factory.name, "flock-factory");
    assert_eq!(factory.version, "2.0.0");
    assert_eq!(factory.root, example());
}

#[test]
fn the_real_flock_factory_tree_loads_clean() {
    let Some(tree) = real_tree() else {
        eprintln!("note: ../flock-factory not found, skipping");
        return;
    };
    let loaded = profile::load(&tree);
    assert_eq!(render(&loaded.diagnostics), Vec::<String>::new());
    let factory = loaded.factory.expect("a clean tree yields a factory");

    // An idea goes to `ticket`, an approved ticket straight to `prepare`.
    let Edges::When(start) = &factory.blueprint.start else {
        panic!("start has conditional edges");
    };
    let routed: Vec<(Target, Option<When>)> = start
        .iter()
        .map(|edge| (edge.target.clone(), edge.x_when.clone()))
        .collect();
    assert_eq!(
        routed,
        [
            (stage("ticket"), Some(When::Ticket(false))),
            (stage("prepare"), Some(When::Ticket(true))),
        ]
    );

    let risk = factory.blueprint.stage("risk").unwrap();
    let checks = &risk.check.as_ref().expect("risk has a check").checks;
    assert!(
        checks.contains(&Check::EveryHunk { id: "risk".into() }),
        "{checks:?}"
    );
}

#[test]
fn stages_in_workflow_order_and_the_foreman() {
    let factory = clean(&example());
    assert_eq!(
        stage_names(&factory),
        [
            "ticket",
            "prepare",
            "build",
            "acceptance-tests",
            "verify-build",
            "risk",
            "qa-run",
            "review-light",
            "review-full",
            "verify-findings",
            "merge"
        ]
    );
    assert_eq!(factory.blueprint.worker, "foreman");
    assert_eq!(
        targets(&factory.blueprint.start),
        [stage("ticket"), stage("prepare")]
    );
    let workers: Vec<&String> = factory.workers.keys().collect();
    assert_eq!(
        workers,
        [
            "builder",
            "foreman",
            "ops",
            "qa",
            "retro",
            "reviewer",
            "risk",
            "ticket-writer",
            "verifier"
        ]
    );
}

#[test]
fn build_and_acceptance_tests_run_in_parallel_and_join_at_verify_build() {
    let factory = clean(&example());
    let bp = &factory.blueprint;
    let prepare = bp.stage("prepare").unwrap();
    assert!(prepare.parallel);
    assert_eq!(
        targets(&prepare.to),
        [stage("build"), stage("acceptance-tests")]
    );
    let verify = bp.stage("verify-build").unwrap();
    assert_eq!(verify.join, ["build", "acceptance-tests"]);
    assert!(!verify.parallel);
    for joined in ["build", "acceptance-tests"] {
        assert_eq!(
            bp.stage(joined).unwrap().to,
            Edges::To(stage("verify-build"))
        );
    }
}

#[test]
fn checks_are_typed_with_on_fail() {
    let factory = clean(&example());
    let bp = &factory.blueprint;
    let verify = bp.stage("verify-build").unwrap().check.as_ref().unwrap();
    assert_eq!(
        verify.checks,
        [Check::Run {
            command: "./gradlew check".into(),
            timeout: Some(1800)
        }]
    );
    assert_eq!(verify.on_fail, "build");
    for name in ["qa-run", "review-light", "verify-findings"] {
        let check = bp.stage(name).unwrap().check.as_ref().unwrap();
        assert_eq!(check.checks, [Check::NoOpenBlocking], "{name}");
        assert_eq!(check.on_fail, "build", "{name}");
    }
    for name in [
        "ticket",
        "prepare",
        "build",
        "acceptance-tests",
        "risk",
        "review-full",
        "merge",
    ] {
        assert!(bp.stage(name).unwrap().check.is_none(), "{name}");
    }
}

#[test]
fn risk_routing_edge_carries_its_x_when() {
    let factory = clean(&example());
    let Edges::When(edges) = &factory.blueprint.stage("qa-run").unwrap().to else {
        panic!("qa-run has conditional edges");
    };
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[0].target, stage("review-light"));
    assert_eq!(edges[0].when, "Low risk: the light review is enough.");
    assert_eq!(
        edges[0].x_when,
        Some(When::Check(Check::TagBelow {
            id: "risk".into(),
            value: 0.3
        }))
    );
    assert_eq!(edges[1].target, stage("review-full"));
    assert_eq!(edges[1].x_when, None);
}

#[test]
fn edges_to_end_and_round_limits() {
    let factory = clean(&example());
    let bp = &factory.blueprint;
    assert_eq!(
        targets(&bp.stage("merge").unwrap().to),
        [stage("build"), Target::End]
    );
    assert!(bp.stages.iter().all(|s| s.max_rounds == 3));
}

#[test]
fn gates_keep_their_prompt_and_outputs() {
    let factory = clean(&example());
    let bp = &factory.blueprint;
    let approve = &bp.stage("ticket").unwrap().gates;
    assert_eq!(approve.len(), 1);
    assert_eq!(approve[0].name, "approve");
    assert_eq!(approve[0].outputs, "'approved', or 'revise' with notes");
    let merge = &bp.stage("merge").unwrap().gates;
    assert_eq!(merge[0].name, "merge");
    assert!(merge[0].prompt.starts_with("Review the pull request"));
    assert!(bp.stage("build").unwrap().gates.is_empty());
}

#[test]
fn gates_keep_their_answers_and_edges_follow_them() {
    let factory = clean(&example());
    let bp = &factory.blueprint;
    let ticket = bp.stage("ticket").unwrap();
    assert_eq!(ticket.gates[0].answers, ["approved", "revise"]);
    assert_eq!(
        bp.stage("merge").unwrap().gates[0].answers,
        ["merge", "rework"]
    );
    let Edges::When(edges) = &ticket.to else {
        panic!("ticket has conditional edges");
    };
    let answer = |answer: &str| {
        Some(When::Gate {
            gate: "approve".into(),
            answer: answer.into(),
        })
    };
    assert_eq!(edges[0].x_when, answer("revise"));
    assert_eq!(edges[1].x_when, answer("approved"));
}

#[test]
fn only_the_ticket_stage_may_ask_questions() {
    let factory = clean(&example());
    for stage in &factory.blueprint.stages {
        assert_eq!(stage.questions, stage.name == "ticket", "{}", stage.name);
    }
}

#[test]
fn prompts_are_resolved_inline_or_from_their_file() {
    let factory = clean(&example());
    let bp = &factory.blueprint;
    assert_eq!(
        bp.stage("verify-build").unwrap().prompt,
        "Summarise what changed and which checks ran."
    );
    assert_eq!(
        bp.stage("build").unwrap().prompt,
        fs::read_to_string(example().join("stages/build.md")).unwrap()
    );
    let build = bp.stage("build").unwrap();
    assert_eq!(build.worker, "builder");
    assert!(
        build
            .inputs
            .as_deref()
            .unwrap()
            .starts_with("Ticket, examples")
    );
    assert_eq!(build.outputs, None);
}

#[test]
fn workers_carry_version_prompt_and_effective_harness() {
    let factory = clean(&example());
    let builder = &factory.workers["builder"];
    assert_eq!(builder.version, "1.0.0");
    assert_eq!(builder.role, "implement");
    assert!(!builder.prompt.trim().is_empty());
    assert!(!builder.prompt.starts_with("---"));
    assert_eq!(builder.harness.kind.as_deref(), Some("claude-code"));
    assert_eq!(builder.harness.model.as_deref(), Some("claude-opus-5-5"));
    let risk = &factory.workers["risk"];
    assert_eq!(risk.harness.kind.as_deref(), Some("claude-code"));
    assert_eq!(risk.harness.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(factory.workers["foreman"].role, "foreman");
    let ops = &factory.workers["ops"];
    assert_eq!(ops.secrets, Some(json!(["GRAFANA_SERVICE_ACCOUNT_TOKEN"])));
    assert!(ops.mcp_servers.as_ref().unwrap().get("grafana").is_some());
    assert_eq!(builder.mcp_servers, None, "workerDefaults has none");
}

#[test]
fn builder_hook_directory_has_its_stop_hook() {
    let factory = clean(&example());
    let builder = &factory.workers["builder"];
    assert_eq!(builder.hooks.len(), 1);
    let hook = &builder.hooks[0];
    assert_eq!(hook.format, "claude-code");
    assert_eq!(hook.path, "hooks/claude-code/builder");
    assert_eq!(hook.dir, example().join("hooks/claude-code/builder"));
    assert!(hook.strict);
    assert_eq!(hook.on_ask, "deny");
    let command = hook.settings["hooks"]["Stop"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(command.starts_with("./gradlew check"), "{command}");
}

#[test]
fn the_guard_applies_to_every_worker_after_its_own_hooks() {
    let factory = clean(&example());
    assert_eq!(factory.hooks.len(), 1);
    let guard = &factory.hooks[0];
    assert_eq!(guard.path, "hooks/claude-code/guard");
    let deny: Vec<&str> = guard.settings["permissions"]["deny"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap())
        .collect();
    assert!(deny.contains(&"Edit(src/acceptanceTest/**)"));
    assert!(deny.contains(&"Write(.claude/**)"));
    assert_eq!(deny.len(), 11);
    let order: Vec<&str> = factory
        .hooks_for(&factory.workers["builder"])
        .map(|h| h.path.as_str())
        .collect();
    assert_eq!(
        order,
        ["hooks/claude-code/builder", "hooks/claude-code/guard"]
    );
    let qa: Vec<&str> = factory
        .hooks_for(&factory.workers["qa"])
        .map(|h| h.path.as_str())
        .collect();
    assert_eq!(qa, ["hooks/claude-code/guard"]);
}

#[test]
fn passed_on_values_are_kept_raw() {
    let factory = clean(&example());
    assert_eq!(factory.learning.as_ref().unwrap()["proposer"], "retro");
    assert_eq!(
        factory
            .skill_sources
            .as_ref()
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        6
    );
    assert_eq!(
        factory.secrets,
        Some(json!(["ANTHROPIC_API_KEY", "JIRA_TOKEN"]))
    );
    assert!(factory.mcp_servers.as_ref().unwrap().get("jira").is_some());
    assert_eq!(factory.document["x-profile"], "open-factory-profile@0.1");
    assert_eq!(
        factory.worker_defaults["harness"]["model"],
        "claude-opus-5-5"
    );
}
