use std::path::Path;

use serde_json::{Value, json};

use super::*;
use crate::state::rebuild;

fn blueprint() -> Blueprint {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../profile/spec/open-factory-profile/examples/flock-factory");
    profile::load(&dir)
        .factory
        .expect("the example loads")
        .blueprint
}

fn created() -> Value {
    json!({
        "type": "run-created", "id": "r", "ticket": "SR-1", "branch": "b", "input": "x",
        "factory": { "ref": "f", "name": "f", "version": "1" },
    })
}

fn followed(stage: Option<&str>, to: &[&str]) -> Value {
    json!({ "type": "edges-followed", "stage": stage, "round": 1, "to": to, "causes": [] })
}

fn started(stage: &str, round: u64) -> Value {
    json!({
        "type": "stage-started", "stage": stage, "worker": "w", "round": round, "launch": 1,
        "session": "s", "mode": "start",
    })
}

fn exited(stage: &str, round: u64, millis: u64) -> Value {
    json!({
        "type": "worker-exited", "stage": stage, "round": round, "launch": 1, "session": "s",
        "exit_code": 0, "is_error": false, "timed_out": false, "cost_usd": 1.0, "turns": 3,
        "millis": millis, "command_line": null, "outcome": { "status": "done", "summary": "" },
    })
}

fn checked(stage: &str, millis: u64, passed: bool) -> Value {
    json!({
        "type": "checks-evaluated", "stage": stage, "round": 1, "purpose": "checks",
        "results": [{ "check": "run: ./gradlew check", "passed": passed, "detail": "", "millis": millis }],
    })
}

/// Up to build and acceptance-tests running beside each other since 10:02.
fn parallel() -> Vec<(&'static str, Value)> {
    vec![
        ("10:00:00", created()),
        (
            "10:00:00",
            json!({ "type": "run-started", "base": "a", "head": "a" }),
        ),
        ("10:00:00", followed(None, &["prepare"])),
        ("10:00:00", started("prepare", 1)),
        ("10:02:00", exited("prepare", 1, 120_000)),
        (
            "10:02:00",
            followed(Some("prepare"), &["build", "acceptance-tests"]),
        ),
        ("10:02:00", started("build", 1)),
        ("10:02:00", started("acceptance-tests", 1)),
    ]
}

/// The build fails its check at 10:15 and starts again.
fn sent_back() -> Vec<(&'static str, Value)> {
    let mut events = parallel();
    events.extend([
        ("10:10:00", exited("build", 1, 480_000)),
        ("10:10:00", exited("acceptance-tests", 1, 180_000)),
        ("10:10:00", followed(Some("build"), &["verify-build"])),
        (
            "10:10:00",
            followed(Some("acceptance-tests"), &["verify-build"]),
        ),
        ("10:10:00", started("verify-build", 1)),
        ("10:11:00", exited("verify-build", 1, 60_000)),
        ("10:15:00", checked("verify-build", 240_000, false)),
        (
            "10:15:00",
            json!({
                "type": "stage-failed", "stage": "verify-build", "round": 1, "to": "build",
                "causes": [{
                    "kind": "check-failed", "stage": "verify-build", "round": 1,
                    "check": "run: ./gradlew check", "detail": "",
                }],
            }),
        ),
    ]);
    events
}

fn at(time: &str) -> u64 {
    millis(&format!("2026-12-24T{time}Z")).unwrap()
}

fn look(events: &[(&str, Value)]) -> Look {
    let read = |(at, event): &(&str, Value)| -> Record {
        let mut event = event.clone();
        event["at"] = json!(format!("2026-12-24T{at}Z"));
        serde_json::from_value(event).unwrap()
    };
    let events: Vec<Record> = events.iter().map(read).collect();
    let run = rebuild(events.iter().map(|record| &record.event)).unwrap();
    let open = run.open_items().cloned().collect();
    Look { events, run, open }
}

fn rows(events: &[(&str, Value)], now: &str) -> Vec<Row> {
    let moment = Moment {
        now: at(now),
        driven: true,
        ended: BTreeMap::new(),
    };
    flow(&blueprint(), &look(events), &moment)
}

fn names(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|row| row.stage.as_str()).collect()
}

fn of<'a>(rows: &'a [Row], stage: &str) -> &'a Row {
    rows.iter().find(|row| row.stage == stage).unwrap()
}

#[test]
fn an_outline_has_every_stage_and_says_where_it_leads() {
    let blueprint = blueprint();
    let rows = outline(&blueprint);
    assert_eq!(rows.len(), blueprint.stages.len());
    assert_eq!(of(&rows, "build").beside, Beside::Among);
    assert_eq!(of(&rows, "acceptance-tests").beside, Beside::Last);
    assert_eq!(of(&rows, "prepare").beside, Beside::Alone);
    assert_eq!(
        of(&rows, "verify-build").note,
        "waits for build and acceptance-tests; or back to build"
    );
    assert_eq!(
        of(&rows, "qa-run").note,
        "then review-light or review-full; or back to build"
    );
    assert_eq!(
        of(&rows, "ticket").note,
        "may ask you questions; asks you: approve"
    );
}

#[test]
fn stages_beside_each_other_each_have_their_own_time() {
    let rows = rows(&parallel(), "10:05:00");
    assert!(!names(&rows).contains(&"ticket"), "the route not taken");
    let (build, tests) = (of(&rows, "build"), of(&rows, "acceptance-tests"));
    assert_eq!((build.mark, tests.mark), (Mark::Running, Mark::Running));
    assert_eq!((build.spent, tests.spent), (180_000, 180_000));
    let prepare = of(&rows, "prepare");
    assert_eq!((prepare.mark, prepare.spent), (Mark::Passed, 120_000));
    // Either review can still come.
    assert!(names(&rows).contains(&"review-light") && names(&rows).contains(&"review-full"));
}

#[test]
fn a_worker_that_ended_beside_another_stops_counting() {
    let moment = Moment {
        now: at("10:08:00"),
        driven: true,
        ended: BTreeMap::from([("acceptance-tests".to_string(), at("10:05:00"))]),
    };
    let rows = flow(&blueprint(), &look(&parallel()), &moment);
    let tests = of(&rows, "acceptance-tests");
    assert_eq!((tests.mark, tests.spent), (Mark::Ended, 180_000));
    assert_eq!(tests.note, "ended, waits for build");
    assert_eq!(of(&rows, "build").spent, 360_000);
}

#[test]
fn recorded_together_they_still_took_their_own_time() {
    let rows = rows(&sent_back(), "10:15:00");
    let tests = of(&rows, "acceptance-tests");
    assert_eq!(
        tests.spans,
        [Span {
            from: at("10:02:00"),
            to: at("10:05:00"),
            kind: Kind::Work
        }]
    );
}

#[test]
fn going_back_is_said_on_the_stage_that_failed() {
    let mut events = sent_back();
    let due = rows(&events, "10:15:01");
    let build = of(&due, "build");
    assert_eq!((build.mark, build.round), (Mark::Running, 2), "due already");
    assert_eq!(build.spent, 480_000);

    events.push(("10:15:00", started("build", 2)));
    let rows = rows(&events, "10:16:00");
    let build = of(&rows, "build");
    assert_eq!((build.mark, build.round), (Mark::Running, 2));
    assert_eq!(build.spent, 540_000, "both rounds");
    let verify = of(&rows, "verify-build");
    assert_eq!(
        (verify.mark, verify.spent),
        (Mark::Failed, 300_000),
        "its worker and its check"
    );
    assert_eq!(verify.note, "./gradlew check failed, back to build");
}

#[test]
fn a_check_that_runs_counts_after_its_worker() {
    let mut events = sent_back();
    events.truncate(events.len() - 2);
    let rows = rows(&events, "10:13:00");
    let verify = of(&rows, "verify-build");
    assert_eq!(
        (verify.mark, verify.note.as_str()),
        (Mark::Running, "checking")
    );
    assert_eq!(verify.spent, 180_000);
}

#[test]
fn time_a_person_takes_is_shown_and_not_counted() {
    let events = [
        ("10:00:00", created()),
        (
            "10:00:00",
            json!({ "type": "run-started", "base": "a", "head": "a" }),
        ),
        ("10:00:00", followed(None, &["ticket"])),
        ("10:00:00", started("ticket", 1)),
        ("10:01:00", exited("ticket", 1, 60_000)),
        (
            "10:01:00",
            json!({
                "type": "item-opened", "id": "r.1", "kind": "gate", "stage": "ticket", "round": 1,
                "launch": 1, "gate": "approve", "prompt": "?", "answers": ["approved", "revise"],
                "evidence": "", "answer": null,
            }),
        ),
    ];
    let rows = rows(&events, "10:31:00");
    assert_eq!(names(&rows), ["ticket"]);
    let ticket = &rows[0];
    assert_eq!((ticket.mark, ticket.spent), (Mark::NeedsYou, 60_000));
    assert_eq!(ticket.note, "needs you: approve");
    let waited = ticket.spans.last().unwrap();
    assert_eq!(
        (waited.kind, waited.to - waited.from),
        (Kind::Person, 1_800_000)
    );
}

#[test]
fn without_a_driver_nothing_runs() {
    let moment = Moment {
        now: at("12:00:00"),
        ..Moment::default()
    };
    let rows = flow(&blueprint(), &look(&parallel()), &moment);
    let build = of(&rows, "build");
    assert_eq!((build.mark, build.spent), (Mark::Stopped, 0));
}

#[test]
fn a_finished_run_shows_only_where_it_was() {
    let mut events = sent_back();
    events.push((
        "10:16:00",
        json!({ "type": "run-failed", "reason": "stopped" }),
    ));
    assert_eq!(
        names(&rows(&events, "18:00:00")),
        ["prepare", "build", "acceptance-tests", "verify-build"]
    );
}
