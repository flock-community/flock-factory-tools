//! What a trial of the eval needs from the runtime (DESIGN §7), each usable without the eval:
//! a run that enters at a named stage, a publisher that does nothing, and a run's numbers.

mod common;

use std::fs;

use common::{FakeClock, INPUT, World, done, exit, fixture, temp};
use runtime::{
    Driver, Ending, Event, ItemKind, LaunchResult, NewRun, NoPublisher, Progress, RunState, Seams,
    StartAddons, Status,
};

/// Every stage's worker reports 90 seconds of its own time, and `risk` grades the diff high.
fn timed(w: &World) {
    for stage in &w.factory.blueprint.stages {
        let name = stage.name.clone();
        let review = w.review.clone();
        w.launcher.always(&stage.name, move |_| {
            if name == "risk" {
                review.risk(0.8);
            }
            LaunchResult {
                millis: Some(90_000),
                ..done(&format!("{name} done"))
            }
        });
    }
}

// ---- entering at a stage

#[test]
fn a_run_entering_at_a_stage_starts_there_and_asks_no_foreman() {
    let w = World::entering("entry", fixture(), "prepare");
    timed(&w);

    assert_eq!(w.drive(), Progress::Waiting);
    assert!(w.launcher.choices().is_empty(), "no start edge was chosen");
    assert_eq!(w.launcher.order()[0], "prepare");
    assert_eq!(w.state().entry.as_deref(), Some("prepare"));
    let followed = w.of("edges-followed");
    assert_eq!(followed[0]["stage"], serde_json::Value::Null);
    assert_eq!(followed[0]["to"], serde_json::json!(["prepare"]));

    // A resumed drive reads the entry from the run, not from the caller.
    w.answer_gate("merge", "merge", None);
    assert_eq!(w.resume(), Progress::Done);
    assert!(w.launcher.choices().is_empty());
}

#[test]
fn an_entry_the_blueprint_lacks_refuses_the_run() {
    let factory = fixture();
    let runs = temp("entry-unknown").join("runs");
    let error = runtime::create(
        &runs,
        &NewRun {
            id: "run-1",
            factory: &factory,
            factory_ref: "examples/flock-factory",
            input: INPUT,
            input_file: None,
            ticket: None,
            branch: "factory/run-1",
            started_from: None,
            keep: None,
            entry: Some("nowhere"),
            isolation: None,
        },
        &FakeClock::default(),
    )
    .expect_err("an unknown stage is refused");
    assert_eq!(
        error.to_string(),
        "the run can't enter at `nowhere`: the blueprint has no such stage"
    );
    assert!(!runs.join("run-1").exists());
}

#[test]
fn a_run_without_an_entry_starts_at_the_start_and_older_runs_read_as_none() {
    let w = World::new("no-entry");
    let text = fs::read_to_string(w.store.dir().join("run.json")).unwrap();
    assert!(!text.contains("\"entry\""), "{text}");
    let state: RunState = serde_json::from_str(&text).unwrap();
    assert_eq!(state.entry, None);
    let created = &w.events()[0];
    assert_eq!(created["type"], "run-created");
    assert!(created.get("entry").is_none());
    let Event::RunCreated { entry, .. } = &w.records()[0].event else {
        panic!("the first event creates the run");
    };
    assert_eq!(*entry, None);
}

// ---- a publisher that does nothing

#[test]
fn a_run_told_not_to_publish_ends_done_and_says_so() {
    let w = World::entering("no-publish", fixture(), "prepare");
    timed(&w);
    let seams = Seams {
        publisher: &NoPublisher,
        ..w.seams()
    };
    let drive = || {
        Driver::open(&w.factory, w.store.clone(), seams)
            .unwrap()
            .drive()
            .unwrap()
    };
    assert_eq!(drive(), Progress::Waiting);
    w.answer_gate("merge", "merge", None);
    assert_eq!(drive(), Progress::Done);
    assert_eq!(w.state().status, Status::Done);
    assert!(w.publisher.calls().is_empty());
    let result = fs::read_to_string(w.store.dir().join("result.md")).unwrap();
    assert!(
        result.contains("Published: nothing: the run was told not to publish; "),
        "{result}"
    );
}

// ---- a run's numbers

#[test]
fn numbers_of_a_run_that_waits_at_a_gate_then_is_done() {
    let w = World::entering("numbers", fixture(), "prepare");
    timed(&w);
    w.commands.then("./gradlew check", false, "it failed");

    assert_eq!(w.drive(), Progress::Waiting);
    let numbers = runtime::numbers(&w.state(), &w.records());
    assert_eq!(numbers.ending, Ending::Waiting(vec![ItemKind::Gate]));
    // `build` and `verify-build` each started a second time after the failed check.
    assert_eq!(w.launcher.stage("build").len(), 2);
    assert_eq!(w.launcher.stage("verify-build").len(), 2);
    assert_eq!(numbers.restarts, 2);
    assert_eq!(numbers.escalations, 0);
    let starts = w.launcher.calls().len();
    assert_eq!(numbers.spent.usd, 0.25 * starts as f64);
    assert_eq!(numbers.spent.turns, 4 * starts as u64);
    assert_eq!(numbers.minutes, 1.5 * starts as f64);
    assert_eq!(numbers.without_time, 0);
    assert_eq!(numbers.addons.len(), starts);
    assert_eq!(
        numbers.addons[0],
        StartAddons {
            stage: "prepare".into(),
            round: 1,
            launch: 1,
            addons: Vec::new(),
            documents: None,
        }
    );

    w.answer_gate("merge", "merge", None);
    assert_eq!(w.drive(), Progress::Done);
    let numbers = runtime::numbers(&w.state(), &w.records());
    assert_eq!(numbers.ending, Ending::Done);
    // result.md shows the same cost the numbers give.
    let result = fs::read_to_string(w.store.dir().join("result.md")).unwrap();
    assert!(
        result.contains(&format!("Cost: {}\n", numbers.spent)),
        "{result}"
    );
}

#[test]
fn numbers_count_escalations_and_every_start_after_a_stages_first() {
    let w = World::new("numbers-escalated");
    w.deliver(0.8);
    for _ in 0..3 {
        w.launcher.then("verify-build", |_| exit(2));
    }

    assert_eq!(w.drive(), Progress::Waiting);
    let numbers = runtime::numbers(&w.state(), &w.records());
    assert_eq!(numbers.ending, Ending::Waiting(vec![ItemKind::Escalation]));
    assert_eq!(numbers.escalations, 1);
    assert_eq!(numbers.restarts, 2, "verify-build started three times");
    // The foreman's choice at the start is a start with a cost, not a stage start.
    let starts = w.launcher.calls().len();
    assert_eq!(numbers.spent.usd, 0.25 * starts as f64);
    assert_eq!(numbers.addons.len(), starts - 1);
}

#[test]
fn numbers_of_a_failed_run() {
    let w = World::entering("numbers-failed", fixture(), "prepare");
    timed(&w);
    for _ in 0..3 {
        w.launcher.then("verify-build", |_| exit(2));
    }
    assert_eq!(w.drive(), Progress::Waiting);
    let escalation = w.only(ItemKind::Escalation);
    w.answer(&escalation.id, "stop", None);
    assert_eq!(w.drive(), Progress::Failed);
    let numbers = runtime::numbers(&w.state(), &w.records());
    assert_eq!(numbers.ending, Ending::Failed);
    assert_eq!(numbers.escalations, 1);
}
