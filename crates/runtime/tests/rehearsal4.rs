//! What the fourth rehearsal on flock-factory 6.1.0 found: an edge condition shown as a failed
//! check, an escalation without the worker's own words, a result that kept only the last round,
//! a summary's headings at the level of the input's own sections, and flock-factory 7.0.0's
//! failed check that sends the run back to an `x-parallel` stage.

mod common;

use std::fs;

use common::{World, done, exit, fixture, graded_last};
use runtime::{ItemKind, LaunchResult, Progress, Status};

fn section<'a>(input: &'a str, title: &str) -> Option<&'a str> {
    let (_, rest) = input.split_once(&format!("\n## {title}\n\n"))?;
    Some(rest.split("\n## ").next().unwrap_or(rest))
}

fn result(w: &World) -> String {
    fs::read_to_string(w.store.dir().join("result.md")).unwrap()
}

// ---- an edge condition is a route, not a check

#[test]
fn an_edge_condition_that_did_not_hold_is_the_route_it_chose_in_the_input_and_the_result() {
    let w = World::new("route-not-held");
    w.deliver(0.8);
    assert_eq!(w.drive(), Progress::Waiting);

    let merge = w.launcher.stage("merge").pop().unwrap().input;
    let checks = section(&merge, "Checks so far").expect("the checks");
    assert!(!checks.contains("tag-below"), "{checks}");
    assert!(!checks.contains("edge condition"), "{checks}");
    assert!(
        checks.contains("- `qa-run`, round 1: `orf: no-open-blocking` passed"),
        "{checks}"
    );
    let routes = section(&merge, "Routes").expect("the routes");
    assert!(
        routes.contains(
            "- `qa-run`, round 1: `orf: tag-below risk 0.3` did not hold → `review-full`"
        ),
        "{routes}"
    );
    assert!(
        !routes.contains("failed") && !routes.contains("passed"),
        "{routes}"
    );
    assert!(merge.find("## Checks so far") < merge.find("## Routes"));

    w.answer_gate("merge", "merge", None);
    assert_eq!(w.drive(), Progress::Done);
    let result = result(&w);
    let checks = section(&result, "Checks").expect("the checks");
    assert!(!checks.contains("tag-below"), "{checks}");
    let routes = section(&result, "Routes").expect("the routes");
    assert_eq!(
        routes.trim_end(),
        "- `qa-run`, round 1: `orf: tag-below risk 0.3` did not hold → `review-full`"
    );
    assert!(result.find("## Checks") < result.find("## Routes"));
}

#[test]
fn an_edge_condition_that_held_names_the_stage_it_sent_the_run_to() {
    // The grading stage carries the edge: nothing changes the code between grade and edge.
    let w = World::with("route-held", graded_last(), None);
    w.deliver(0.1);
    assert_eq!(w.drive(), Progress::Waiting);
    let merge = w.launcher.stage("merge").pop().unwrap().input;
    let routes = section(&merge, "Routes").expect("the routes");
    assert!(
        routes.contains("- `risk`, round 1: `orf: tag-below risk 0.3` held → `review-light`"),
        "{routes}"
    );
}

#[test]
fn an_input_before_any_route_has_no_routes_section() {
    let w = World::new("no-routes");
    w.deliver(0.8);
    assert_eq!(w.drive(), Progress::Waiting);
    let build = &w.launcher.stage("build")[0].input;
    assert!(section(build, "Routes").is_none(), "{build}");
}

// ---- the escalation shows what the worker said

#[test]
fn an_escalation_shows_the_workers_last_summary_next_to_the_failed_check() {
    let w = World::new("escalation-summary");
    w.deliver(0.8);
    for n in 1..=3 {
        w.commands
            .then("./gradlew check", false, &format!("gradle failure {n}\n"));
    }
    w.launcher.always("build", |request| LaunchResult {
        millis: Some(1_800_000),
        ..done(&format!(
            "Round {}. Blocked, needs a decision: the acceptance tests are QA-owned and read-only for me.",
            request.round
        ))
    });
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.state().status, Status::Escalated);

    let gate = w.only(ItemKind::Escalation);
    assert_eq!(gate.stage.as_deref(), Some("build"));
    assert!(
        gate.prompt.starts_with(
            "The build still fails, and repairing it took longer than a worker may; its output is attached."
        ),
        "{}",
        gate.prompt
    );
    let evidence = &gate.evidence;
    let check = evidence
        .find("gradle failure 3")
        .expect("the check's output");
    let said = evidence
        .find("Round 3. Blocked, needs a decision: the acceptance tests are QA-owned and read-only for me.")
        .unwrap_or_else(|| panic!("the builder's own words:\n{evidence}"));
    assert!(check < said, "{evidence}");
    assert!(
        evidence.contains("### What `build` said last, in round 3"),
        "{evidence}"
    );
    assert!(!evidence.contains("Round 2."), "only the last: {evidence}");
    // The gate event carries the same evidence, so the control room and `run questions` show it.
    let opened = w
        .of("item-opened")
        .into_iter()
        .find(|e| e["kind"] == "escalation")
        .unwrap();
    assert_eq!(opened["evidence"], evidence.as_str());
}

// ---- result.md: every round, the summary under its own heading

#[test]
fn the_result_lists_every_round_in_order_under_a_summary_heading() {
    let w = World::with("result-rounds", fixture(), Some("DEMO-7"));
    w.deliver(0.8);
    w.commands.then("./gradlew check", false, "1 test failed\n");
    w.launcher.then("build", |_| done("first try"));
    w.launcher.then("build", |_| exit(1));
    w.launcher.then("build", |_| done("second try"));
    w.launcher.then("merge", |_| {
        done("# DEMO-7: add up euros\n\n## What changed\n\nTotal.kt.")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    w.answer_gate("merge", "merge", None);
    assert_eq!(w.drive(), Progress::Done);

    let result = result(&w);
    assert!(
        result.starts_with(
            "## Summary\n\n### DEMO-7: add up euros\n\n#### What changed\n\nTotal.kt.\n\n## Run\n\nTicket: DEMO-7\nRun: run-1\nCost: "
        ) && result.contains(
            " turns\nIsolation: none\nPublished: branch factory/run-1, pull request https://example.com/pr/1, \
             review ref refs/orf/run-1.\n\n## Stages\n\n| Start | Cost (USD) | Turns | Minutes |\n"
        ),
        "{result}"
    );
    let first = result
        .find("### `build`, round 1\n\nfirst try\n")
        .expect("round 1");
    let failed = result
        .find("### `build`, round 2\n\nThe worker failed: the worker ended with exit code 1\n")
        .expect("round 2, whose worker failed");
    let second = result
        .find("### `build`, round 3\n\nsecond try\n")
        .expect("round 3");
    assert!(first < failed && failed < second, "{result}");
    let verify_first = result.find("### `verify-build`, round 1\n").unwrap();
    let verify_second = result.find("### `verify-build`, round 2\n").unwrap();
    assert!(first < verify_first && verify_first < failed, "{result}");
    assert!(second < verify_second, "{result}");
    // The summary on top is not listed again.
    assert!(!result.contains("### `merge`"), "{result}");
}

#[test]
fn the_result_keeps_a_reviewers_first_round() {
    let w = World::new("result-reject");
    w.deliver(0.8);
    w.launcher
        .then("review-full", |_| done("REJECT: the overflow."));
    w.launcher.then("verify-findings", |_| done("reproduced"));
    // The merge gate's rework sends the run back to `build`, and so through review again.
    w.launcher.then("review-full", |_| done("APPROVE: fixed."));
    assert_eq!(w.drive(), Progress::Waiting);
    w.answer_gate("merge", "rework", Some("Look again."));
    assert_eq!(w.drive(), Progress::Waiting);
    w.answer_gate("merge", "merge", None);
    assert_eq!(w.drive(), Progress::Done);

    let result = result(&w);
    let first = result
        .find("### `review-full`, round 1\n\nREJECT: the overflow.\n")
        .expect("the first round's REJECT");
    let second = result
        .find("### `review-full`, round 2\n\nAPPROVE: fixed.\n")
        .expect("the second round");
    assert!(first < second, "{result}");
}

// ---- headings inside what the runtime embeds

#[test]
fn headings_in_the_run_input_summaries_and_notes_sit_under_their_section() {
    let mut factory = fixture();
    factory.blueprint.start = profile::Edges::To(profile::Target::Stage("prepare".into()));
    let w = World::with("input-headings", factory, None);
    let review = w.review.clone();
    w.launcher.always("risk", move |_| {
        review.risk(0.8);
        done("risk tagged")
    });
    w.launcher.then("prepare", |_| {
        done("## Prepare: DEMO-7\n\n### 1. Ticket\n\nThe ticket.\n\n```\n# a comment\n```")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    w.answer_gate(
        "merge",
        "rework",
        Some("# Rework\n\n## Overflow\n\nGuard it."),
    );
    assert_eq!(w.drive(), Progress::Waiting);

    let build = &w.launcher.stage("build")[0].input;
    let earlier = section(build, "Earlier stages").expect("the earlier stages");
    assert!(
        earlier.contains(
            "- `prepare`, round 1: ### Prepare: DEMO-7\n\n#### 1. Ticket\n\nThe ticket.\n\n```\n# a comment\n```"
        ),
        "{earlier}"
    );

    let again = &w.launcher.stage("build")[1].input;
    let sent = section(again, "What sent the run here").expect("the gate's notes");
    assert!(
        sent.contains("#### Rework\n\n##### Overflow\n\nGuard it."),
        "{sent}"
    );
    let said = section(again, "A person said").expect("what a person said");
    assert!(said.contains("  ### Rework\n"), "{said}");
    assert!(said.contains("  #### Overflow\n"), "{said}");
    let mut fenced = false;
    for line in again.lines() {
        fenced ^= line.starts_with("```");
        assert!(
            fenced || !line.starts_with("# ") || line.starts_with("# Stage"),
            "a heading above the input's own sections: {line}"
        );
    }
}

#[test]
fn headings_in_the_run_input_sit_under_run_input() {
    let w = World::new("input-run-headings");
    let factory = fixture();
    let store = runtime::create(
        &w.runs,
        &runtime::NewRun {
            id: "run-2",
            factory: &factory,
            factory_ref: "examples/flock-factory",
            input: "## DEMO-7: add up euros\n\n### Examples\n\n1. `12,34`",
            input_file: Some("DEMO-7.md"),
            ticket: Some("DEMO-7"),
            branch: "factory/run-2",
            started_from: None,
            keep: None,
            entry: None,
            isolation: None,
        },
        w.clock.as_ref(),
    )
    .unwrap();
    let state = store.state().unwrap();
    let stage = factory.blueprint.stage("build").unwrap();
    let input = runtime::stage_input(&state, stage, 1, &[]);
    let run_input = section(&input, "Run input").expect("the run input");
    assert!(
        run_input.starts_with("### DEMO-7: add up euros\n\n#### Examples\n\n1. `12,34`"),
        "{run_input}"
    );
}

// ---- flock-factory 7.0.0: a failed check sends the run back to an `x-parallel` stage

/// The fixture with flock-factory 7.0.0's `verify-build`: a failed check goes to `prepare`, so
/// both sides run again.
fn check_to_parallel() -> profile::Factory {
    let mut factory = fixture();
    let verify = factory
        .blueprint
        .stages
        .iter_mut()
        .find(|s| s.name == "verify-build")
        .unwrap();
    verify.check.as_mut().unwrap().on_fail = "prepare".into();
    assert!(factory.blueprint.stage("prepare").unwrap().parallel);
    factory
}

#[test]
fn a_failed_check_with_a_parallel_on_fail_runs_both_sides_again_and_the_join_waits() {
    let w = World::with("parallel-on-fail", check_to_parallel(), None);
    w.deliver(0.8);
    w.commands.then(
        "./gradlew check",
        false,
        "TotalAcceptanceTest > no amounts FAILED\n",
    );
    w.launcher.then("prepare", |_| done("the ticket"));
    w.launcher.then("prepare", |_| {
        done("the ticket; the failed check points at an acceptance test")
    });
    // In round 2 the QA worker crashes once, so the join must wait for its round 3.
    w.launcher
        .then("acceptance-tests", |_| done("tests written"));
    w.launcher.then("acceptance-tests", |_| exit(1));
    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    let order = w.launcher.order();
    let at = |stage: &str, n: usize| {
        order
            .iter()
            .enumerate()
            .filter(|(_, s)| *s == stage)
            .nth(n)
            .map(|(i, _)| i)
            .unwrap_or_else(|| panic!("{stage} ran {n} times: {order:?}"))
    };
    // Round 2 of `prepare` follows the failed check, and both sides follow it.
    assert!(at("verify-build", 0) < at("prepare", 1), "{order:?}");
    assert!(at("prepare", 1) < at("build", 1), "{order:?}");
    assert!(at("prepare", 1) < at("acceptance-tests", 1), "{order:?}");
    // The join waits for the side that ran twice in round 2's attempt.
    assert!(
        at("acceptance-tests", 2) < at("verify-build", 1),
        "{order:?}"
    );
    assert!(at("build", 1) < at("verify-build", 1), "{order:?}");
    assert_eq!(w.launcher.stage("build").len(), 2, "{order:?}");
    assert_eq!(w.launcher.stage("verify-build").len(), 2, "{order:?}");

    assert_eq!(w.round("prepare"), 2);
    assert_eq!(w.round("build"), 2);
    assert_eq!(w.round("acceptance-tests"), 3);
    assert_eq!(w.round("verify-build"), 2);

    let prepare = &w.launcher.stage("prepare")[1].input;
    let sent = section(prepare, "What sent the run here").expect("the failed check");
    assert!(
        sent.contains("A check of `verify-build` failed in round 1: `run: ./gradlew check`"),
        "{sent}"
    );
    assert!(
        sent.contains("TotalAcceptanceTest > no amounts FAILED"),
        "{sent}"
    );
    let failed = "- `verify-build`, round 1: `run: ./gradlew check` failed";
    for (stage, n) in [("build", 1), ("acceptance-tests", 1)] {
        let input = &w.launcher.stage(stage)[n].input;
        let checks = section(input, "Checks so far").expect("the checks");
        assert!(checks.contains(failed), "{stage}: {checks}");
        let earlier = section(input, "Earlier stages").expect("the earlier stages");
        assert!(
            earlier.contains(
                "- `prepare`, round 2: the ticket; the failed check points at an acceptance test"
            ),
            "{stage}: {earlier}"
        );
        assert!(
            section(input, "Working alongside").is_some(),
            "{stage} runs next to the other side"
        );
        // DESIGN §3 rule 3: the same failure output, without `prepare` passing it on.
        let sent = section(input, "What sent the run here").expect("the failed check");
        assert!(
            sent.contains(
                "### A check of `verify-build` failed in round 1: `run: ./gradlew check`"
            ),
            "{stage}: {sent}"
        );
        assert!(
            sent.contains("TotalAcceptanceTest > no amounts FAILED"),
            "{stage}: {sent}"
        );
        assert_eq!(sent.matches("A check of").count(), 1, "once: {sent}");
    }
    // The QA worker's second start in that attempt still has it, next to its own crash.
    let again = &w.launcher.stage("acceptance-tests")[2].input;
    let sent = section(again, "What sent the run here").expect("the causes");
    assert!(
        sent.contains("TotalAcceptanceTest > no amounts FAILED"),
        "{sent}"
    );
    assert!(
        sent.contains("The worker of `acceptance-tests` failed"),
        "{sent}"
    );
    // Once the check has run again, the old output is gone.
    let risk = &w.launcher.stage("risk")[0].input;
    assert!(!risk.contains("TotalAcceptanceTest"), "{risk}");
    assert!(section(risk, "What sent the run here").is_none(), "{risk}");
}

#[test]
fn a_new_failure_of_the_check_replaces_the_old_output() {
    let w = World::with("parallel-on-fail-twice", check_to_parallel(), None);
    w.deliver(0.8);
    w.commands.then("./gradlew check", false, "first failure\n");
    w.commands
        .then("./gradlew check", false, "second failure\n");
    assert_eq!(w.drive(), Progress::Waiting);
    let build = &w.launcher.stage("build")[2].input;
    let sent = section(build, "What sent the run here").expect("the failed check");
    assert!(sent.contains("second failure"), "{sent}");
    assert!(!sent.contains("first failure"), "{sent}");
    assert!(sent.contains("failed in round 2"), "{sent}");
}

#[test]
fn a_parallel_on_fail_past_the_time_for_repairs_escalates_and_one_answer_buys_one_whole_attempt() {
    let w = World::with("parallel-on-fail-limit", check_to_parallel(), None);
    w.deliver(0.8);
    for n in 1..=3 {
        w.commands
            .then("./gradlew check", false, &format!("gradle failure {n}\n"));
    }
    w.launcher.always("build", |request| LaunchResult {
        millis: Some(1_800_000),
        ..done(&format!(
            "Round {}: blocked, the acceptance tests are QA's.",
            request.round
        ))
    });
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.state().status, Status::Escalated);
    for stage in ["prepare", "build", "acceptance-tests", "verify-build"] {
        assert_eq!(w.round(stage), 3, "{stage}");
    }
    let gate = w.only(ItemKind::Escalation);
    assert_eq!(gate.stage.as_deref(), Some("prepare"));
    assert!(
        gate.evidence.contains("gradle failure 3"),
        "{}",
        gate.evidence
    );
    assert!(
        gate.evidence
            .contains("Round 3: blocked, the acceptance tests are QA's."),
        "the attempt's summaries, the builder's too:\n{}",
        gate.evidence
    );

    w.answer(&gate.id, "continue", None);
    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);
    for stage in ["prepare", "build", "acceptance-tests", "verify-build"] {
        assert_eq!(w.round(stage), 4, "{stage}");
    }
}
