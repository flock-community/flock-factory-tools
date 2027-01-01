//! Milestone M3's "Done when": the flock-factory blueprint driven with scripted workers.

mod common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::{INPUT, World, done, exit, fixture, graded_last, output, questions, wait_until};
use runtime::{
    AnswerSource, Answered, Driver, Error, ItemKind, LaunchRequest, LaunchResult, NewRun, Phase,
    Progress, Purpose, Resume, Status,
};
use serde_json::{Value, json};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(ToString::to_string).collect()
}

// ---- happy paths

#[test]
fn define_flow_takes_an_idea_to_an_approved_ticket() {
    let w = World::new("define");
    w.launcher.choose("ticket");

    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.state().status, Status::Waiting);

    // Both start edges are eligible, so the foreman chose, and the code checked the choice.
    let asked = &w.launcher.choices()[0];
    assert_eq!(asked.worker, "foreman");
    assert_eq!(asked.stage, None);
    assert_eq!(
        asked.purpose,
        Purpose::Choice {
            eligible: strings(&["ticket", "prepare"]),
            attempt: 1
        }
    );
    assert!(
        asked
            .input
            .contains("The run starts from an idea or a request.")
    );

    let ticket = &w.launcher.stage("ticket")[0];
    assert_eq!(ticket.worker, "ticket-writer");
    assert_eq!(ticket.round, 1);
    assert_eq!(ticket.worktree, w.store.worktree());
    assert_eq!(ticket.dir, w.store.dir().join("workers/ticket-1"));
    assert!(ticket.input.contains(INPUT));
    assert!(
        ticket
            .input
            .contains("Grill until each behaviour has an example")
    );
    assert_eq!(
        fs::read_to_string(ticket.dir.join("input.md")).unwrap(),
        ticket.input
    );
    let result: Value =
        serde_json::from_str(&fs::read_to_string(ticket.dir.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["structured_output"]["summary"], "ticket done");

    let gate = w.only(ItemKind::Gate);
    assert_eq!(gate.stage.as_deref(), Some("ticket"));
    assert_eq!(gate.gate.as_deref(), Some("approve"));
    assert_eq!(gate.answers, ["approved", "revise"]);
    assert!(gate.prompt.starts_with("Read the tickets"));
    assert!(gate.evidence.contains("ticket done"));

    // Polling again changes nothing.
    let before = w.types();
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.types(), before);

    w.answer(&gate.id, "approved", None);
    assert_eq!(w.drive(), Progress::Done);
    assert_eq!(w.state().status, Status::Done);
    assert_eq!(w.round("ticket"), 1);
    assert!(w.open().is_empty());

    let published = w.publisher.calls();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].run, "run-1");
    assert_eq!(published[0].branch, "factory/run-1");
    assert_eq!(published[0].head, w.workspace.current());

    assert_eq!(w.drive(), Progress::Done);
    assert_eq!(w.publisher.calls().len(), 1, "published once");
}

#[test]
fn deliver_flow_takes_a_ticket_to_the_merge_gate_and_the_end() {
    let w = World::new("deliver");
    w.deliver(0.8);

    assert_eq!(w.drive(), Progress::Waiting);

    let mut order = w.launcher.order();
    order[1..3].sort();
    assert_eq!(
        order,
        [
            "prepare",
            "acceptance-tests",
            "build",
            "verify-build",
            "risk",
            "qa-run",
            "review-full",
            "verify-findings",
            "merge"
        ]
    );
    assert_eq!(
        w.launcher.choices().len(),
        1,
        "only the start needed a choice"
    );

    // One commit per quiet point that changed files (the risk stage changes none), and the
    // review's diff follows the head.
    assert_eq!(w.workspace.commits().len(), 7);
    let view = w.review.view();
    assert_eq!(view["diff"]["base"], "c0");
    assert_eq!(view["diff"]["head"], "c7");
    assert_eq!(view["diff"]["run"], "run-1");
    assert_eq!(view["diff"].get("ticket"), None);
    let diffs = w
        .review
        .events()
        .iter()
        .filter(|e| e["type"] == "diff")
        .count();
    assert_eq!(diffs, 8, "one at the start and one per commit");

    // Later stages get the summaries of the stages before them.
    let merge = &w.launcher.stage("merge")[0];
    for summary in ["prepare done", "build done", "verify-findings done"] {
        assert!(merge.input.contains(summary), "{}", merge.input);
    }

    w.answer_gate("merge", "merge", None);
    assert_eq!(w.drive(), Progress::Done);
    assert_eq!(w.publisher.calls().len(), 1);
    assert_eq!(w.publisher.calls()[0].head, "c7");
    for stage in &w.factory.blueprint.stages {
        let expected = u64::from(!["ticket", "review-light"].contains(&stage.name.as_str()));
        assert_eq!(w.round(&stage.name), expected, "{}", stage.name);
    }
}

// ---- failures

#[test]
fn a_failing_check_sends_the_run_to_on_fail_with_the_output() {
    let w = World::new("check-fails");
    w.deliver(0.8);
    let long: String = (1..=250).map(|n| format!("line {n}\n")).collect();
    w.commands.then("./gradlew check", false, &long);

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    let build = w.launcher.stage("build");
    assert_eq!(build.len(), 2);
    assert_eq!(build[1].round, 2);
    let input = &build[1].input;
    assert!(input.contains("./gradlew check"), "{input}");
    assert!(input.contains("verify-build"));
    assert!(input.contains("line 250\n"));
    assert!(input.contains("line 51\n"));
    assert!(!input.contains("line 50\n"), "only the last 200 lines");

    assert_eq!(w.round("build"), 2);
    assert_eq!(w.round("verify-build"), 2);
    assert_eq!(w.round("acceptance-tests"), 1);

    let log = fs::read_to_string(w.store.dir().join("checks/verify-build-1.log")).unwrap();
    assert!(log.contains("./gradlew check") && log.contains("line 1\n"));
    assert!(w.store.dir().join("checks/verify-build-2.log").exists());

    let calls = w.commands.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].command, "./gradlew check");
    assert_eq!(calls[0].timeout, Some(1800));
    assert_eq!(calls[0].worktree, w.store.worktree());

    let failed = w.of("stage-failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["stage"], "verify-build");
    assert_eq!(failed[0]["to"], "build");
    let report = runtime::status(&w.store).unwrap();
    assert_eq!(report.failed_checks.len(), 1);
    assert_eq!(
        report.failed_checks[0].stage.as_deref(),
        Some("verify-build")
    );
}

#[test]
fn an_open_blocking_thread_sends_the_run_back_with_the_thread() {
    let w = World::new("blocking");
    w.deliver(0.8);
    let review = w.review.clone();
    w.launcher.then("qa-run", move |_| {
        review.blocking("bug-1", "qa", "The price is negative for an unknown store.");
        done("found a bug")
    });
    let review = w.review.clone();
    w.launcher.then("qa-run", move |_| {
        review.resolve("bug-1", "qa");
        done("the bug is gone")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    let build = w.launcher.stage("build");
    assert_eq!(build.len(), 2);
    assert!(build[1].input.contains("bug-1"), "{}", build[1].input);
    assert!(
        build[1]
            .input
            .contains("The price is negative for an unknown store.")
    );
    assert_eq!(w.round("qa-run"), 2);
    assert_eq!(runtime::open_threads(w.review.as_ref()).unwrap().len(), 0);
}

/// The fixture with `qa-run` checking only `check`: a reviewer's blocking thread is open when
/// QA's check runs, before the reviewer's next turn.
fn qa_checks(name: &str, check: profile::Check, own: bool) -> World {
    let mut factory = fixture();
    let qa = factory
        .blueprint
        .stages
        .iter_mut()
        .find(|stage| stage.name == "qa-run")
        .unwrap();
    qa.check.as_mut().unwrap().checks = vec![check];
    let w = World::with(name, factory, None);
    w.deliver(0.8);
    let review = w.review.clone();
    w.launcher.then("qa-run", move |_| {
        review.blocking("rev-1", "reviewer", "The cache is never invalidated.");
        if own {
            review.blocking("bug-1", "qa", "The price is negative.");
        }
        done("qa ran")
    });
    let review = w.review.clone();
    w.launcher.then("review-full", move |_| {
        review.resolve("rev-1", "reviewer");
        done("the cache is fine after all")
    });
    w
}

#[test]
fn no_own_open_blocking_counts_only_the_stage_workers_threads() {
    let w = qa_checks("own-blocking", profile::Check::NoOwnOpenBlocking, false);
    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);
    assert_eq!(w.round("qa-run"), 1);
    assert_eq!(w.launcher.stage("build").len(), 1);
    let checks = w.of("checks-evaluated");
    let qa = checks.iter().find(|e| e["stage"] == "qa-run").unwrap();
    assert_eq!(qa["results"][0]["check"], "orf: no-own-open-blocking");
    assert_eq!(qa["results"][0]["passed"], true);

    let w = qa_checks("own-blocking-own", profile::Check::NoOwnOpenBlocking, true);
    w.drive();
    let failed = w.of("stage-failed");
    assert_eq!(failed[0]["stage"], "qa-run");
    let detail = failed[0]["causes"][0]["detail"].as_str().unwrap();
    assert!(
        detail.contains("bug-1") && !detail.contains("rev-1"),
        "{detail}"
    );
}

#[test]
fn no_open_blocking_counts_another_workers_thread() {
    let w = qa_checks("all-blocking", profile::Check::NoOpenBlocking, false);
    w.drive();
    let failed = w.of("stage-failed");
    assert_eq!(failed[0]["stage"], "qa-run");
    assert_eq!(failed[0]["to"], "build");
    assert!(
        failed[0]["causes"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("rev-1")
    );
}

#[test]
fn every_kind_of_worker_failure_starts_the_stage_again() {
    let kinds: Vec<(&str, LaunchResult, &str)> = vec![
        ("exit-code", exit(1), "exit code 1"),
        (
            "is-error",
            LaunchResult {
                is_error: true,
                ..done("looks fine")
            },
            "is_error",
        ),
        (
            "no-output",
            LaunchResult {
                structured_output: None,
                ..done("")
            },
            "no structured output",
        ),
        ("not-an-object", output(json!("done")), "malformed"),
        (
            "unknown-status",
            output(json!({ "status": "finished", "summary": "x" })),
            "malformed",
        ),
        (
            "no-summary",
            output(json!({ "status": "done" })),
            "malformed",
        ),
        (
            "no-questions",
            output(json!({ "status": "questions", "questions": [] })),
            "malformed",
        ),
        (
            "no-question-text",
            output(json!({ "status": "questions", "questions": [{ "suggested": "x" }] })),
            "malformed",
        ),
        (
            // Stopped by the runtime for running too long: failed, even with SIGTERM's code.
            "timed-out",
            LaunchResult {
                timed_out: true,
                ..exit(143)
            },
            "timed out",
        ),
        (
            "questions",
            questions(&["Which store?"]),
            "without x-questions",
        ),
    ];
    // `verify-build` has `onFail: build`, which is for its checks: none of these goes there.
    for (name, result, reason) in kinds {
        let w = World::new(&format!("worker-fails-{name}"));
        w.deliver(0.8);
        w.launcher.then("verify-build", move |_| result.clone());

        assert_eq!(w.drive(), Progress::Waiting, "{name}");
        w.only(ItemKind::Gate);

        let verify = w.launcher.stage("verify-build");
        assert_eq!(verify.len(), 2, "{name}");
        assert_eq!(verify[1].round, 2, "{name}: a failure counts as a round");
        assert!(
            verify[1].input.contains(reason),
            "{name}: {}",
            verify[1].input
        );
        let failed = w.of("stage-failed");
        assert_eq!(failed.len(), 1, "{name}");
        assert_eq!(failed[0]["stage"], "verify-build");
        assert_eq!(failed[0]["to"], "verify-build");
        assert_eq!(failed[0]["causes"][0]["kind"], "worker-failed");
        assert_eq!(w.round("build"), 1, "{name}");
        assert_eq!(
            w.commands.calls().len(),
            1,
            "{name}: no check ran for the failure"
        );
    }
}

#[test]
fn a_failed_worker_starts_its_own_stage_again_and_not_on_fail() {
    // The crash is not the builder's work: `build` is not started for it, and the stage that
    // crashed gets its own failure as input.
    let w = World::new("worker-fails-own-stage");
    w.deliver(0.8);
    w.launcher.then("verify-build", |_| exit(2));

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    let mut order = w.launcher.order();
    order[1..3].sort();
    assert_eq!(
        order[..6],
        [
            "prepare",
            "acceptance-tests",
            "build",
            "verify-build",
            "verify-build",
            "risk"
        ]
    );
    let again = &w.launcher.stage("verify-build")[1];
    assert!(again.input.contains("`verify-build`"), "{}", again.input);
    assert!(again.input.contains("exit code 2"), "{}", again.input);
    assert_eq!((w.round("build"), w.round("verify-build")), (1, 2));
}

#[test]
fn a_worker_that_keeps_failing_reaches_its_own_round_limit() {
    let w = World::new("worker-fails-limit");
    w.deliver(0.8);
    for _ in 0..3 {
        w.launcher.then("verify-build", |_| exit(2));
    }

    assert_eq!(w.drive(), Progress::Waiting);

    let gate = w.only(ItemKind::Escalation);
    assert_eq!(gate.stage.as_deref(), Some("verify-build"));
    assert!(gate.evidence.contains("exit code 2"), "{}", gate.evidence);
    assert_eq!(w.round("verify-build"), 3);
    assert_eq!(w.round("build"), 1);
    assert!(w.commands.calls().is_empty());
}

// ---- interrupted

#[test]
fn an_interrupted_worker_is_resumed_in_the_same_round() {
    let w = World::new("interrupted");
    w.deliver(0.8);
    w.launcher.then("build", |_| exit(143));

    assert_eq!(w.drive(), Progress::Interrupted);
    let state = w.state();
    assert_eq!(state.status, Status::Running);
    assert_eq!(state.stages["build"].phase, Phase::Stopped);
    assert_eq!(state.stages["acceptance-tests"].phase, Phase::Stopped);
    assert_eq!(
        w.workspace.commit_calls(),
        1,
        "nothing committed after prepare"
    );
    assert!(w.of("stage-failed").is_empty());
    assert_eq!(
        w.of("interrupted")[0]["stages"],
        json!(["build", "acceptance-tests"])
    );
    assert!(!w.store.dir().join("lock").exists());

    // Only `resume` starts the stages again.
    assert_eq!(w.drive(), Progress::Interrupted);
    assert_eq!(w.launcher.order().len(), 3);
    assert_eq!(w.workspace.restores(), 0);

    let recorded = w.state().head.unwrap();
    assert_eq!(w.resume(), Progress::Waiting);
    w.only(ItemKind::Gate);
    assert_eq!(
        w.workspace.resets(),
        [recorded],
        "back at the recorded head"
    );
    for stage in ["build", "acceptance-tests"] {
        let calls = w.launcher.stage(stage);
        assert_eq!(calls.len(), 2, "{stage}");
        assert_eq!(calls[0].round, 1);
        assert_eq!(calls[1].round, 1, "{stage}: the same round");
        assert_eq!(calls[1].dir, calls[0].dir);
        assert_eq!(calls[1].input, calls[0].input);
        assert_ne!(calls[1].session, calls[0].session, "a fresh session");
        assert_eq!(w.round(stage), 1);
    }
    assert_eq!(w.round("verify-build"), 1);
    let restarts: Vec<_> = w
        .of("stage-started")
        .into_iter()
        .filter(|e| e["mode"] == "restart")
        .collect();
    assert_eq!(restarts.len(), 2);
}

// ---- risk routing

#[test]
fn low_risk_follows_the_light_review_without_asking() {
    // The condition holds, so it decides. An unscripted choice would panic. The grading stage
    // carries the edge, as a factory must be built now that a grade counts for one head only.
    let w = World::with("low-risk", graded_last(), None);
    w.deliver(0.29);

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    assert_eq!(w.launcher.choices().len(), 1, "only the start");
    let order = w.launcher.order();
    assert!(order.contains(&"review-light".to_string()));
    assert!(!order.contains(&"review-full".to_string()));
    assert!(!order.contains(&"verify-findings".to_string()));
}

#[test]
fn a_commit_between_the_grade_and_a_tag_below_edge_makes_the_condition_fail() {
    // The fixture as it was: `risk` grades, then `qa-run` changes files and carries the edge.
    // The grade is of the head before `qa-run`'s commit, so it no longer counts and the run
    // takes the edge without a condition: the full review, the safe default.
    let w = World::new("stale-grade");
    w.deliver(0.1);

    assert_eq!(w.drive(), Progress::Waiting);

    assert_eq!(w.launcher.choices().len(), 1, "only the start");
    let order = w.launcher.order();
    assert!(order.contains(&"review-full".to_string()), "{order:?}");
    assert!(!order.contains(&"review-light".to_string()), "{order:?}");
    let view = w.review.view();
    assert_ne!(
        view["tags"][0]["head"], view["diff"]["head"],
        "the grade is stale"
    );
    let routed: Vec<_> = w
        .of("checks-evaluated")
        .into_iter()
        .filter(|e| e["stage"] == "qa-run" && e["purpose"] == "edges")
        .collect();
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0]["results"][0]["passed"], false, "{routed:?}");
}

/// [`graded_last`] with flock-factory 8.0.0's end: after `verify-findings`, `hasTag: risk`
/// goes to `merge` while the grades are of the current head, otherwise `regrade` (the `risk`
/// worker) grades again first. `merge` changes no files, so the pull request is of the head
/// the grades were given to.
fn regrading(name: &str) -> World {
    let mut factory = graded_last();
    let stages = &mut factory.blueprint.stages;
    let mut regrade = stages.iter().find(|s| s.name == "risk").unwrap().clone();
    regrade.name = "regrade".into();
    regrade.check = None;
    regrade.to = profile::Edges::To(profile::Target::Stage("merge".into()));
    let verify = stages
        .iter_mut()
        .find(|s| s.name == "verify-findings")
        .unwrap();
    verify.to = profile::Edges::When(vec![
        profile::Edge {
            target: profile::Target::Stage("merge".into()),
            when: "The grades are still those of this version of the change.".into(),
            x_when: Some(profile::When::Check(profile::Check::HasTag {
                id: "risk".into(),
            })),
        },
        profile::Edge {
            target: profile::Target::Stage("regrade".into()),
            when: "Otherwise.".into(),
            x_when: None,
        },
    ]);
    stages.push(regrade);
    let w = World::with(name, factory, None);
    w.deliver(0.8);
    let review = w.review.clone();
    w.launcher.always("risk", move |_| {
        review.risk(0.8);
        review.grade("g-1", 0.8);
        done("risk tagged")
    });
    let review = w.review.clone();
    w.launcher.always("regrade", move |_| {
        review.risk(0.8);
        review.grade("g-2", 0.8);
        done("graded again")
    });
    w.launcher.changes_nothing("merge");
    w
}

fn grades_in_the_pull_request(w: &World) -> String {
    w.answer_gate("merge", "merge", None);
    assert_eq!(w.drive(), Progress::Done);
    let body = w.publisher.calls()[0].body.clone();
    body.lines()
        .find(|l| l.starts_with("- Grades: "))
        .unwrap_or_else(|| panic!("{body}"))
        .to_string()
}

#[test]
fn has_tag_as_an_edge_holds_while_the_grades_are_of_the_current_head() {
    let w = regrading("grades-current");
    // Neither the review nor the verifier changes the code.
    w.launcher.changes_nothing("review-full");
    w.launcher.changes_nothing("verify-findings");

    assert_eq!(w.drive(), Progress::Waiting);

    let order = w.launcher.order();
    assert!(!order.contains(&"regrade".to_string()), "{order:?}");
    assert_eq!(order.last().map(String::as_str), Some("merge"));
    assert_eq!(grades_in_the_pull_request(&w), "- Grades: 1");
}

#[test]
fn has_tag_as_an_edge_fails_after_a_later_commit_and_a_regrade_counts_again() {
    let w = regrading("grades-stale");

    assert_eq!(w.drive(), Progress::Waiting);

    // `verify-findings` changed files after `risk` graded: the grades are of an earlier head.
    let order = w.launcher.order();
    let at = |stage: &str| order.iter().position(|s| s == stage).unwrap();
    assert!(at("verify-findings") < at("regrade"), "{order:?}");
    assert!(at("regrade") < at("merge"), "{order:?}");
    assert_eq!(w.launcher.choices().len(), 1, "only the start");
    // `g-1` is stale, `regrade`'s `g-2` is of the head the pull request is opened on.
    assert_eq!(grades_in_the_pull_request(&w), "- Grades: 1");
}

/// The fixture with a second edge without a condition out of `qa-run`: for a change that is
/// not low risk, nothing decides between the two reviews and the foreman chooses.
fn two_reviews(name: &str) -> World {
    let mut factory = fixture();
    let qa = factory
        .blueprint
        .stages
        .iter_mut()
        .find(|stage| stage.name == "qa-run")
        .unwrap();
    let profile::Edges::When(edges) = &mut qa.to else {
        panic!("`qa-run` has a list of edges");
    };
    edges.push(profile::Edge {
        target: profile::Target::Stage("review-light".into()),
        when: "The change is small.".into(),
        x_when: None,
    });
    let w = World::with(name, factory, None);
    w.deliver(0.8);
    w
}

#[test]
fn the_foreman_chooses_between_edges_without_a_condition() {
    let w = two_reviews("two-reviews");
    w.launcher.choose("review-light");

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    let asked = &w.launcher.choices()[1];
    assert_eq!(asked.stage.as_deref(), Some("qa-run"));
    assert_eq!(
        asked.purpose,
        Purpose::Choice {
            eligible: strings(&["review-full", "review-light"]),
            attempt: 1
        }
    );
    assert!(asked.input.contains("- `review-full`: Otherwise."));
    assert!(
        asked
            .input
            .contains("- `review-light`: The change is small."),
        "{}",
        asked.input
    );
    assert!(
        !asked
            .input
            .contains("Low risk: the light review is enough.")
    );
    assert_eq!(asked.dir, w.store.dir().join("workers/qa-run-1/choice-1"));
    let order = w.launcher.order();
    assert!(order.contains(&"review-light".to_string()));
    assert!(!order.contains(&"review-full".to_string()));
}

#[test]
fn high_risk_follows_the_full_review_without_asking() {
    // 0.3 is not below 0.3. An unscripted choice would panic.
    let w = World::new("high-risk");
    w.deliver(0.3);

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    assert_eq!(w.launcher.choices().len(), 1, "only the start");
    let order = w.launcher.order();
    assert!(order.contains(&"review-full".to_string()));
    assert!(!order.contains(&"review-light".to_string()));
    let evaluated: Vec<_> = w
        .of("checks-evaluated")
        .into_iter()
        .filter(|e| e["purpose"] == "edges")
        .collect();
    assert_eq!(evaluated.len(), 1);
    assert_eq!(evaluated[0]["results"][0]["passed"], false);
}

#[test]
fn no_risk_tag_follows_the_full_review_without_asking() {
    // The risk worker ends well but tags nothing: nothing says the change is low risk, so the
    // light review is not eligible. An unscripted choice would panic.
    let w = World::new("no-risk-tag");
    w.launcher.choose("prepare");

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    assert_eq!(w.review.view()["diff"].get("tags"), None);
    assert_eq!(w.launcher.choices().len(), 1, "only the start");
    let order = w.launcher.order();
    assert!(order.contains(&"review-full".to_string()));
    assert!(!order.contains(&"review-light".to_string()));
    let evaluated: Vec<_> = w
        .of("checks-evaluated")
        .into_iter()
        .filter(|e| e["purpose"] == "edges")
        .collect();
    assert_eq!(evaluated.len(), 1);
    assert_eq!(evaluated[0]["results"][0]["passed"], false);
    assert_eq!(
        evaluated[0]["results"][0]["detail"],
        "- risk has no value of this head on the diff or an annotation, nor on an open thread"
    );
}

#[test]
fn a_refused_choice_is_asked_again() {
    let w = two_reviews("refused-choice");
    w.launcher.choose("merge");
    w.launcher.choose("review-full");

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    let choices = w.launcher.choices();
    assert_eq!(choices.len(), 3);
    assert_eq!(
        choices[2].purpose,
        Purpose::Choice {
            eligible: strings(&["review-full", "review-light"]),
            attempt: 2
        }
    );
    assert!(choices[2].input.contains("`merge`"), "{}", choices[2].input);
    assert_eq!(
        choices[1].dir,
        w.store.dir().join("workers/qa-run-1/choice-1")
    );
    assert_eq!(
        choices[2].dir,
        w.store.dir().join("workers/qa-run-1/choice-2")
    );
    assert!(choices[1].dir.join("result.json").exists());
    let exits = w.of("choice-exited");
    assert_eq!(exits[1]["accepted"], false);
    assert_eq!(exits[1]["choice"], "merge");
    assert_eq!(exits[2]["accepted"], true);
    assert_eq!(w.round("merge"), 1);
    assert_eq!(w.round("review-full"), 1);
    assert_eq!(w.round("qa-run"), 1);
}

#[test]
fn three_bad_choices_open_the_escalation_gate() {
    let w = two_reviews("bad-choices");
    w.launcher.choose("merge");
    w.launcher.choose_with(|_| exit(1));
    w.launcher
        .choose_with(|_| output(json!({ "stage": "review-light" })));

    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.state().status, Status::Escalated);
    assert_eq!(w.launcher.choices().len(), 4, "three attempts, no fourth");
    let gate = w.only(ItemKind::Escalation);
    assert_eq!(gate.stage.as_deref(), Some("qa-run"));
    assert_eq!(gate.answers, ["continue", "rework", "stop"]);
    assert!(w.launcher.stage("review-light").is_empty());
    assert!(w.launcher.stage("review-full").is_empty());

    // `continue` gives the stage one more round, and the choice is asked afresh.
    w.answer(&gate.id, "continue", None);
    w.launcher.choose("review-light");
    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);
    assert_eq!(w.round("qa-run"), 2);
    assert_eq!(w.round("review-light"), 1);
}

// ---- parallel and join

#[test]
fn build_and_acceptance_tests_run_together_and_the_join_starts_once() {
    let w = World::new("parallel");
    w.deliver(0.8);
    let peak = w.launcher.peak();
    let acceptance_ended = Arc::new(AtomicBool::new(false));
    let (both, ended) = (peak.clone(), acceptance_ended.clone());
    w.launcher.then("build", move |_| {
        wait_until("both workers run", || both.load(Ordering::SeqCst) == 2);
        wait_until("acceptance-tests has ended", || {
            ended.load(Ordering::SeqCst)
        });
        std::thread::sleep(Duration::from_millis(100));
        done("built")
    });
    w.launcher.then("acceptance-tests", move |_| {
        wait_until("both workers run", || peak.load(Ordering::SeqCst) == 2);
        acceptance_ended.store(true, Ordering::SeqCst);
        done("tests written")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    assert_eq!(w.launcher.most(), 2);
    let (build, tests) = (
        &w.launcher.stage("build")[0],
        &w.launcher.stage("acceptance-tests")[0],
    );
    assert_eq!(build.worktree, tests.worktree);
    assert_ne!(build.session, tests.session);
    assert_eq!(w.launcher.stage("verify-build").len(), 1);
    assert_eq!(w.round("verify-build"), 1);

    // One commit for both, then each ended stage in the order they ended.
    let types = w.types();
    let at = types
        .iter()
        .position(|t| t == "worker-exited")
        .expect("prepare exits")
        + 1;
    let quiet = types[at..]
        .iter()
        .position(|t| t == "worker-exited")
        .unwrap()
        + at;
    assert_eq!(
        types[quiet..quiet + 6],
        [
            "worker-exited",
            "worker-exited",
            "committed",
            "edges-followed",
            "edges-followed",
            "stage-started"
        ]
    );
    let events = w.events();
    assert_eq!(events[quiet]["stage"], "acceptance-tests");
    assert_eq!(events[quiet + 1]["stage"], "build");
    assert_eq!(events[quiet + 3]["stage"], "acceptance-tests");
    assert_eq!(events[quiet + 4]["stage"], "build");
    assert_eq!(events[quiet + 5]["stage"], "verify-build");
    let (message, head) = &w.workspace.commits()[1];
    assert!(message.contains("build") && message.contains("acceptance-tests"));
    assert_eq!(head, "c2");
    assert_eq!(events[quiet + 2]["head"], "c2");
}

#[test]
fn the_join_waits_for_a_branch_that_fails_and_runs_again() {
    let w = World::new("join-rerun");
    w.deliver(0.8);
    w.launcher.then("acceptance-tests", |_| exit(1));

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    let mut order = w.launcher.order();
    order[1..3].sort();
    assert_eq!(
        order[..5],
        [
            "prepare",
            "acceptance-tests",
            "build",
            "acceptance-tests",
            "verify-build"
        ]
    );
    assert_eq!(w.round("acceptance-tests"), 2);
    assert_eq!(w.round("build"), 1);
    assert_eq!(w.round("verify-build"), 1);
}

// ---- what every input holds

fn section<'a>(input: &'a str, title: &str) -> Option<&'a str> {
    let (_, rest) = input.split_once(&format!("\n## {title}\n\n"))?;
    Some(rest.split("\n## ").next().unwrap_or(rest))
}

#[test]
fn every_later_input_lists_the_checks_that_ran_and_what_a_person_said() {
    let (w, gate) = exhausted("inputs-said");
    w.answer(
        &gate,
        "rework",
        Some("Mock the store repository.\nAnd keep the cache."),
    );
    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    let qa = w.launcher.stage("qa-run").pop().unwrap();
    let checks = section(&qa.input, "Checks so far").expect("the checks");
    assert!(
        checks.contains("- `verify-build`, round 3: `run: ./gradlew check` passed"),
        "{checks}"
    );
    assert!(
        !checks.contains("round 2"),
        "only the last result: {checks}"
    );
    let said = section(&qa.input, "A person said").expect("what a person said");
    assert!(said.contains("rework"), "{said}");
    assert!(
        said.contains("Mock the store repository.\n  And keep the cache."),
        "the notes in full: {said}"
    );
    let first = &w.launcher.stage("build")[0];
    assert!(section(&first.input, "A person said").is_none());
    assert!(
        section(&first.input, "Checks so far")
            .unwrap()
            .contains("No check has run yet.")
    );

    let merge = w.launcher.stage("merge").pop().unwrap();
    let checks = section(&merge.input, "Checks so far").unwrap();
    assert!(
        checks.contains("`qa-run`, round 1: `orf: no-open-blocking` passed"),
        "{checks}"
    );
    // An edge condition chose a route; it is no check (DESIGN §3 rule 11).
    assert!(!checks.contains("tag-below"), "{checks}");
    let routes = section(&merge.input, "Routes").unwrap();
    assert!(
        routes
            .contains("`qa-run`, round 1: `orf: tag-below risk 0.3` did not hold → `review-full`"),
        "{routes}"
    );
}

#[test]
fn a_worker_without_a_shell_is_told_nothing_of_one() {
    let w = World::new("no-shell");
    w.deliver(0.8);
    w.launcher.without_shell("risk");
    assert_eq!(w.drive(), Progress::Waiting);

    let risk = &w.launcher.stage("risk")[0].input;
    assert!(!risk.contains("## The shell"), "{risk}");
    assert!(!risk.contains("## The change so far"), "{risk}");
    assert!(!risk.contains("git diff"), "{risk}");
    let qa = &w.launcher.stage("qa-run")[0].input;
    let shell = section(qa, "The shell").expect("the shell");
    assert!(
        shell.contains(
            "- Read a file or part of it with the Read tool and search with the Grep tool: \
             `cat`, `sed`, `awk`, `head`, `tail` and `grep` in the shell are denied unless your \
             rules allow them."
        ),
        "{shell}"
    );
    assert!(
        shell
            .contains("Delete a file you may write with `factory work rm <path>`; `rm` is denied."),
        "{shell}"
    );
    assert!(
        section(qa, "The change so far")
            .unwrap()
            .contains("git diff")
    );
}

#[test]
fn stages_started_together_are_told_they_share_the_worktree() {
    let w = World::new("alongside");
    w.deliver(0.8);
    assert_eq!(w.drive(), Progress::Waiting);
    let build = &w.launcher.stage("build")[0].input;
    assert!(
        build.contains(
            "You run alongside `acceptance-tests` in the same worktree: files they write may \
             appear or change while you work. Leave them alone."
        ),
        "{build}"
    );
    let tests = &w.launcher.stage("acceptance-tests")[0].input;
    assert!(
        tests.contains("You run alongside `build` in the same worktree"),
        "{tests}"
    );
    let risk = &w.launcher.stage("risk")[0].input;
    assert!(!risk.contains("You run alongside"), "{risk}");
}

// ---- round limit

/// Building goes on until its command passes: that is no rework, so the review behind it still
/// has every round of `build`.
#[test]
fn a_failed_command_costs_no_round() {
    let w = World::new("free");
    w.deliver(0.8);
    w.commands.then("./gradlew check", false, "failure 1\n");
    w.commands.then("./gradlew check", false, "failure 2\n");
    let review = w.review.clone();
    w.launcher.then("verify-findings", move |_| {
        review.blocking("neg-1", "verifier", "The price can be negative.");
        done("rejected")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Escalation);
    assert!(gate.evidence.contains("neg-1"), "{}", gate.evidence);
    assert_eq!(
        w.launcher.stage("build").len(),
        5,
        "two repairs, three rounds"
    );
    assert_eq!(w.state().granted, 2);
    assert!(
        gate.prompt
            .contains("solution is too complex or doesn't fit"),
        "{}",
        gate.prompt
    );
}

/// Three rounds of findings say something about the ticket: whoever thinks it through again gets
/// all of them, not only the last.
#[test]
fn a_ticket_that_reviews_keep_sending_back_is_thought_through_again() {
    let mut w = World::with("rethink", fixture(), Some("P-1"));
    w.factory.tickets = Some(profile::Tickets {
        files: "docs/tickets/*.md".into(),
        max_examples: 8,
    });
    w.deliver(0.8);
    for n in 1..=3 {
        let review = w.review.clone();
        w.launcher.then("qa-run", move |_| {
            // What an earlier round found is repaired, and something else is wrong.
            if n > 1 {
                let id = format!("f-{}", n - 1);
                review.write(
                    "qa",
                    json!({ "type": "status", "comment": id, "status": "resolved" }),
                );
            }
            review.blocking(&format!("f-{n}"), "qa", &format!("Finding {n}."));
            done("rejected")
        });
    }
    // Nobody is asked for one more round of the same.
    assert_eq!(w.drive(), Progress::Failed);
    assert_eq!(w.of("item-opened").len(), 0);
    assert_eq!(w.launcher.stage("build").len(), 3);
    let state = w.state();
    let why = state.failure.expect("why");
    assert!(why.contains("after round 3 of `build`"), "{why}");
    let wrong = state.rethink.expect("what went wrong");
    for part in ["failed in round 1", "f-1", "f-2", "f-3"] {
        assert!(wrong.contains(part), "{part}: {wrong}");
    }
}

/// A build that can't be repaired says the same of the ticket.
#[test]
fn a_ticket_whose_build_is_never_repaired_is_thought_through_again() {
    let mut w = World::with("rethink-build", fixture(), Some("P-1"));
    w.factory.tickets = Some(profile::Tickets {
        files: "docs/tickets/*.md".into(),
        max_examples: 8,
    });
    w.deliver(0.8);
    w.commands.then("./gradlew check", false, "failure 1\n");
    w.commands.then("./gradlew check", false, "failure 2\n");
    w.launcher.then("build", |_| done("built"));
    w.launcher.then("build", |_| LaunchResult {
        millis: Some(3_600_000),
        ..done("repaired")
    });
    assert_eq!(w.drive(), Progress::Failed);
    assert_eq!(w.of("item-opened").len(), 0);
    let wrong = w.state().rethink.expect("what went wrong");
    assert!(wrong.contains("failure 2"), "{wrong}");
}

/// A run may have asked before reviews ended one by themselves: `stop` then says the same, and
/// the person's note goes along.
#[test]
fn a_person_who_stops_such_a_run_has_the_ticket_thought_through_again() {
    let mut w = World::with("rethink-asked", fixture(), Some("P-1"));
    w.deliver(0.8);
    let review = w.review.clone();
    w.launcher.then("qa-run", move |_| {
        review.blocking("f-1", "qa", "Finding 1.");
        done("rejected")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Escalation);
    w.factory.tickets = Some(profile::Tickets {
        files: "docs/tickets/*.md".into(),
        max_examples: 8,
    });
    w.answer(&gate.id, "stop", Some("Do it without a cache."));
    assert_eq!(w.drive(), Progress::Failed);
    let wrong = w.state().rethink.expect("what went wrong");
    for part in ["f-1", "Do it without a cache."] {
        assert!(wrong.contains(part), "{part}: {wrong}");
    }
}

/// `./gradlew check` fails on a commit and again on the same one.
fn held(name: &str) -> World {
    hold(World::new(name))
}

fn hold(w: World) -> World {
    w.deliver(0.8);
    w.commands.then("./gradlew check", false, "EPERM\n");
    w.commands.then("./gradlew check", false, "EPERM\n");
    w.launcher.then("build", |_| done("built"));
    let workspace = w.workspace.clone();
    w.launcher.then("build", move |_| {
        workspace.freeze();
        done("nothing to repair")
    });
    assert_eq!(w.drive(), Progress::Interrupted);
    assert_eq!(w.of("stage-failed").len(), 1);
    assert_eq!(w.of("checks-held").len(), 1);
    w
}

/// The cause is on the machine, so no worker is started for it, and it costs no round.
#[test]
fn a_command_that_fails_again_on_an_unchanged_commit_waits_and_costs_no_round() {
    let w = held("held");
    let state = w.state();
    assert!(state.interrupted());
    let why = state.unserved.unwrap();
    assert!(why.contains("`./gradlew check` failed again"), "{why}");
    // Only `resume` goes on.
    assert_eq!(w.drive(), Progress::Interrupted);
    assert_eq!(w.commands.calls().len(), 2);

    // The machine is repaired: the check alone runs again.
    assert_eq!(w.resume(), Progress::Waiting);
    w.only(ItemKind::Gate);
    assert_eq!(w.commands.calls().len(), 3);
    assert_eq!(w.launcher.stage("build").len(), 2);
    let state = w.state();
    assert_eq!((state.held, state.unserved), (None, None));
    assert_eq!(state.granted, 1, "the round between is given back");
}

#[test]
fn a_command_that_goes_on_failing_ends_with_a_person() {
    let w = held("held-on");
    for _ in 0..20 {
        w.commands.then("./gradlew check", false, "EPERM\n");
    }
    assert_eq!(w.resume(), Progress::Interrupted);
    assert_eq!(w.resume(), Progress::Interrupted);
    assert_eq!(w.launcher.stage("build").len(), 2);
    assert_eq!(w.resume(), Progress::Waiting);
    let gate = w.only(ItemKind::Escalation);
    assert!(gate.evidence.contains("EPERM"), "{}", gate.evidence);
    assert!(
        gate.prompt.contains("the cause on this machine"),
        "{}",
        gate.prompt
    );
    assert_eq!(w.state().granted, 1, "once per commit");
    assert_eq!(w.launcher.stage("build").len(), 2, "no worker for nothing");
}

/// A person who stops it knows what to do next; the queue has only the ticket to go back to.
#[test]
fn a_run_that_the_queue_stops_has_its_ticket_thought_through_again() {
    for (name, source) in [
        ("held-queue", AnswerSource::Queue),
        ("held-person", AnswerSource::Terminal),
    ] {
        let mut w = hold(World::with(name, fixture(), Some("P-1")));
        w.factory.tickets = Some(profile::Tickets {
            files: "docs/tickets/*.md".into(),
            max_examples: 8,
        });
        for _ in 0..3 {
            w.commands.then("./gradlew check", false, "EPERM\n");
            w.resume();
        }
        let gate = w.only(ItemKind::Escalation);
        runtime::answer(&w.store, &gate.id, "stop", None, &source).unwrap();
        assert_eq!(w.drive(), Progress::Failed);
        let wrong = w.state().rethink;
        match source {
            AnswerSource::Queue => assert!(wrong.unwrap().contains("EPERM")),
            _ => assert_eq!(wrong, None),
        }
    }
}

/// `./gradlew check` goes on failing, and repairing it takes longer than a worker may.
fn exhausted(name: &str) -> (World, String) {
    let w = World::new(name);
    w.deliver(0.8);
    for n in 1..=2 {
        w.commands
            .then("./gradlew check", false, &format!("failure {n}\n"));
    }
    w.launcher.then("build", |_| done("built"));
    w.launcher.then("build", |_| LaunchResult {
        millis: Some(3_600_000),
        ..done("repaired")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.state().status, Status::Escalated);
    assert_eq!(w.round("build"), 2);
    assert_eq!(w.round("verify-build"), 2);
    let gate = w.only(ItemKind::Escalation);
    assert_eq!(gate.stage.as_deref(), Some("build"));
    assert_eq!(gate.answers, ["continue", "rework", "stop"]);
    assert!(gate.evidence.contains("failure 2"), "{}", gate.evidence);
    (w, gate.id)
}

#[test]
fn past_the_time_for_repairs_continue_allows_one_more_start() {
    let (w, gate) = exhausted("limit-continue");
    w.answer(&gate, "continue", Some("not passed on"));

    // The third build runs, and so does the third `verify-build`: the answer is for the
    // whole run. Its check passes now, so the run goes on to the merge gate.
    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);
    let build = w.launcher.stage("build");
    assert_eq!(build.len(), 3);
    assert_eq!(build[2].round, 3);
    assert!(build[2].input.contains("failure 2"));
    // Only `rework` sends its note as what sent the run here; every answer is in what a
    // person said.
    let (sent, said) = build[2].input.split_once("## A person said").unwrap();
    assert!(!sent.contains("not passed on"));
    assert!(said.contains("not passed on"), "{said}");
    assert_eq!(w.round("verify-build"), 3);
    assert_eq!(w.state().granted, 2);
}

#[test]
fn one_continue_gives_repairing_its_whole_time_again() {
    let (w, gate) = exhausted("limit-cascade");
    w.launcher.then("build", |_| LaunchResult {
        millis: Some(3_600_000),
        ..done("repaired")
    });
    w.commands.then("./gradlew check", false, "failure 3\n");
    w.answer(&gate, "continue", None);

    // It takes as long again, so the next failure asks again.
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.launcher.stage("build").len(), 3);
    assert_eq!(w.launcher.stage("verify-build").len(), 3);
    assert_eq!((w.round("build"), w.round("verify-build")), (3, 3));
    let escalations = |w: &World| {
        w.of("item-opened")
            .iter()
            .filter(|e| e["kind"] == "escalation")
            .count()
    };
    assert_eq!(escalations(&w), 2);
    let again = w.only(ItemKind::Escalation);
    assert_eq!(again.stage.as_deref(), Some("build"));
    assert!(again.evidence.contains("failure 3"), "{}", again.evidence);
    assert_eq!(w.state().status, Status::Escalated);
    assert_eq!(w.state().granted, 3);

    w.answer(&again.id, "rework", Some("Mock the store repository."));
    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);
    assert_eq!((w.round("build"), w.round("verify-build")), (4, 4));
    assert_eq!(escalations(&w), 2);
    assert_eq!(w.state().granted, 3);
}

#[test]
fn past_the_time_for_repairs_rework_adds_the_note() {
    let (w, gate) = exhausted("limit-rework");
    w.answer(&gate, "rework", Some("Mock the store repository."));

    assert_eq!(w.drive(), Progress::Waiting);
    let build = w.launcher.stage("build");
    assert_eq!(build.len(), 3);
    assert!(build[2].input.contains("Mock the store repository."));
    assert!(build[2].input.contains("failure 2"));
}

/// An escalation answered `stop` can end a run while another stage's gate is open: nobody reads
/// an answer to it any more. And a reader beside the driver meets a line that is half written.
#[test]
fn a_finished_run_takes_no_answer_and_a_half_written_line_is_not_read() {
    let w = World::new("over");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Gate);
    let log = w.store.dir().join("events.jsonl");
    let whole = fs::read_to_string(&log).unwrap();

    // Cut inside a character of more than one byte, as an append can be seen.
    let failed = "{\"at\":\"t\",\"type\":\"run-failed\",\"reason\":\"é\"}\n";
    for end in [1, failed.find('é').unwrap() + 1, failed.len() - 1] {
        let mut torn = whole.clone().into_bytes();
        torn.extend(&failed.as_bytes()[..end]);
        fs::write(&log, torn).unwrap();
        assert_eq!(w.only(ItemKind::Gate), gate, "cut at {end}");
        let look = runtime::look(&w.store).unwrap().unwrap();
        assert_eq!(look.events.len(), whole.lines().count());
    }
    fs::write(&log, &whole[..5]).unwrap();
    assert_eq!(runtime::look(&w.store).unwrap(), None, "no whole line yet");

    fs::write(&log, format!("{whole}{failed}")).unwrap();
    assert!(w.open().is_empty());
    let late = runtime::answer(
        &w.store,
        &gate.id,
        "approved",
        None,
        &AnswerSource::Terminal,
    );
    assert!(
        matches!(&late, Err(Error::Refused(why)) if why.contains("is over")),
        "{late:?}"
    );
}

#[test]
fn past_the_time_for_repairs_stop_fails_the_run() {
    let (w, gate) = exhausted("limit-stop");
    w.answer(&gate, "stop", None);

    assert_eq!(w.drive(), Progress::Failed);
    assert_eq!(w.state().status, Status::Failed);
    assert_eq!(w.launcher.stage("build").len(), 2);
    assert!(w.publisher.calls().is_empty());
    assert_eq!(w.drive(), Progress::Failed);
}

// ---- gates

#[test]
fn revise_sends_the_ticket_back_with_the_notes() {
    let w = World::new("revise");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let first = w.only(ItemKind::Gate);

    w.answer(
        &first.id,
        "revise",
        Some("Add an example for an unknown store."),
    );
    assert_eq!(w.drive(), Progress::Waiting);

    let ticket = w.launcher.stage("ticket");
    assert_eq!(ticket.len(), 2);
    assert_eq!(ticket[1].round, 2);
    assert!(
        ticket[1]
            .input
            .contains("Add an example for an unknown store."),
        "{}",
        ticket[1].input
    );
    assert!(ticket[1].input.contains("revise"));
    assert_eq!(ticket[1].dir, w.store.dir().join("workers/ticket-2"));
    let second = w.only(ItemKind::Gate);
    assert_ne!(second.id, first.id);
    assert_eq!(
        w.launcher.choices().len(),
        1,
        "a gate's answer needs no model"
    );

    w.answer(&second.id, "approved", None);
    assert_eq!(w.drive(), Progress::Done);
    assert_eq!(w.round("ticket"), 2);
}

#[test]
fn an_answer_must_fit_the_gate_and_is_given_once() {
    let w = World::new("answers");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Gate);

    let refused = runtime::answer(&w.store, &gate.id, "maybe", None, &AnswerSource::Terminal);
    assert!(
        matches!(&refused, Err(Error::AnswerNotAllowed { answer, .. }) if answer == "maybe"),
        "{refused:?}"
    );
    let unknown = runtime::answer(
        &w.store,
        "run-1.99",
        "approved",
        None,
        &AnswerSource::Terminal,
    );
    assert!(
        matches!(unknown, Err(Error::UnknownItem { .. })),
        "{unknown:?}"
    );
    assert!(
        fs::read_dir(w.store.dir().join("answers"))
            .unwrap()
            .next()
            .is_none()
    );

    w.answer(&gate.id, "approved", Some("Looks right."));
    let file = w
        .store
        .dir()
        .join("answers")
        .join(format!("{}.json", gate.id));
    let written: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        written,
        json!({
            "id": gate.id, "answer": "approved", "notes": "Looks right.",
            "source": { "kind": "terminal" }
        })
    );
    assert!(
        w.open().is_empty(),
        "answered, though no driver has seen it"
    );
    let again = runtime::answer(&w.store, &gate.id, "revise", None, &AnswerSource::Terminal);
    assert!(
        matches!(again, Err(Error::AlreadyAnswered { .. })),
        "{again:?}"
    );

    assert_eq!(w.drive(), Progress::Done);
    let again = runtime::answer(&w.store, &gate.id, "revise", None, &AnswerSource::Terminal);
    assert!(
        matches!(again, Err(Error::AlreadyAnswered { .. })),
        "{again:?}"
    );
    let answered = &w.of("item-answered")[0];
    assert_eq!(answered["notes"], "Looks right.");
    assert_eq!(answered["source"], json!({ "kind": "terminal" }));
}

#[test]
fn an_answer_from_the_control_room_keeps_its_session() {
    let w = World::new("control-room-answer");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Gate);
    let source = AnswerSource::ControlRoom {
        session: "0f3c9a2e-1b4d-4c8e-9f00-123456789abc".into(),
    };
    runtime::answer(&w.store, &gate.id, "approved", None, &source).unwrap();
    let file = w.store.dir().join(format!("answers/{}.json", gate.id));
    let written: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let expected =
        json!({ "kind": "control-room", "session": "0f3c9a2e-1b4d-4c8e-9f00-123456789abc" });
    assert_eq!(written["source"], expected);
    assert_eq!(w.drive(), Progress::Done);
    assert_eq!(w.of("item-answered")[0]["source"], expected);
}

/// Answer files and events written before answers had a source: the source is unknown, not
/// a terminal.
#[test]
fn an_answer_file_without_a_source_still_reads() {
    let w = World::new("old-answer");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Gate);
    fs::write(
        w.store.dir().join(format!("answers/{}.json", gate.id)),
        json!({ "id": gate.id, "answer": "approved", "notes": null }).to_string() + "\n",
    )
    .unwrap();
    assert_eq!(w.drive(), Progress::Done);
    let answered = &w.of("item-answered")[0];
    assert_eq!(answered["answer"], "approved");
    assert!(answered.get("source").is_none(), "{answered}");
    let report = runtime::status(&w.store).unwrap();
    assert!(report.history.iter().any(|record| matches!(
        &record.event,
        runtime::Event::ItemAnswered { source: None, .. }
    )));
}

// ---- questions

#[test]
fn questions_pause_the_run_and_the_same_session_goes_on_with_the_answers() {
    let w = World::new("questions");
    w.launcher.choose("ticket");
    w.launcher.then("ticket", |_| {
        questions(&["Which stores?", "Which currency?"])
    });

    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.state().status, Status::Waiting);
    let open = w.open();
    assert_eq!(open.len(), 2);
    assert!(open.iter().all(|i| i.kind == ItemKind::Question));
    assert!(open.iter().all(|i| i.answers.is_empty()));
    assert_eq!(open[0].prompt, "Which stores?");
    assert_eq!(open[1].prompt, "Which currency?");

    // One answer is not enough.
    w.answer(&open[0].id, "Dutch and Belgian stores.", None);
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.launcher.stage("ticket").len(), 1);

    w.answer(&open[1].id, "EUR", Some("No other currency yet."));
    assert_eq!(w.drive(), Progress::Waiting);

    let ticket = w.launcher.stage("ticket");
    assert_eq!(ticket.len(), 2);
    assert_eq!(ticket[1].round, 1, "not a new round");
    assert_eq!(ticket[1].session, ticket[0].session);
    assert_eq!(ticket[1].dir, ticket[0].dir);
    assert_eq!(
        ticket[1].resume,
        Some(Resume {
            session: ticket[0].session.clone(),
            answers: vec![
                Answered {
                    question: "Which stores?".into(),
                    answer: "Dutch and Belgian stores.".into(),
                    notes: None
                },
                Answered {
                    question: "Which currency?".into(),
                    answer: "EUR".into(),
                    notes: Some("No other currency yet.".into())
                },
            ]
        })
    );
    assert!(ticket[1].input.contains("Dutch and Belgian stores."));
    assert!(ticket[1].input.contains("No other currency yet."));
    assert!(ticket[1].dir.join("input-2.md").exists());
    assert_eq!(w.round("ticket"), 1);

    // Only now the stage's gate is asked.
    let gate = w.only(ItemKind::Gate);
    assert_eq!(gate.gate.as_deref(), Some("approve"));
    let types = w.types();
    let asked = types.iter().position(|t| t == "item-opened").unwrap();
    assert_eq!(
        types[asked..],
        [
            "item-opened",
            "item-opened",
            "item-answered",
            "item-answered",
            "stage-started",
            "worker-exited",
            "committed",
            "item-opened",
        ],
        "checks and gates waited for the worker's outputs"
    );
    assert_eq!(w.of("stage-started")[1]["mode"], "resume");
    w.answer(&gate.id, "approved", None);
    assert_eq!(w.drive(), Progress::Done);
}

/// DESIGN §3, "Worker result": the answer a worker would take is kept with its question; a bare
/// text is a question without one, and what the worker gets back is as without it.
#[test]
fn a_question_keeps_the_answer_the_worker_suggests() {
    let w = World::new("questions-suggested");
    w.launcher.choose("ticket");
    w.launcher.then("ticket", |_| {
        output(json!({ "status": "questions", "questions": [
            { "question": "Which stores?", "suggested": "Dutch stores" },
            { "question": "Which currency?" },
            "Which tax?",
            { "question": "Which rounding?", "suggested": "  " },
        ] }))
    });

    assert_eq!(w.drive(), Progress::Waiting);
    let open = w.open();
    let asked: Vec<(&str, Option<&str>)> = open
        .iter()
        .map(|item| (item.prompt.as_str(), item.suggested.as_deref()))
        .collect();
    assert_eq!(
        asked,
        [
            ("Which stores?", Some("Dutch stores")),
            ("Which currency?", None),
            ("Which tax?", None),
            ("Which rounding?", None),
        ]
    );
    let events = w.events();
    let opened = events.iter().find(|e| e["type"] == "item-opened").unwrap();
    assert_eq!(opened["suggested"], "Dutch stores");
    assert_eq!(
        w.of("worker-exited")[0]["outcome"]["questions"],
        json!([
            { "question": "Which stores?", "suggested": "Dutch stores" },
            "Which currency?", "Which tax?", "Which rounding?"
        ])
    );

    for item in &open {
        w.answer(&item.id, "EUR", None);
    }
    assert_eq!(w.drive(), Progress::Waiting);
    let resumed = &w.launcher.stage("ticket")[1];
    assert_eq!(
        resumed.resume.as_ref().unwrap().answers[0],
        Answered {
            question: "Which stores?".into(),
            answer: "EUR".into(),
            notes: None
        }
    );
    assert!(!resumed.input.contains("Dutch stores"), "{}", resumed.input);
}

/// A run from before questions had a suggestion still loads, with the same lines written back.
#[test]
fn a_log_from_before_suggestions_still_loads() {
    let exited = json!({
        "at": "2026-12-18T15:30:00Z", "type": "worker-exited", "stage": "ticket", "round": 1,
        "launch": 1, "session": "s", "exit_code": 0, "is_error": false, "timed_out": false,
        "cost_usd": null, "turns": null, "command_line": null,
        "outcome": { "status": "questions", "questions": ["Which stores?"] }
    });
    let opened = json!({
        "at": "2026-12-18T15:30:00Z", "type": "item-opened", "id": "r.1", "kind": "question",
        "stage": "ticket", "round": 1, "launch": 1, "gate": null, "prompt": "Which stores?",
        "answers": [], "evidence": "", "answer": null
    });
    for old in [exited, opened] {
        let record: runtime::Record = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(&record).unwrap(), old);
    }
}

#[test]
fn questions_from_a_stage_without_x_questions_fail_it() {
    let w = World::new("questions-not-allowed");
    w.deliver(0.8);
    w.launcher
        .then("prepare", |_| questions(&["Which ticket?"]));

    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Gate);
    assert_eq!(
        gate.gate.as_deref(),
        Some("merge"),
        "no question was opened"
    );
    assert_eq!(w.round("prepare"), 2);
    assert!(
        w.launcher.stage("prepare")[1]
            .input
            .contains("without x-questions")
    );
}

// ---- lock

#[test]
fn a_second_driver_is_refused_while_the_first_drives() {
    let w = Arc::new(World::new("second-driver"));
    w.launcher.choose("ticket");
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (inner, results) = (Arc::downgrade(&w), seen.clone());
    w.launcher.then("ticket", move |_| {
        // The first driver is in the middle of `drive` and holds the lock.
        let inner = inner.upgrade().expect("the world is there while it drives");
        let lock = fs::read_to_string(inner.store.dir().join("lock")).unwrap();
        let mut results = results.lock().unwrap();
        results.push(lock);
        results.push(format!("{:?}", inner.driver().drive()));
        results.push(format!("{:?}", inner.driver().resume()));
        done("tickets written")
    });

    assert_eq!(w.drive(), Progress::Waiting);

    let seen = seen.lock().unwrap();
    let lock: Value = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(lock, json!({ "pid": common::OWN_PID, "started": "boot" }));
    assert!(seen[1].contains("Locked"), "{}", seen[1]);
    assert!(seen[2].contains("Locked"), "{}", seen[2]);
    assert!(!w.store.dir().join("lock").exists(), "released on return");
    assert_eq!(w.launcher.stage("ticket").len(), 1);
}

#[test]
fn a_second_driver_is_refused_while_the_first_waits_at_a_gate() {
    let w = World::new("lock-while-waiting");
    w.launcher.choose("ticket");
    let lock = w.store.dir().join("lock");
    let mut waits = 0;

    let progress = w.driver().drive_while(&mut |state| {
        waits += 1;
        // No worker runs: the first driver only waits for the answer, and still holds the lock.
        assert_eq!(state.status, Status::Waiting);
        let held: Value = serde_json::from_str(&fs::read_to_string(&lock).unwrap()).unwrap();
        assert_eq!(held, json!({ "pid": common::OWN_PID, "started": "boot" }));
        let refused = w.driver().drive();
        assert!(
            matches!(
                refused,
                Err(Error::Locked {
                    pid: common::OWN_PID
                })
            ),
            "{refused:?}"
        );
        let refused = w.driver().resume();
        assert!(
            matches!(
                refused,
                Err(Error::Locked {
                    pid: common::OWN_PID
                })
            ),
            "{refused:?}"
        );
        if waits == 2 {
            // The answer comes in while it waits; no second `drive` is needed to go on.
            w.answer(&w.only(ItemKind::Gate).id, "approved", None);
        }
        true
    });

    assert_eq!(progress.unwrap(), Progress::Done);
    assert_eq!(waits, 2);
    assert!(!lock.exists(), "released on return");
    w.check_snapshot();
    assert_eq!(w.launcher.stage("ticket").len(), 1);
}

#[test]
fn a_launcher_has_a_place_to_record_each_workers_process() {
    // The launcher's own business; the scenario only shows the place is there, one per
    // worker directory, before the worker starts.
    let w = World::new("pid-file");
    let record = |request: &LaunchRequest| {
        fs::write(request.pid_file(), r#"{"pid":4711,"started":"then"}"#).unwrap();
    };
    w.launcher.choose_with(move |request| {
        record(request);
        common::choice("ticket")
    });
    w.launcher.then("ticket", move |request| {
        record(request);
        done("tickets written")
    });

    assert_eq!(w.drive(), Progress::Waiting);

    let workers = w.store.dir().join("workers");
    assert_eq!(
        w.launcher.choices()[0].pid_file(),
        workers.join("start/choice-1/pid")
    );
    assert_eq!(
        w.launcher.stage("ticket")[0].pid_file(),
        workers.join("ticket-1/pid")
    );
    assert!(workers.join("start/choice-1/pid").exists());
    assert!(workers.join("ticket-1/pid").exists());
}

#[test]
fn a_stale_lock_is_taken_over_by_resume_only() {
    let w = World::new("stale-lock");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Gate);
    w.answer(&gate.id, "approved", None);
    let lock = w.store.dir().join("lock");
    fs::write(&lock, r#"{"pid":4242,"started":"then"}"#).unwrap();

    // The process is gone.
    let refused = w.try_drive();
    assert!(
        matches!(refused, Err(Error::StaleLock { pid: 4242 })),
        "{refused:?}"
    );
    assert!(refused.unwrap_err().to_string().contains("resume"));

    // The process id belongs to another process now.
    w.processes.alive(4242, "later");
    let refused = w.try_drive();
    assert!(
        matches!(refused, Err(Error::StaleLock { pid: 4242 })),
        "{refused:?}"
    );

    // The driver is alive: nobody takes its lock.
    w.processes.alive(4242, "then");
    let refused = w.try_drive();
    assert!(
        matches!(refused, Err(Error::Locked { pid: 4242 })),
        "{refused:?}"
    );
    let refused = w.try_resume();
    assert!(
        matches!(refused, Err(Error::Locked { pid: 4242 })),
        "{refused:?}"
    );
    assert!(
        w.of("item-answered").is_empty(),
        "a refused driver does nothing"
    );

    w.processes.alive(4242, "later");
    let recorded = w.state().head.unwrap();
    assert_eq!(w.resume(), Progress::Done);
    assert!(!lock.exists());
    assert_eq!(
        w.workspace.resets(),
        [recorded],
        "back at the head the runtime recorded"
    );
    assert_eq!(w.workspace.restores(), 0);
}

#[test]
fn resume_ends_the_workers_a_dead_driver_left_behind() {
    let w = World::new("leftover");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let workers = w.store.dir().join("workers");
    let pid = |dir: &str, text: &str| {
        let file = workers.join(dir).join("pid");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
        file
    };
    // Alive with the recorded start time: the worker. The same pid with another start time,
    // or a pid that is gone, is someone else or no one.
    w.processes.alive(5001, "then");
    w.processes.alive(5002, "later");
    let files = [
        pid("ticket-1", r#"{"pid":5001,"started":"then"}"#),
        pid("start/choice-1", r#"{"pid":5002,"started":"then"}"#),
        pid("build-1", r#"{"pid":5003,"started":"then"}"#),
        pid("risk-1", "half a"),
    ];

    assert!(w.try_drive().is_ok(), "drive leaves them alone");
    assert!(w.processes.ended().is_empty());
    assert!(files.iter().all(|file| file.exists()));

    assert_eq!(w.resume(), Progress::Waiting);
    assert_eq!(w.processes.ended(), [5001]);
    assert!(files.iter().all(|file| !file.exists()));
}

// ---- events and state on disk

#[test]
fn the_events_tell_the_story_and_the_state_reloads_from_disk() {
    let w = World::new("story");
    w.launcher.choose("ticket");

    let mut driver = w.driver();
    assert_eq!(driver.drive().unwrap(), Progress::Waiting);
    drop(driver);
    w.check_snapshot();
    let at_the_gate = fs::read_to_string(w.store.dir().join("events.jsonl")).unwrap();
    assert_eq!(
        w.types(),
        [
            "run-created",
            "run-started",
            "choice-needed",
            "choice-started",
            "choice-exited",
            "edges-followed",
            "stage-started",
            "worker-exited",
            "committed",
            "item-opened",
        ]
    );

    // A new driver knows only what is on disk.
    let gate = w.only(ItemKind::Gate);
    w.answer(&gate.id, "approved", None);
    let mut driver = Driver::open(&w.factory, w.store.clone(), w.seams()).unwrap();
    assert_eq!(driver.state().status, Status::Waiting);
    assert_eq!(driver.drive().unwrap(), Progress::Done);
    assert_eq!(driver.state().status, Status::Done);
    w.check_snapshot();

    let story = fs::read_to_string(w.store.dir().join("events.jsonl")).unwrap();
    assert!(story.starts_with(&at_the_gate), "nothing is overwritten");
    assert_eq!(
        w.types()[10..],
        ["item-answered", "edges-followed", "run-done", "published"]
    );

    let events = w.events();
    let times: Vec<&str> = events.iter().map(|e| e["at"].as_str().unwrap()).collect();
    assert!(times.is_sorted(), "{times:?}");
    assert_eq!(events[0]["input"], INPUT);
    assert_eq!(events[0]["factory"]["version"], "2.0.0");
    assert_eq!(events[5]["to"], json!(["ticket"]));
    assert_eq!(events[6]["stage"], "ticket");
    assert_eq!(events[6]["round"], 1);
    assert_eq!(events[6]["session"], "session-2");
    assert_eq!(events[7]["exit_code"], 0);
    assert_eq!(events[7]["cost_usd"], 0.25);
    assert_eq!(events[7]["turns"], 4);
    assert_eq!(events[7]["outcome"]["status"], "done");
    assert_eq!(
        events[8],
        json!({ "at": events[8]["at"], "type": "committed", "head": "c1", "moved": true })
    );
    assert_eq!(events[9]["kind"], "gate");
    assert_eq!(events[10]["answer"], "approved");
    assert_eq!(events[11]["to"], json!(["end"]));

    let run: Value =
        serde_json::from_str(&fs::read_to_string(w.store.dir().join("run.json")).unwrap()).unwrap();
    assert_eq!(run["status"], "done");
    assert_eq!(
        run["factory"],
        json!({ "ref": "examples/flock-factory", "name": "flock-factory", "version": "2.0.0" })
    );
    assert_eq!(run["branch"], "factory/run-1");
    assert_eq!(run["stages"]["ticket"]["round"], 1);
    assert_eq!(run["items"][0]["answer"]["answer"], "approved");
    assert_eq!(run["current"], json!([]));
}

#[test]
fn a_lost_snapshot_is_rebuilt_from_the_events() {
    let w = World::new("lost-snapshot");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let before = w.state();
    fs::write(w.store.dir().join("run.json"), "{ not json").unwrap();

    assert_eq!(w.state(), before);
    let gate = w.only(ItemKind::Gate);
    w.answer(&gate.id, "approved", None);
    assert_eq!(w.drive(), Progress::Done);
}

#[test]
fn a_run_of_another_factory_version_does_not_open() {
    let w = World::new("other-version");
    let mut other = fixture();
    other.version = "2.1.0".into();
    let refused = Driver::open(&other, w.store.clone(), w.seams());
    assert!(matches!(refused, Err(Error::FactoryMismatch { .. })));
}

// ---- library functions

#[test]
fn a_second_run_for_a_ticket_is_refused_while_the_first_is_unfinished() {
    let w = World::with("ticket-key", fixture(), Some("PRICE-123"));
    let new = |id: &'static str, ticket: Option<&'static str>| {
        let run = NewRun {
            id,
            factory: &w.factory,
            factory_ref: "examples/flock-factory",
            input: INPUT,
            input_file: None,
            ticket,
            branch: "factory/other",
            started_from: None,
            keep: None,
            entry: None,
            isolation: None,
        };
        runtime::create(&w.runs, &run, w.clock.as_ref())
    };

    let busy = new("run-2", Some("PRICE-123"));
    assert!(
        matches!(&busy, Err(Error::TicketBusy { ticket, run }) if ticket == "PRICE-123" && run == "run-1"),
        "{busy:?}"
    );
    assert!(!w.runs.join("run-2").exists());
    assert!(new("run-3", Some("PRICE-124")).is_ok());
    assert!(new("run-4", None).is_ok());
    assert!(matches!(new("run-1", None), Err(Error::RunExists { .. })));
    assert!(matches!(
        new("../run-9", None),
        Err(Error::InvalidId { .. })
    ));

    // The ticket key is only kept for tracing.
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.review.view()["diff"]["ticket"], "PRICE-123");
    assert_eq!(w.state().ticket.as_deref(), Some("PRICE-123"));

    w.answer_gate("approve", "approved", None);
    assert_eq!(w.drive(), Progress::Done);
    assert_eq!(w.publisher.calls()[0].ticket.as_deref(), Some("PRICE-123"));
    assert!(
        new("run-5", Some("PRICE-123")).is_ok(),
        "the first run is done"
    );
}

#[test]
fn status_reports_the_state_the_history_and_what_waits() {
    let w = World::new("status");
    let report = runtime::status(&w.store).unwrap();
    assert_eq!(report.run.status, Status::Created);
    assert_eq!(report.history.len(), 1);

    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let report = runtime::status(&w.store).unwrap();
    assert_eq!(report.run.status, Status::Waiting);
    assert_eq!(report.run.current, ["ticket"]);
    assert_eq!(report.open.len(), 1);
    assert_eq!(report.history.len(), w.types().len());
    assert!(report.failed_checks.is_empty());
}

// ---- x-review: a review stage must leave its verdict in the log

/// The fixture with `x-review: true` on `stage`.
fn reviewing(name: &str, stage: &str) -> World {
    let mut factory = fixture();
    let found = factory
        .blueprint
        .stages
        .iter_mut()
        .find(|s| s.name == stage)
        .expect("the stage is in the fixture");
    found.review = true;
    World::with(name, factory, None)
}

fn verdict(review: &common::FakeReview, worker: &str, id: &str, verdict: &str) {
    review.write(
        worker,
        json!({ "type": "review", "review": { "id": id, "head": "c1", "verdict": verdict } }),
    );
}

#[test]
fn a_review_stage_whose_worker_left_a_review_goes_on() {
    let w = reviewing("review-left", "review-full");
    w.deliver(0.8);
    let review = w.review.clone();
    w.launcher.then("review-full", move |_| {
        verdict(&review, "reviewer", "reviewer-r1", "APPROVE");
        done("approved")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);
    assert_eq!(w.round("review-full"), 1);
    assert!(w.of("stage-failed").is_empty());
    // Its input said how to record the review, and offered no questions.
    let input = &w.launcher.stage("review-full")[0].input;
    assert!(
        input.contains(r#"factory review append '{"type":"review","review":{"id":"reviewer-r1","verdict":"APPROVE"}}'"#),
        "{input}"
    );
    assert!(!input.contains("status: questions"), "{input}");
}

#[test]
fn a_review_stage_without_a_review_starts_again_with_what_is_missing() {
    let w = reviewing("review-missing", "review-full");
    w.deliver(0.8);
    // A review by another worker, or one from before this start, does not count.
    let review = w.review.clone();
    w.launcher.then("risk", move |_| {
        review.risk(0.8);
        verdict(&review, "risk", "risk-r1", "APPROVE");
        done("risk tagged")
    });
    w.launcher
        .then("review-full", |_| done("Looks good to me, approved."));
    let review = w.review.clone();
    w.launcher.then("review-full", move |_| {
        verdict(&review, "reviewer", "reviewer-r2", "APPROVE");
        done("approved")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);
    let starts = w.launcher.stage("review-full");
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1].round, 2, "a failed worker counts as a round");
    let exited = &w
        .of("worker-exited")
        .into_iter()
        .find(|e| e["stage"] == "review-full")
        .unwrap();
    let reason = exited["outcome"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("`review-full` has `x-review`")
            && reason.contains("no `review` event from `reviewer`"),
        "{reason}"
    );
    assert!(
        reason.contains(r#"factory review append '{"type":"review","review":{"id":"reviewer-r2","verdict":"APPROVE"}}'"#),
        "{reason}"
    );
    // The next start has the reason and what the worker said.
    assert!(starts[1].input.contains(reason), "{}", starts[1].input);
    assert!(
        starts[1].input.contains("> Looks good to me, approved."),
        "{}",
        starts[1].input
    );
}

#[test]
fn a_reject_without_a_blocking_thread_fails_before_the_checks() {
    let w = reviewing("reject-unblocked", "verify-findings");
    w.deliver(0.8);
    let review = w.review.clone();
    w.launcher.then("verify-findings", move |_| {
        verdict(&review, "verifier", "verifier-r1", "REJECT");
        done("rejected: the price can be negative")
    });
    let review = w.review.clone();
    w.launcher.then("verify-findings", move |_| {
        verdict(&review, "verifier", "verifier-r2", "APPROVE");
        done("approved")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);
    let failed = w.of("stage-failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["stage"], "verify-findings");
    assert_eq!(
        failed[0]["to"], "verify-findings",
        "a worker failure, not onFail"
    );
    let reason = failed[0]["causes"][0]["reason"].as_str().unwrap();
    assert!(
        reason.contains("recorded `REJECT` with no open blocking thread"),
        "{reason}"
    );
    assert!(reason.contains(r#""blocking":true"#), "{reason}");
    // Its checks ran once, for the second start only.
    let checked: Vec<Value> = w
        .of("checks-evaluated")
        .into_iter()
        .filter(|e| e["stage"] == "verify-findings")
        .collect();
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0]["round"], 2);
}

#[test]
fn a_reject_with_a_blocking_thread_goes_to_the_checks() {
    let w = reviewing("reject-blocked", "verify-findings");
    w.deliver(0.8);
    let review = w.review.clone();
    w.launcher.then("verify-findings", move |_| {
        review.blocking("neg-1", "verifier", "The price can be negative.");
        verdict(&review, "verifier", "verifier-r1", "REJECT");
        done("rejected")
    });

    // Only the verifier may close its thread, so the rework loop ends at the round limit.
    assert_eq!(w.drive(), Progress::Waiting);
    let failed = &w.of("stage-failed")[0];
    // The worker did its part; `no-open-blocking` failed and sent the run to `onFail`.
    assert_eq!(failed["stage"], "verify-findings");
    assert_eq!(failed["causes"][0]["kind"], "check-failed");
    assert_eq!(failed["to"], "build");
    let exited = w
        .of("worker-exited")
        .into_iter()
        .find(|e| e["stage"] == "verify-findings")
        .unwrap();
    assert_eq!(exited["outcome"]["status"], "done");
    assert!(
        w.launcher.stage("build")[1].input.contains("neg-1"),
        "{}",
        w.launcher.stage("build")[1].input
    );
}

// ---- what a worker reads and what a human sees after a failure

#[test]
fn a_failed_workers_reason_message_and_denials_go_to_its_next_start_and_the_escalation() {
    let w = World::new("failure-cause");
    w.deliver(0.8);
    let long = "y".repeat(3000);
    let failing = move |_: &LaunchRequest| LaunchResult {
        message: Some(format!(
            "I could not run the build: the shell is off. {long}"
        )),
        denials: vec![runtime::Denial::new(
            "Bash",
            &json!({ "command": "timeout 600 ./gradlew check" }),
        )],
        ..exit(1)
    };
    for _ in 0..3 {
        w.launcher.then("verify-build", failing.clone());
    }

    assert_eq!(w.drive(), Progress::Waiting);
    let again = &w.launcher.stage("verify-build")[1].input;
    for part in [
        "### The worker of `verify-build` failed in round 1\n\nthe worker ended with exit code 1",
        "Its last message:\n\n> I could not run the build: the shell is off.",
        "Tool calls it was denied:\n\n- Bash: `{\"command\":\"timeout 600 ./gradlew check\"}`",
    ] {
        assert!(again.contains(part), "{part}\n---\n{again}");
    }
    assert!(again.contains(&format!("{}…", "y".repeat(100))));
    assert!(!again.contains(&"y".repeat(runtime::machine::MESSAGE_CHARS)));

    let gate = w.only(ItemKind::Escalation);
    for part in [
        "the worker ended with exit code 1",
        "> I could not run the build: the shell is off.",
        "- Bash: `{\"command\":\"timeout 600 ./gradlew check\"}`",
    ] {
        assert!(
            gate.evidence.contains(part),
            "{part}\n---\n{}",
            gate.evidence
        );
    }
}

#[test]
fn every_input_says_how_to_see_the_change_how_to_end_and_how_the_shell_works() {
    let w = World::new("input-ending");
    w.deliver(0.8);
    assert_eq!(w.drive(), Progress::Waiting);

    let prepare = &w.launcher.stage("prepare")[0].input;
    assert!(
        prepare.contains("## The change so far\n\nNothing has changed yet: the run's branch is at its base commit `c0`."),
        "{prepare}"
    );
    let verify = &w.launcher.stage("verify-build")[0].input;
    assert!(
        verify.contains("The run started from commit `c0`. Everything it changed: `git diff c0..HEAD`; one file: `git diff c0..HEAD -- <path>`."),
        "{verify}"
    );
    for input in [prepare, verify] {
        let end = input.find("## How you end").expect("how to end");
        assert!(input.find("## Review so far") < Some(end), "{input}");
        let ending = &input[end..];
        assert!(
            ending.contains("`status: done` and a `summary`"),
            "{ending}"
        );
        assert!(!ending.contains("status: questions"), "{ending}");
        assert!(!ending.contains("## Your review"), "{ending}");
        assert!(ending.contains("## The shell"), "{ending}");
        assert!(
            ending.contains("(`timeout`, a subshell, `env`)"),
            "{ending}"
        );
        // The refusal comes first: one denied command made a worker give up its shell.
        assert!(
            ending.contains(
                "Nobody can be asked to allow a command here.\n\n- A refusal (\"Permission to \
                 use Bash has been denied\") is about that one command line only, never about \
                 Bash as a whole"
            ),
            "{ending}"
        );
        assert!(ending.contains("try the plain command"), "{ending}");
    }
    // `prepare` declares outputs, `verify-build` none: only a stage with outputs is told that
    // its summary is those outputs, not a report on them.
    let outputs = "Where the Outputs above name a text, your `summary` is that text itself";
    assert!(prepare.contains(outputs), "{prepare}");
    assert!(!verify.contains(outputs), "{verify}");
    assert!(
        verify.contains("a `summary` of what you did and of anything you could not do."),
        "{verify}"
    );
    let request = &w.launcher.stage("prepare")[0];
    assert!(!request.questions);
    assert_eq!(
        request.result_schema()["properties"]["status"]["enum"],
        json!(["done"])
    );

    // `ticket` has `x-questions`: it alone is offered questions, in its input and its schema.
    let w = World::new("input-ending-questions");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let ticket = &w.launcher.stage("ticket")[0];
    assert!(ticket.questions);
    assert!(
        ticket.input.contains(
            "Or, when you can't go on without a person: `status: questions` with your questions, \
             each with the answer you would take as `suggested`"
        ),
        "{}",
        ticket.input
    );
    assert_eq!(
        ticket.result_schema()["properties"]["status"]["enum"],
        json!(["done", "questions"])
    );
    let item = &ticket.result_schema()["properties"]["questions"]["items"];
    assert_eq!(item["required"], json!(["question"]));
    assert_eq!(item["properties"]["suggested"]["type"], "string");
}

// ---- everyHunk: a grading stage grades every hunk of the run's diff

const TWO_HUNKS: &str = "\
diff --git a/src/Price.kt b/src/Price.kt
--- a/src/Price.kt
+++ b/src/Price.kt
@@ -1,3 +1,4 @@ class Price
 a
+b
 c
 d
@@ -20,2 +21,3 @@ fun total()
 x
+y
 z
diff --git a/logo.png b/logo.png
Binary files a/logo.png and b/logo.png differ
";

/// The fixture with `everyHunk: risk` as the `risk` stage's check, failing back to itself.
fn grading_every_hunk(name: &str) -> World {
    let mut factory = fixture();
    let risk = factory
        .blueprint
        .stages
        .iter_mut()
        .find(|s| s.name == "risk")
        .unwrap();
    risk.check = Some(profile::StageCheck {
        checks: vec![profile::Check::EveryHunk { id: "risk".into() }],
        on_fail: "risk".into(),
    });
    let w = World::with(name, factory, None);
    w.launcher.choose("prepare");
    w.workspace.set_diff(TWO_HUNKS);
    w
}

#[test]
fn every_hunk_fails_with_the_ungraded_hunks_and_the_input_lists_every_hunk() {
    let w = grading_every_hunk("every-hunk");
    let review = w.review.clone();
    w.launcher.then("risk", move |_| {
        review.risk(0.8);
        review.grade("g-1", 0.8);
        done("graded one hunk")
    });
    let review = w.review.clone();
    w.launcher.then("risk", move |_| {
        review.write(
            "risk",
            json!({ "type": "comment", "comment": { "id": "g-2", "body": "",
                    "path": "src/Price.kt", "side": "RIGHT", "line": 22,
                    "tags": [{ "id": "risk", "by": "risk@1.0.0", "value": 0.2 }] } }),
        );
        done("graded the other")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);
    let checked: Vec<Value> = w
        .of("checks-evaluated")
        .into_iter()
        .filter(|e| e["stage"] == "risk")
        .collect();
    assert_eq!(checked.len(), 2);
    let first = &checked[0]["results"][0];
    assert_eq!(first["check"], "orf: every-hunk risk");
    assert_eq!(first["passed"], false);
    let detail = first["detail"].as_str().unwrap();
    assert!(
        detail.starts_with(
            "These hunks have no `risk` value of this head on one of their lines:\n\n\
             - src/Price.kt @@ -20,2 +21,3 @@\n\n"
        ),
        "{detail}"
    );
    assert!(!detail.contains("@@ -1,3 +1,4 @@"), "{detail}");
    assert!(first["millis"].is_u64(), "{first}");
    assert_eq!(checked[1]["results"][0]["passed"], true);
    // The diff read was the run's, from its base to a head beyond it.
    let compared = w.workspace.compared();
    assert!(!compared.is_empty());
    assert!(
        compared
            .iter()
            .all(|(base, head)| base == "c0" && head != "c0"),
        "{compared:?}"
    );

    let starts = w.launcher.stage("risk");
    assert_eq!(starts.len(), 2);
    for start in &starts {
        assert!(
            start.input.contains(
                "\n## Hunks of the change\n\nEvery hunk of `git diff c0..HEAD` (3 lines of context)"
            ),
            "{}",
            start.input
        );
        assert!(
            start.input.contains(
                "- `src/Price.kt` `@@ -1,3 +1,4 @@`: LEFT 1–3, RIGHT 1–4\n\
                 - `src/Price.kt` `@@ -20,2 +21,3 @@`: LEFT 20–21, RIGHT 21–23\n"
            ),
            "{}",
            start.input
        );
        assert!(!start.input.contains("logo.png"), "{}", start.input);
    }
    // The second start has the failure: the hunk it left out.
    assert!(
        starts[1].input.contains("- src/Price.kt @@ -20,2 +21,3 @@"),
        "{}",
        starts[1].input
    );
    // A stage without the check gets no hunk list.
    let qa = &w.launcher.stage("qa-run")[0].input;
    assert!(!qa.contains("## Hunks of the change"), "{qa}");
}

#[test]
fn every_hunk_fails_when_the_diff_has_no_value_as_high_as_its_highest_hunk() {
    let w = grading_every_hunk("every-hunk-diff");
    let review = w.review.clone();
    w.launcher.always("risk", move |_| {
        review.risk(0.1);
        review.grade(&format!("g-{}", review.text().len()), 0.8);
        review.write(
            "risk",
            json!({ "type": "comment", "comment": { "id": format!("g-{}", review.text().len()),
                    "body": "", "path": "src/Price.kt", "side": "LEFT", "line": 20,
                    "tags": [{ "id": "risk", "by": "risk@1.0.0", "value": 0.2 }] } }),
        );
        done("graded")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    let risk: Vec<Value> = w
        .of("checks-evaluated")
        .into_iter()
        .filter(|e| e["stage"] == "risk")
        .collect();
    let failed = &risk[0]["results"][0];
    assert_eq!(failed["passed"], false);
    let detail = failed["detail"].as_str().unwrap();
    assert!(
        detail
            .starts_with("- risk on the diff is at most 0.1, below the highest hunk grade 0.8\n\n"),
        "{detail}"
    );
}

// ---- a reviewing stage's later round is told what changed

#[test]
fn a_reviewer_that_gave_a_verdict_is_told_what_changed_since() {
    let w = reviewing("since-verdict", "review-full");
    w.deliver(0.8);
    w.workspace.set_changed(vec![
        runtime::ChangedFile {
            path: "src/Price.kt".into(),
            lines: Some((10, 2)),
        },
        runtime::ChangedFile {
            path: "logo.png".into(),
            lines: None,
        },
    ]);
    let (review, workspace) = (w.review.clone(), w.workspace.clone());
    w.launcher.always("review-full", move |_| {
        review.write(
            "reviewer",
            json!({ "type": "review", "review": { "id": format!("r-{}", review.text().len()),
                    "head": workspace.current(), "verdict": "APPROVE" } }),
        );
        done("approved")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    w.answer_gate("merge", "rework", Some("Round two."));
    assert_eq!(w.drive(), Progress::Waiting);
    // Each verdict is of the head its start saw.
    let view = w.review.view();
    let head = |at: usize| view["reviews"][at]["head"].as_str().unwrap().to_string();
    let (first_head, new_head) = (head(0), head(1));

    let starts = w.launcher.stage("review-full");
    assert_eq!(starts.len(), 2);
    assert!(
        !starts[0].input.contains("Since your last verdict"),
        "{}",
        starts[0].input
    );
    assert_ne!(first_head, new_head);
    let expected = format!(
        "\n## Since your last verdict\n\nChanged since your last verdict ({first_head}..{new_head}):\n\n\
         - `src/Price.kt` | 12 (+10 -2)\n- `logo.png` | binary\n\n\
         The results of the earlier checks above are the record: the runtime ran them on these commits.\n"
    );
    assert!(starts[1].input.contains(&expected), "{}", starts[1].input);
    // After the checks so far and the review, before how to end.
    let at = |text: &str| starts[1].input.find(text).unwrap();
    assert!(at("## Checks so far") < at("## Since your last verdict"));
    assert!(at("## Since your last verdict") < at("## How you end"));
    assert!(
        w.workspace.compared().contains(&(first_head, new_head)),
        "{:?}",
        w.workspace.compared()
    );
}
