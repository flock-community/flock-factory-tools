//! What the third rehearsal on flock-factory 5.0.0 found, and the profile's `hasTag` and
//! `x-when: { ticket }` that came of it.

mod common;

use common::{INPUT, World, done, fixture};
use profile::{Check, Edge, Edges, StageCheck, Target, When};
use runtime::{AnswerSource, Driver, ItemKind, NewRun, Progress};
use serde_json::json;

fn section<'a>(input: &'a str, title: &str) -> Option<&'a str> {
    let (_, rest) = input.split_once(&format!("\n## {title}\n\n"))?;
    Some(rest.split("\n## ").next().unwrap_or(rest))
}

/// The fixture with flock-factory 6.0.0's start: a ticket key delivers, none writes tickets.
fn ticket_start() -> profile::Factory {
    let mut factory = fixture();
    let edge = |stage: &str, ticket: bool| Edge {
        target: Target::Stage(stage.into()),
        when: format!("ticket: {ticket}"),
        x_when: Some(When::Ticket(ticket)),
    };
    factory.blueprint.start = Edges::When(vec![edge("ticket", false), edge("prepare", true)]);
    factory
}

// ---- x-when: { ticket }

#[test]
fn a_run_with_a_ticket_key_starts_delivering_without_asking_the_foreman() {
    let w = World::with("ticket-key-start", ticket_start(), Some("DEMO-2"));
    let review = w.review.clone();
    w.launcher.always("risk", move |_| {
        review.risk(0.8);
        done("risk tagged")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    assert!(w.launcher.choices().is_empty(), "no foreman was asked");
    assert_eq!(w.launcher.order()[0], "prepare");
    assert!(w.launcher.stage("ticket").is_empty());
    let followed = &w.of("edges-followed")[0];
    assert_eq!(followed["stage"], json!(null));
    assert_eq!(followed["to"], json!(["prepare"]));
}

#[test]
fn a_run_without_a_ticket_key_writes_tickets_without_asking_the_foreman() {
    let w = World::with("no-ticket-start", ticket_start(), None);
    assert_eq!(w.drive(), Progress::Waiting);
    assert!(w.launcher.choices().is_empty(), "no foreman was asked");
    assert_eq!(w.launcher.order(), ["ticket"]);
    w.only(ItemKind::Gate);
}

// ---- hasTag

#[test]
fn has_tag_fails_a_stage_that_wrote_no_tag_and_says_how_to_write_it() {
    let mut factory = fixture();
    let risk = factory
        .blueprint
        .stages
        .iter_mut()
        .find(|s| s.name == "risk")
        .unwrap();
    risk.check = Some(StageCheck {
        checks: vec![Check::HasTag { id: "risk".into() }],
        on_fail: "risk".into(),
    });
    let w = World::with("has-tag", factory, None);
    w.launcher.choose("prepare");
    w.launcher.then("risk", |_| done("graded nothing"));
    let review = w.review.clone();
    w.launcher.then("risk", move |_| {
        review.risk(0.8);
        done("risk tagged")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    let evaluated: Vec<_> = w
        .of("checks-evaluated")
        .into_iter()
        .filter(|e| e["stage"] == "risk")
        .collect();
    assert_eq!(evaluated.len(), 2);
    assert_eq!(evaluated[0]["results"][0]["check"], "orf: has-tag risk");
    assert_eq!(evaluated[0]["results"][0]["passed"], false);
    assert_eq!(evaluated[1]["results"][0]["passed"], true);

    let again = &w.launcher.stage("risk")[1].input;
    let sent = section(again, "What sent the run here").expect("the cause");
    for part in [
        "A check of `risk` failed in round 1: `orf: has-tag risk`",
        "The tag `risk` has no value of this head on the diff or an annotation, nor on an open thread root.",
        r#"factory review append '{"type":"tag","target":"diff","tag":{"id":"risk","value":0.5,"reason":"Why this value."}}'"#,
    ] {
        assert!(sent.contains(part), "{part}\n---\n{sent}");
    }
    let after = section(again, "After you end").expect("after you end");
    assert!(after.contains("- `orf: has-tag risk`"), "{after}");
}

// ---- what every stage input says

#[test]
fn every_stage_input_says_what_the_runtime_checks_after_it_ends() {
    let mut factory = fixture();
    factory
        .blueprint
        .stages
        .iter_mut()
        .find(|s| s.name == "review-full")
        .unwrap()
        .review = true;
    let w = World::with("after-end", factory, None);
    w.deliver(0.8);
    let review = w.review.clone();
    w.launcher.then("review-full", move |_| {
        review.write(
            "reviewer",
            json!({ "type": "review", "review": { "id": "reviewer-r1", "head": "c1", "verdict": "APPROVE" } }),
        );
        done("approved")
    });
    assert_eq!(w.drive(), Progress::Waiting);

    let verify = &w.launcher.stage("verify-build")[0].input;
    let after = section(verify, "After you end").expect("after you end");
    assert!(
        after.starts_with(
            "When you end, the runtime checks your work:\n\n- `run: ./gradlew check`\n\n"
        ),
        "{after}"
    );
    assert!(after.contains("don't write in your summary whether they passed"));
    assert!(verify.find("## After you end") < verify.find("## How you end"));

    let review_full = &w.launcher.stage("review-full")[0].input;
    let after = section(review_full, "After you end").unwrap();
    assert!(
        after.contains("- that you recorded a review in this start"),
        "{after}"
    );

    let risk = &w.launcher.stage("risk")[0].input;
    assert_eq!(
        section(risk, "After you end").unwrap().trim_end(),
        "The runtime runs no check when this stage ends."
    );

    let qa = w.launcher.stage("qa-run")[0].input.clone();
    let checks = section(&qa, "Checks so far").unwrap();
    assert!(
        checks.starts_with(
            "The last result of every check that has run in this run. The runtime ran them, \
             after the stage they belong to; they are the record, not something to run again:"
        ),
        "{checks}"
    );
}

#[test]
fn the_shell_rules_name_the_worktree_and_the_only_factory_commands() {
    let w = World::new("shell-rules");
    w.deliver(0.8);
    assert_eq!(w.drive(), Progress::Waiting);
    let shell = section(&w.launcher.stage("build")[0].input, "The shell")
        .expect("the shell")
        .to_string();
    for part in [
        "- You are in the run's worktree: use paths relative to it, and never `git -C`, which is denied whatever the path.",
        "- Your only `factory` commands are `factory review append` and `factory work rm`. There is no `--help`, `show` or `list`: the review is in this input.",
    ] {
        assert!(shell.contains(part), "{part}\n---\n{shell}");
    }
}

// ---- a start that is still a choice

#[test]
fn the_foreman_choosing_the_start_is_told_how_the_run_was_started() {
    let w = World::new("how-started-idea");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let input = &w.launcher.choices()[0].input;
    assert!(
        input.contains(
            "The run starts and several edges hold. It was started from an idea, without a ticket key."
        ),
        "{input}"
    );

    // A second run from a file with a ticket key, in the same place.
    let store = runtime::create(
        &w.runs,
        &NewRun {
            id: "run-2",
            factory: &w.factory,
            factory_ref: "examples/flock-factory",
            input: INPUT,
            input_file: Some("tickets/DEMO-3.md"),
            ticket: Some("DEMO-3"),
            branch: "factory/run-2",
            started_from: None,
            keep: None,
            entry: None,
            isolation: None,
        },
        w.clock.as_ref(),
    )
    .unwrap();
    assert_eq!(
        store.state().unwrap().input_file.as_deref(),
        Some("tickets/DEMO-3.md")
    );
    w.launcher.choose("ticket");
    let mut driver = Driver::open(&w.factory, store, w.seams()).unwrap();
    assert_eq!(driver.drive().unwrap(), Progress::Waiting);
    let input = &w.launcher.choices()[1].input;
    assert!(
        input.contains(
            "It was started from the file `tickets/DEMO-3.md`, with the ticket key `DEMO-3`."
        ),
        "{input}"
    );
}

// ---- x-review's failure reason

#[test]
fn a_missing_review_is_one_line_with_the_command_of_the_next_round() {
    let mut factory = fixture();
    factory
        .blueprint
        .stages
        .iter_mut()
        .find(|s| s.name == "review-full")
        .unwrap()
        .review = true;
    let w = World::with("review-one-line", factory, None);
    w.deliver(0.8);
    w.launcher.then("review-full", |_| done("Looks fine."));
    assert_eq!(w.drive(), Progress::Waiting);

    let exited = w
        .of("worker-exited")
        .into_iter()
        .find(|e| e["stage"] == "review-full")
        .unwrap();
    assert_eq!(exited["round"], 1);
    let reason = exited["outcome"]["reason"].as_str().unwrap();
    assert!(!reason.contains('\n'), "{reason}");
    assert!(
        reason.ends_with(
            r#"In round 2, before you end, record your verdict (APPROVE, REJECT or COMMENT) with this one command: `factory review append '{"type":"review","review":{"id":"reviewer-r2","verdict":"APPROVE"}}'`"#
        ),
        "{reason}"
    );
    // And the round-2 input tells the same id in its own review section.
    let second = &w.launcher.stage("review-full")[1];
    assert_eq!(second.round, 2);
    assert!(
        section(&second.input, "Your review")
            .unwrap()
            .contains(r#""id":"reviewer-r2""#)
    );
}

// ---- run close during a running stage

#[test]
fn a_close_made_while_a_stage_runs_is_an_event_before_the_run_ends() {
    let w = World::new("close-while-running");
    w.launcher.choose("ticket");
    let store = w.store.clone();
    w.launcher.then("ticket", move |_| {
        // `run close` from another terminal while this worker runs.
        runtime::close(
            &store,
            "c-wrong",
            "wontfix",
            "Not a finding.",
            &AnswerSource::Terminal,
        )
        .unwrap();
        // The driver hasn't seen it yet, and `run status` says so.
        assert!(store.state().unwrap().closed.is_empty());
        assert_eq!(runtime::pending_closes(&store).unwrap().len(), 1);
        done("wrote the tickets")
    });
    assert_eq!(w.drive(), Progress::Waiting);

    let types = w.types();
    let exited = types.iter().position(|t| t == "worker-exited").unwrap();
    let closed = types.iter().position(|t| t == "thread-closed").unwrap();
    let committed = types.iter().position(|t| t == "committed").unwrap();
    assert!(
        exited < closed && closed < committed,
        "at the driver's next step: {types:?}"
    );
    let event = &w.of("thread-closed")[0];
    assert_eq!(event["thread"], "c-wrong");
    assert_eq!(event["source"], json!({ "kind": "terminal" }));
    assert!(runtime::pending_closes(&w.store).unwrap().is_empty());

    w.answer_gate("approve", "approved", None);
    assert_eq!(w.drive(), Progress::Done);
    assert_eq!(w.of("thread-closed").len(), 1, "once");
    let result = std::fs::read_to_string(w.store.dir().join("result.md")).unwrap();
    assert!(
        result.contains("- Thread `c-wrong` closed as `wontfix` by a person, from a terminal"),
        "{result}"
    );
}

#[test]
fn a_close_that_reaches_the_machine_after_the_run_ended_is_kept_until_it_is_published() {
    let factory = fixture();
    let created = runtime::Event::RunCreated {
        id: "run-1".into(),
        factory: runtime::FactoryRef {
            reference: "here".into(),
            name: factory.name.clone(),
            version: factory.version.clone(),
            kept: false,
        },
        ticket: None,
        branch: "factory/run-1".into(),
        started_from: None,
        input: "An idea.".into(),
        input_file: None,
        entry: None,
        isolation: Default::default(),
    };
    let done = [created, runtime::Event::RunDone];
    let state = runtime::rebuild(&done).unwrap();
    let closed = runtime::ClosedThread {
        id: "1".into(),
        thread: "c-1".into(),
        status: "resolved".into(),
        reason: "Settled.".into(),
        source: AnswerSource::Terminal,
    };
    let events = runtime::machine::handle(
        &factory,
        &state,
        &Default::default(),
        runtime::machine::Fact::Closed(closed.clone()),
    )
    .unwrap();
    assert_eq!(events, [runtime::Event::ThreadClosed(closed.clone())]);

    let mut published = state.clone();
    published.published = true;
    assert!(
        runtime::machine::handle(
            &factory,
            &published,
            &Default::default(),
            runtime::machine::Fact::Closed(closed)
        )
        .is_err()
    );
}

// ---- resume at a gate

#[test]
fn a_resume_at_a_gate_says_what_waits() {
    let w = World::new("resume-at-gate");
    w.launcher.choose("ticket");
    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Gate);
    assert_eq!(w.resume(), Progress::Waiting);
    let resumed = &w.of("resumed")[0];
    assert_eq!(resumed["stages"], json!([]));
    assert_eq!(
        resumed["waiting"],
        json!([{ "item": gate.id, "kind": "gate", "stage": "ticket", "gate": "approve" }])
    );
}

// ---- result.md

#[test]
fn the_result_has_a_run_section_and_summary_headings_nest_under_their_stage() {
    let w = World::with("result-headings", fixture(), Some("DEMO-2"));
    w.deliver(0.8);
    w.launcher.then("build", |_| {
        done("# Build\n\nDone.\n\n## Files\n\n```\n# not a heading\n```\n\n### Tests\n\nGreen.")
    });
    w.launcher.then("merge", |_| {
        done("# DEMO-2: parse euros\n\n### What changed\n\nMoney.kt.")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    w.answer_gate("merge", "merge", None);
    assert_eq!(w.drive(), Progress::Done);

    let result = std::fs::read_to_string(w.store.dir().join("result.md")).unwrap();
    assert!(
        result.starts_with(
            "## Summary\n\n### DEMO-2: parse euros\n\n##### What changed\n\nMoney.kt.\n\n## Run\n\nTicket: DEMO-2\nRun: run-1\nCost: "
        ) && result.contains(
            " turns\nIsolation: none\nPublished: branch factory/run-1, pull request https://example.com/pr/1, \
             review ref refs/orf/run-1.\n\n## Stages\n\n| Start | Cost (USD) | Turns | Minutes |\n"
        ),
        "{result}"
    );
    assert!(
        result.contains(
            "### `build`, round 1\n\n#### Build\n\nDone.\n\n##### Files\n\n```\n# not a heading\n```\n\n###### Tests\n\nGreen.\n"
        ),
        "{result}"
    );
    // A summary without headings is left alone.
    assert!(
        result.contains("### `prepare`, round 1\n\nprepare done\n"),
        "{result}"
    );
}
