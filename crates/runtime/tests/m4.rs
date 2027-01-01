//! Milestone M4 in the runtime: the quiet point's check, stopping on request, who a worker
//! is, the review in every input, and the pull request's text.

mod common;

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{FakeProcesses, OWN_PID, World, done, exit, questions};
use runtime::{
    AnswerSource, ItemKind, Phase, Progress, Status, find_worker, find_worker_patiently,
    review_input, sign,
};
use serde_json::{Value, json};

// ---- the quiet point

#[test]
fn a_stage_that_writes_outside_its_rules_fails_and_starts_again_with_the_paths() {
    let w = World::new("outside");
    w.launcher.choose("ticket");
    w.write_rules.allow("ticket-writer", "docs/tickets/");
    let ws = w.workspace.clone();
    w.launcher.then("ticket", move |_| {
        ws.write("docs/tickets/T-1.md");
        ws.write("src/Main.kt");
        done("wrote code too")
    });
    let ws = w.workspace.clone();
    w.launcher.then("ticket", move |_| {
        ws.write("docs/tickets/T-1.md");
        done("tickets written")
    });

    assert_eq!(w.drive(), Progress::Waiting);

    let rejected = w.of("work-rejected");
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0]["stages"], json!(["ticket"]));
    assert_eq!(rejected[0]["paths"], json!(["src/Main.kt"]));
    assert_eq!(rejected[0]["moved"], Value::Null);
    assert_eq!(w.workspace.restores(), 1, "back at the last commit");
    let failed = w.of("stage-failed");
    assert_eq!(failed[0]["stage"], "ticket");
    assert_eq!(failed[0]["to"], "ticket");

    let ticket = w.launcher.stage("ticket");
    assert_eq!(ticket.len(), 2);
    assert_eq!(ticket[1].round, 2, "it counts as a round");
    assert!(
        ticket[1].input.contains("- src/Main.kt"),
        "{}",
        ticket[1].input
    );
    assert!(
        ticket[1].input.contains("no write rule"),
        "{}",
        ticket[1].input
    );

    // Only the second round's work was committed.
    let commits = w.workspace.commits();
    assert_eq!(commits.len(), 1);
    assert!(commits[0].0.ends_with("ticket 2"), "{commits:?}");
    w.only(ItemKind::Gate);
}

#[test]
fn a_path_only_the_other_parallel_stage_may_write_is_covered() {
    let w = World::new("parallel-covered");
    w.deliver(0.8);
    w.write_rules.allow("builder", "src/main/");
    w.write_rules.allow("qa", "src/acceptanceTest/");
    let ws = w.workspace.clone();
    w.launcher.then("build", move |_| {
        ws.write("src/main/Price.kt");
        ws.write("src/acceptanceTest/PriceTest.kt");
        done("built, and wrote a test")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    assert!(w.of("work-rejected").is_empty());
    assert_eq!(w.round("build"), 1);
    let (message, _) = &w.workspace.commits()[1];
    assert!(message.contains("build") && message.contains("acceptance-tests"));
}

#[test]
fn a_path_neither_parallel_stage_may_write_fails_both() {
    let w = World::new("parallel-uncovered");
    w.deliver(0.8);
    w.write_rules.allow("builder", "src/main/");
    w.write_rules.allow("qa", "src/acceptanceTest/");
    let ws = w.workspace.clone();
    w.launcher.then("acceptance-tests", move |_| {
        ws.write("src/acceptanceTest/PriceTest.kt");
        ws.write("build.gradle.kts");
        done("tests, and the build file")
    });

    assert_eq!(w.drive(), Progress::Waiting);

    let rejected = w.of("work-rejected");
    assert_eq!(rejected.len(), 1);
    let mut stages: Vec<&str> = rejected[0]["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    stages.sort();
    assert_eq!(stages, ["acceptance-tests", "build"]);
    assert_eq!(rejected[0]["paths"], json!(["build.gradle.kts"]));
    for stage in ["build", "acceptance-tests"] {
        let calls = w.launcher.stage(stage);
        assert_eq!(calls.len(), 2, "{stage}");
        assert_eq!(calls[1].round, 2, "{stage}");
        assert!(calls[1].input.contains("build.gradle.kts"), "{stage}");
    }
    assert_eq!(
        w.launcher.stage("verify-build").len(),
        1,
        "the join ran once"
    );
    w.only(ItemKind::Gate);
}

#[test]
fn who_solves_a_conflict_may_change_what_conflicts_and_nothing_else_of_another() {
    let w = World::new("conflict-covered");
    w.deliver(0.8);
    w.launcher.changes_nothing("verify-build");
    let (code, test) = ("src/main/Price.kt", "src/acceptanceTest/PriceTest.kt");
    assert_eq!(w.drive(), Progress::Waiting);
    w.answer(&w.only(ItemKind::Gate).id, "merge", None);
    assert_eq!(w.drive(), Progress::Done);
    let (rounds, tested) = (w.round("build"), w.round("acceptance-tests"));

    // As `send_back` records it once the merge is there.
    let conflicted = json!({
        "at": "2026-12-30T10:00:00Z", "type": "conflicted", "branch": "main", "commit": "m1",
        "head": w.workspace.current(), "stage": "build", "paths": [code, test], "says": "CONFLICT",
    });
    let log = w.store.dir().join("events.jsonl");
    let mut events = std::fs::read_to_string(&log).unwrap();
    events.push_str(&format!("{conflicted}\n"));
    std::fs::write(&log, events).unwrap();

    w.write_rules.allow("builder", "src/main/");
    w.write_rules.allow("qa", "src/acceptanceTest/");
    let ws = w.workspace.clone();
    w.launcher.then("build", move |_| {
        ws.write(test);
        ws.write("src/acceptanceTest/OtherTest.kt");
        done("solved it, and one more")
    });
    let ws = w.workspace.clone();
    w.launcher.then("build", move |_| {
        ws.write(code);
        ws.write(test);
        done("solved it")
    });
    assert_eq!(w.resume(), Progress::Waiting);

    let rejected = w.of("work-rejected");
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert_eq!(
        rejected[0]["paths"],
        json!(["src/acceptanceTest/OtherTest.kt"])
    );
    let builds = w.launcher.stage("build");
    for build in &builds[builds.len() - 2..] {
        assert_eq!(build.solves, [code, test]);
        assert!(build.input.contains("changed the same code"));
    }
    assert_eq!(w.round("build"), rounds + 2);
    assert_eq!(w.round("acceptance-tests"), tested, "one worker solves it");
    // Everything behind the builder runs again, and knows what to look at.
    let reviews = w.launcher.stage("review-full");
    let last = &reviews.last().unwrap().input;
    assert!(last.contains("## Conflicts that were solved"), "{last}");
    assert!(!last.contains("changed the same code\n\nThe run was done"));
    let state = w.state();
    assert!(!state.conflicted && state.failing.is_empty());
    assert_eq!(state.base.as_deref(), Some("m1"));
    assert_eq!(w.review.view()["diff"]["base"], "m1");
    w.only(ItemKind::Gate);
}

#[test]
fn a_worker_that_moves_the_head_fails_and_the_branch_goes_back() {
    let w = World::new("head-moved");
    w.launcher.choose("ticket");
    let ws = w.workspace.clone();
    w.launcher.then("ticket", move |_| {
        ws.commit_behind();
        done("committed it myself")
    });

    assert_eq!(w.drive(), Progress::Waiting);

    let rejected = w.of("work-rejected");
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0]["moved"], "c1000");
    assert_eq!(rejected[0]["paths"], json!([]));
    assert_eq!(w.workspace.resets(), ["c0"]);
    let ticket = w.launcher.stage("ticket");
    assert_eq!(ticket[1].round, 2);
    assert!(
        ticket[1].input.contains("Workers never commit"),
        "{}",
        ticket[1].input
    );
    assert_eq!(w.state().head.as_deref(), Some("c1"));
    w.only(ItemKind::Gate);
}

// ---- stopping

#[test]
fn a_stop_request_ends_the_batch_and_resume_goes_on_in_the_same_rounds() {
    let w = World::new("stop");
    w.deliver(0.8);
    let flag = Arc::new(AtomicBool::new(false));
    w.processes.alive(4242, "then");
    let set = flag.clone();
    w.launcher.then("build", move |request| {
        fs::write(request.pid_file(), r#"{"pid":4242,"started":"then"}"#).unwrap();
        set.store(true, Ordering::SeqCst);
        // Long enough for the driver to see the flag and end this worker's group.
        std::thread::sleep(Duration::from_millis(500));
        exit(143)
    });
    // Ended well, but in a batch that was stopped.
    w.launcher
        .then("acceptance-tests", |_| done("tests written"));

    let mut driver = w.driver();
    driver.stop_when(&flag);
    assert_eq!(driver.drive().unwrap(), Progress::Interrupted);
    drop(driver);
    w.check_snapshot();

    assert_eq!(w.processes.ended(), [4242]);
    let interrupted = w.of("interrupted");
    assert_eq!(interrupted[0]["requested"], true);
    let exits = w.of("worker-exited");
    let tests = exits
        .iter()
        .find(|e| e["stage"] == "acceptance-tests")
        .unwrap();
    assert_eq!(tests["exit_code"], 0, "what it returned is kept");
    assert_eq!(tests["outcome"]["status"], "interrupted");
    assert!(!w.store.dir().join("lock").exists());
    assert_eq!(w.state().stages["build"].phase, Phase::Stopped);

    assert_eq!(w.resume(), Progress::Waiting);
    for stage in ["build", "acceptance-tests"] {
        let calls = w.launcher.stage(stage);
        assert_eq!(calls.len(), 2, "{stage}");
        assert_eq!(calls[1].round, 1, "{stage}: the same round");
    }
    w.only(ItemKind::Gate);
}

/// A machine that shuts down ends the check too: that says nothing about the code.
#[test]
fn a_check_that_was_ended_is_run_again_and_fails_nothing() {
    let w = World::new("check-ended");
    w.deliver(0.8);
    w.commands.interrupted("./gradlew check");

    assert_eq!(w.drive(), Progress::Interrupted);
    w.check_snapshot();
    assert!(w.of("checks-evaluated").is_empty());
    assert!(w.of("stage-failed").is_empty());
    assert!(!w.store.dir().join("lock").exists());
    let log = fs::read_to_string(w.store.dir().join("checks/verify-build-1.log")).unwrap();
    assert!(log.ends_with("half a line\n-- interrupted\n"), "{log}");

    assert_eq!(w.resume(), Progress::Waiting);
    assert_eq!(w.commands.calls().len(), 2);
    assert_eq!(w.round("build"), 1);
    assert_eq!(w.launcher.stage("verify-build").len(), 1);
    w.only(ItemKind::Gate);
}

/// Its exit code need not say so: a build tool that is told to stop may just fail.
#[test]
fn a_check_that_fails_while_the_driver_stops_is_run_again() {
    let w = World::new("check-stop");
    w.deliver(0.8);
    let flag = Arc::new(AtomicBool::new(false));
    w.commands.stops(&flag);
    w.commands.then("./gradlew check", false, "stopped\n");

    let mut driver = w.driver();
    driver.stop_when(&flag);
    assert_eq!(driver.drive().unwrap(), Progress::Interrupted);
    drop(driver);
    assert!(w.of("checks-evaluated").is_empty());

    assert_eq!(w.resume(), Progress::Waiting);
    assert_eq!(w.round("build"), 1);
}

#[test]
fn a_check_that_passes_while_the_driver_stops_has_passed() {
    let w = World::new("check-stop-passed");
    w.deliver(0.8);
    let flag = Arc::new(AtomicBool::new(false));
    w.commands.stops(&flag);

    let mut driver = w.driver();
    driver.stop_when(&flag);
    assert_eq!(driver.drive().unwrap(), Progress::Interrupted);
    drop(driver);

    assert_eq!(w.resume(), Progress::Waiting);
    assert_eq!(w.commands.calls().len(), 1);
}

#[test]
fn a_stop_request_while_the_foreman_chooses_asks_it_again_after_resume() {
    let w = World::new("stop-choice");
    let flag = Arc::new(AtomicBool::new(false));
    let set = flag.clone();
    w.launcher.choose_with(move |_| {
        set.store(true, Ordering::SeqCst);
        common::choice("ticket")
    });
    w.launcher.choose("ticket");

    let mut driver = w.driver();
    driver.stop_when(&flag);
    assert_eq!(driver.drive().unwrap(), Progress::Interrupted);
    drop(driver);
    let exited = w.of("choice-exited");
    assert_eq!(exited[0]["interrupted"], true);
    assert_eq!(exited[0]["accepted"], false);
    assert!(w.launcher.stage("ticket").is_empty());

    assert_eq!(w.resume(), Progress::Waiting);
    assert_eq!(w.launcher.choices().len(), 2);
    w.only(ItemKind::Gate);
}

#[test]
fn a_stop_request_at_a_gate_releases_the_lock() {
    let w = World::new("stop-gate");
    w.launcher.choose("ticket");
    let flag = AtomicBool::new(false);
    let mut driver = w.driver();
    driver.stop_when(&flag);
    let mut waited = 0;
    let progress = driver
        .drive_while(&mut |_| {
            waited += 1;
            flag.store(true, Ordering::SeqCst);
            true
        })
        .unwrap();
    assert_eq!(progress, Progress::Interrupted);
    drop(driver);
    assert_eq!(waited, 1);
    assert!(!w.store.dir().join("lock").exists());
    assert_eq!(w.state().status, Status::Waiting);
    assert!(w.of("interrupted").is_empty(), "no worker was running");
}

// ---- who a worker is

#[test]
fn a_worker_is_found_up_the_process_tree_and_nothing_else_is() {
    let (w, repo) = World::in_repo("identity");
    w.launcher.choose_with(|request| {
        fs::write(request.pid_file(), r#"{"pid":30,"started":"foreman"}"#).unwrap();
        common::choice("ticket")
    });
    let found = Arc::new(Mutex::new(Vec::new()));
    let seen = found.clone();
    w.launcher.then("ticket", move |request| {
        fs::write(request.pid_file(), r#"{"pid":40,"started":"worker"}"#).unwrap();
        let mut seen = seen.lock().unwrap();
        // A shell under the worker, under it this command.
        let inside = FakeProcesses::new();
        inside.child(40, "worker", 2);
        inside.child(50, "shell", 40);
        inside.child(OWN_PID, "boot", 50);
        seen.push(find_worker(&repo, &inside).unwrap());
        // The pid was reused by another process.
        let reused = FakeProcesses::new();
        reused.child(40, "later", 2);
        reused.child(OWN_PID, "boot", 40);
        seen.push(find_worker(&repo, &reused).unwrap());
        // A process outside every worker's tree.
        let outside = FakeProcesses::new();
        outside.child(OWN_PID, "boot", 7);
        outside.child(7, "terminal", 1);
        seen.push(find_worker(&repo, &outside).unwrap());
        // Under the foreman, which is no stage's worker.
        let foreman = FakeProcesses::new();
        foreman.child(30, "foreman", 2);
        foreman.child(OWN_PID, "boot", 30);
        seen.push(find_worker(&repo, &foreman).unwrap());
        // The launcher's first record, before `ps` gave the start time.
        fs::write(request.pid_file(), r#"{"pid":40}"#).unwrap();
        seen.push(find_worker(&repo, &inside).unwrap());
        // No record yet: the patient look waits for it, the plain one doesn't.
        fs::remove_file(request.pid_file()).unwrap();
        seen.push(find_worker(&repo, &inside).unwrap());
        let pid_file = request.pid_file();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            fs::write(pid_file, r#"{"pid":40,"started":"worker"}"#).unwrap();
        });
        seen.push(find_worker_patiently(&repo, &inside).unwrap());
        writer.join().unwrap();
        let since = std::time::Instant::now();
        seen.push(find_worker_patiently(&repo, &outside).unwrap());
        assert!(since.elapsed() < std::time::Duration::from_secs(1));
        done("tickets written")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    let found = found.lock().unwrap();
    let worker = found[0].as_ref().expect("the worker is found");
    assert_eq!(worker.run, "run-1");
    assert_eq!(worker.stage, "ticket");
    assert_eq!(worker.round, 1);
    assert_eq!(worker.pid, 40);
    assert_eq!(found[1], None);
    assert_eq!(found[2], None);
    assert_eq!(found[3], None);
    assert_eq!(found[4].as_ref(), Some(worker));
    assert_eq!(found[5], None);
    assert_eq!(found[6].as_ref(), Some(worker));
    assert_eq!(found[7], None);
}

#[test]
fn sign_replaces_whatever_the_worker_said_about_itself() {
    let mut comment = json!({
        "eid": "mine", "type": "comment", "at": "2000-01-01T00:00:00Z",
        "actor": { "name": "sjors", "type": "human", "role": "owner" },
        "comment": { "id": "c-1", "body": "Fine.", "author": { "name": "sjors", "type": "human" },
                     "timestamp": "2000-01-01T00:00:00Z",
                     "tags": [{ "id": "noise", "by": "sjors", "value": 0.1 }] }
    });
    sign(&mut comment, "reviewer", "1.2.0", "2026-12-18T10:00:00Z").unwrap();
    assert_eq!(
        comment,
        json!({
            "eid": "mine", "type": "comment", "at": "2026-12-18T10:00:00Z",
            "actor": { "name": "reviewer", "type": "agent", "version": "1.2.0" },
            "comment": { "id": "c-1", "body": "Fine.",
                         "tags": [{ "id": "noise", "by": "reviewer@1.2.0", "value": 0.1 }] }
        })
    );
    let mut tag = json!({ "type": "tag", "target": "diff", "tag": { "id": "risk", "by": "x@9", "value": 0.2 } });
    sign(&mut tag, "risk", "1.0.0", "2026-12-18T10:00:00Z").unwrap();
    assert_eq!(tag["tag"]["by"], "risk@1.0.0");
    let mut review = json!({ "type": "review",
        "review": { "id": "r", "head": "h", "verdict": "APPROVE", "author": { "name": "x" }, "submitted_at": "2000-01-01T00:00:00Z" } });
    sign(&mut review, "reviewer", "1.0.0", "2026-12-18T10:00:00Z").unwrap();
    assert_eq!(
        review["review"],
        json!({ "id": "r", "head": "h", "verdict": "APPROVE" })
    );
    let mut definition = json!({ "type": "define_tag", "tag": { "id": "risk", "description": "d", "defined_by": "x" } });
    sign(&mut definition, "risk", "1.0.0", "2026-12-18T10:00:00Z").unwrap();
    assert_eq!(definition["tag"]["defined_by"], "risk@1.0.0");
    // An untag keeps a `by` of the worker's own, of any version; another becomes its own.
    for (by, signed) in [
        ("risk@0.9", "risk@0.9"),
        ("risk", "risk"),
        ("qa@1", "risk@1.0.0"),
        ("riskier", "risk@1.0.0"),
    ] {
        let mut untag =
            json!({ "type": "untag", "target": "diff", "tag": { "id": "risk", "by": by } });
        sign(&mut untag, "risk", "1.0.0", "2026-12-18T10:00:00Z").unwrap();
        assert_eq!(untag["tag"]["by"], signed, "{by}");
    }
    assert!(sign(&mut json!([1]), "risk", "1.0.0", "now").is_err());
}

// ---- the review in every input

#[test]
fn every_stage_start_gets_the_review_so_far() {
    let w = World::new("review-input");
    w.deliver(0.8);
    let review = w.review.clone();
    w.launcher.then("qa-run", move |_| {
        review.write(
            "qa",
            json!({ "type": "comment", "comment": { "id": "c-bug", "kind": "issue", "blocking": true,
                    "path": "src/Price.kt", "side": "RIGHT", "line": 12, "body": "Price is negative." } }),
        );
        review.write(
            "builder",
            json!({ "type": "comment", "comment": { "id": "c-why", "reply_to": "c-bug", "body": "Which input?" } }),
        );
        review.write(
            "qa",
            json!({ "type": "comment", "comment": { "id": "c-done", "kind": "note", "body": "Closed one." } }),
        );
        review.write(
            "qa",
            json!({ "type": "status", "comment": "c-done", "status": "resolved" }),
        );
        done("found a bug")
    });

    assert_eq!(w.drive(), Progress::Waiting);

    let prepare = &w.launcher.stage("prepare")[0].input;
    assert!(
        prepare.contains("## Review so far\n\nNothing in the review yet: no tags on the diff and no open threads.\n\n## After you end\n"),
        "{prepare}"
    );
    let qa = &w.launcher.stage("qa-run")[0].input;
    // The risk stage changes no files, so its tag is of the head `qa-run` starts on.
    assert!(qa.contains("- `risk` 0.8 by risk@1.0.0\n"), "{qa}");
    assert!(qa.contains("Open threads: 0"), "{qa}");

    // The blocking thread sent the run back to build: its input has the thread with its reply,
    // and not the closed one.
    let build = &w.launcher.stage("build")[1].input;
    assert!(
        build.contains(
            "Open threads: 1\n\n- `c-bug`, blocking, issue, at src/Price.kt:12, by qa@1.0.0:\n  Price is negative.\n  - reply `c-why` by builder@1.0.0:\n    Which input?\n"
        ),
        "{build}"
    );
    assert!(!build.contains("c-done"), "{build}");
    let input_file = fs::read_to_string(w.store.dir().join("workers/build-2/input.md")).unwrap();
    assert_eq!(&input_file, build);
}

#[test]
fn the_review_in_the_input_counts_grades_apart_from_open_threads() {
    let actor = |name: &str| json!({ "name": name, "type": "agent", "version": "1.0.0" });
    let events = [
        json!({ "eid": "d", "type": "diff", "at": "2026-12-18T10:00:00Z", "actor": actor("f"),
            "diff": { "base": "a", "head": "b" } }),
        json!({ "eid": "e1", "type": "comment", "at": "2026-12-18T10:00:01Z", "actor": actor("risk"),
            "comment": { "id": "g1", "body": "", "path": "src/Price.kt", "side": "RIGHT", "line": 3,
                "tags": [{ "id": "risk", "by": "risk@1.0.0", "value": 0.7, "reason": "touches money" }] } }),
        json!({ "eid": "e2", "type": "comment", "at": "2026-12-18T10:00:02Z", "actor": actor("qa"),
            "comment": { "id": "c1", "kind": "nitpick", "blocking": false, "body": "Rename." } }),
    ];
    let log: String = events.iter().map(|event| format!("{event}\n")).collect();
    let text = review_input(&log);
    assert!(
        text.contains(
            "Grades: 1\n\n- `g1`, at src/Price.kt:3, by risk@1.0.0:\n  tag `risk` 0.7 by risk@1.0.0: touches money\n\nOpen threads: 1\n\n- `c1`, not blocking, nitpick, on the whole diff, by qa@1.0.0:\n  Rename.\n"
        ),
        "{text}"
    );
}

#[test]
fn the_review_in_the_input_is_bounded() {
    let mut log = String::from(
        r#"{"eid":"d","type":"diff","at":"2026-12-18T10:00:00Z","actor":{"name":"f","type":"agent"},"diff":{"base":"a","head":"b"}}"#,
    );
    log.push('\n');
    for n in 0..60 {
        let body = if n == 0 {
            "x".repeat(5000)
        } else {
            format!("issue {n}")
        };
        let event = json!({ "eid": format!("e{n}"), "type": "comment", "at": "2026-12-18T10:00:01Z",
            "actor": { "name": "qa", "type": "agent" },
            "comment": { "id": format!("c{n}"), "body": body, "blocking": n == 59 } });
        log.push_str(&format!("{event}\n"));
    }
    let text = review_input(&log);
    assert!(
        text.contains("Open threads: 60\n\n- `c59`, blocking"),
        "{text}"
    );
    assert!(text.contains("… and 10 more open threads, not shown here."));
    assert!(text.contains(&format!("{}…", "x".repeat(runtime::REVIEW_BODY_CHARS))));
    assert!(!text.contains(&"x".repeat(runtime::REVIEW_BODY_CHARS + 1)));
    assert_eq!(
        review_input(""),
        "\n## Review so far\n\nNothing in the review yet.\n"
    );
}

// ---- the pull request

#[test]
fn the_pull_request_has_the_ticket_the_summaries_the_checks_and_the_review() {
    let w = World::with("pull-request", common::fixture(), Some("PRICE-7"));
    w.deliver(0.8);
    w.commands.then("./gradlew check", false, "1 test failed\n");
    let review = w.review.clone();
    w.launcher.then("review-full", move |_| {
        review.write(
            "reviewer",
            json!({ "type": "review", "review": { "id": "r-1", "head": "c4", "verdict": "APPROVE" } }),
        );
        review.write(
            "reviewer",
            json!({ "type": "comment", "comment": { "id": "c-nit", "kind": "nit", "blocking": false, "body": "Rename." } }),
        );
        review.write(
            "risk",
            json!({ "type": "comment", "comment": { "id": "g-1", "body": "", "path": "src/Price.kt", "side": "RIGHT", "line": 3,
                "tags": [{ "id": "risk", "by": "risk@1.0.0", "value": 0.7 }] } }),
        );
        done("approved with a nit")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    w.answer_gate("merge", "merge", None);
    assert_eq!(w.drive(), Progress::Done);

    let published = w.publisher.calls();
    assert_eq!(published.len(), 1);
    let request = &published[0];
    assert_eq!(request.title, "PRICE-7: Add a price endpoint for a store.");
    assert_eq!(request.base, "c0");
    assert_eq!(request.head, w.workspace.current());
    assert_eq!(request.body_file, w.store.dir().join("result.md"));
    // `result.md` says what was published once that is known.
    let published = "Published: branch factory/run-1, pull request https://example.com/pr/1, \
                     review ref refs/orf/run-1.\n";
    let result = fs::read_to_string(&request.body_file).unwrap();
    assert!(
        result.contains(&format!("\n{published}\n## Stages")),
        "{result}"
    );
    let body = &request.body;
    // The last stage's summary comes first: for this factory, the pull request's description.
    assert!(
        body.starts_with("## Summary\n\nmerge done\n\n## Answers\n\n- `"),
        "{body}"
    );
    assert!(!body.contains("### `merge`"), "{body}");
    for part in [
        "## Stages\n\n",
        "### `build`, round 2\n\nbuild done\n",
        "### `review-full`, round 1\n\napproved with a nit\n",
        "## Checks\n\n- `verify-build`, round 1: `run: ./gradlew check` failed in 0 s\n- `verify-build`, round 2: `run: ./gradlew check` passed in 0 s\n",
        "- `verify-findings`, round 1: `orf: no-open-blocking` passed in 0 s\n",
        "| `review-full`, round 1 | 0.25 | 4 | 0.1 |\n",
        "\n## Denials\n\nNone.\n",
    ] {
        assert!(body.contains(part), "{part}\n---\n{body}");
    }
    let opened = &w.of("item-opened")[0];
    let answered = &w.of("item-answered")[0];
    let answers = format!(
        "\n## Answers\n\n- `{}`, gate `merge` of `{}`, round 1: merge — {}, from a terminal\n",
        opened["id"].as_str().unwrap(),
        opened["stage"].as_str().unwrap(),
        answered["at"].as_str().unwrap()
    );
    // The grade is no thread to answer, and it is of the head `review-full` saw: a later stage
    // moved the head, so it grades nothing now.
    let events = w.review.events();
    let grade = events
        .iter()
        .position(|e| e["comment"]["id"] == "g-1")
        .unwrap();
    assert!(events[grade..].iter().any(|e| e["type"] == "diff"));
    let review = "\n## Review\n\n- Verdicts: 1\n  - `r-1` by reviewer@1.0.0: APPROVE on `c4` (stale)\n\
                  - Open threads: 1, blocking: 0\n  \
                  - `c-nit` by reviewer@1.0.0, nit, not blocking, on the whole diff: Rename.\n\
                  - Grades: 0\n";
    assert!(result.contains(&format!("{answers}{review}")), "{result}");
    assert!(result.find("## Checks") < result.find("## Answers"));
    // The pull request has the answers above the fold, where whoever merges sees them.
    assert!(
        body.contains(&format!(
            "{answers}\n<details>\n<summary>Everything the run did</summary>\n\n## Run\n\n\
             Ticket: PRICE-7\nRun: run-1\n"
        )),
        "{body}"
    );
    assert!(body.contains(review), "{body}");
    let event = &w.of("published")[0];
    assert_eq!(event["pushed"], true);
    assert_eq!(event["pull_request"], "https://example.com/pr/1");
    // The result is named in the event, and the done run's worktree is gone; the branch has
    // the work, so it stays.
    assert_eq!(event["result"], json!(request.body_file));
    assert_eq!(w.workspace.finished(), [false]);
}

#[test]
fn the_result_has_every_summary_in_full_and_an_empty_branch_is_removed() {
    let w = World::new("result-in-full");
    // The ticket worker changes nothing.
    w.workspace.freeze();
    w.launcher.choose("ticket");
    let tickets = "Wrote two tickets:\n\nT-1: Show the price in euros.\nT-2: Round to cents.";
    w.launcher.then("ticket", move |_| done(tickets));
    assert_eq!(w.drive(), Progress::Waiting);
    w.answer_gate("approve", "approved", None);
    assert_eq!(w.drive(), Progress::Done);

    let result = fs::read_to_string(w.store.dir().join("result.md")).unwrap();
    assert!(
        result.starts_with(&format!(
            "## Summary\n\n{tickets}\n\n## Run\n\nRun: run-1\n"
        )),
        "{result}"
    );
    // No other stage ended, so the stages are only the table of what each start cost.
    assert!(
        result.contains(
            "\nRun: run-1\nCost: 0.50 USD, 8 turns\nIsolation: none\n\
             Published: branch factory/run-1, pull request https://example.com/pr/1, review ref refs/orf/run-1.\n\n\
             ## Stages\n\n\
             | Start | Cost (USD) | Turns | Minutes |\n|---|---|---|---|\n\
             | the foreman at the start | 0.25 | 4 | 0.0 |\n\
             | `ticket`, round 1 | 0.25 | 4 | 0.0 |\n\n## Checks\n"
        ),
        "{result}"
    );
    assert!(!result.contains("### `"), "no other stage: {result}");
    assert_eq!(w.workspace.finished(), [true], "the empty branch goes too");
    let event = &w.of("published")[0];
    assert_eq!(
        event["result"],
        json!(w.store.dir().join("result.md")),
        "{event}"
    );
}

#[test]
fn the_pull_request_lists_every_answer_with_its_source_in_order() {
    let w = World::new("pull-request-answers");
    w.launcher.choose("ticket");
    w.launcher.then("ticket", |_| {
        questions(&["Which stores?", "Which currency?"])
    });
    assert_eq!(w.drive(), Progress::Waiting);
    let open = w.open();
    let session = "0f3c9a2e-1b4d-4c8e-9f00-123456789abc";
    let room = AnswerSource::ControlRoom {
        session: session.into(),
    };
    let long = "x".repeat(250);
    runtime::answer(&w.store, &open[0].id, "Dutch\nstores", Some(&long), &room).unwrap();
    // An answer file from before answers had a source.
    fs::write(
        w.store.dir().join(format!("answers/{}.json", open[1].id)),
        json!({ "id": open[1].id, "answer": "EUR", "notes": null }).to_string(),
    )
    .unwrap();
    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Gate);
    w.answer(&gate.id, "approved", Some("Looks right."));
    assert_eq!(w.drive(), Progress::Done);

    let at: Vec<String> = w
        .of("item-answered")
        .iter()
        .map(|e| e["at"].as_str().unwrap().to_string())
        .collect();
    let expected = format!(
        "\n## Answers\n\n\
         - `{}`, question of `ticket`, round 1, \"Which stores?\": Dutch / stores — notes: {}… — {}, from control-room session {session}\n\
         - `{}`, question of `ticket`, round 1, \"Which currency?\": EUR — {}, source not recorded\n\
         - `{}`, gate `approve` of `ticket`, round 1: approved — notes: Looks right. — {}, from a terminal\n\
         \n<details>\n",
        open[0].id,
        "x".repeat(199),
        at[0],
        open[1].id,
        at[1],
        gate.id,
        at[2],
    );
    let body = &w.publisher.calls()[0].body;
    assert!(body.contains(&expected), "{expected}\n---\n{body}");
}

#[test]
fn a_failed_run_has_its_result_keeps_its_worktree_and_pushes_nothing() {
    let w = World::new("failed-result");
    w.deliver(0.8);
    for n in 1..=2 {
        w.commands
            .then("./gradlew check", false, &format!("failure {n}\n"));
    }
    w.launcher.then("build", |_| done("tried the cache"));
    // Longer than repairs may take for nothing, so a person is asked.
    w.launcher.then("build", |_| runtime::LaunchResult {
        millis: Some(3_600_000),
        ..done("tried again")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    let escalation = w.only(ItemKind::Escalation);
    w.answer(&escalation.id, "stop", Some("The ticket is wrong."));
    assert_eq!(w.drive(), Progress::Failed);

    let result = fs::read_to_string(w.store.dir().join("result.md")).unwrap();
    // The last stage that ended is `verify-build`; its summary comes first.
    assert!(
        result.starts_with("## Summary\n\nverify-build done\n\n## Run\n\nRun: run-1\nCost: ")
            && result.contains(" turns\nFailed: stopped by a human at escalation"),
        "{result}"
    );
    assert!(
        result.contains("### `build`, round 2\n\ntried again\n"),
        "{result}"
    );
    assert!(
        result.contains("- `verify-build`, round 2: `run: ./gradlew check` failed in 0 s\n"),
        "{result}"
    );
    assert!(
        result.contains(&format!(
            "- `{}`, escalation of `build`, round 2: stop — notes: The ticket is wrong.",
            escalation.id
        )),
        "{result}"
    );
    assert!(w.publisher.calls().is_empty(), "nothing is pushed");
    assert!(w.workspace.finished().is_empty(), "the worktree stays");
}

#[test]
fn a_pull_request_without_answers_has_no_answers_section() {
    let created = runtime::Event::RunCreated {
        id: "run-1".into(),
        factory: runtime::FactoryRef {
            reference: "f".into(),
            name: "f".into(),
            version: "1.0.0".into(),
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
    let state = runtime::rebuild([&created]).unwrap();
    let (_, body) = runtime::pull_request(&state, &[], "", None);
    assert!(!body.contains("## Answers"), "{body}");
    assert!(
        body.contains("## Checks\n\nNone ran.\n\n## Denials\n\nNone.\n\n## Review\n"),
        "{body}"
    );
}

// ---- what a launcher reports beyond the exit code

#[test]
fn a_launchers_error_is_the_stage_failures_reason_and_denials_are_in_the_events() {
    let w = World::new("denials");
    w.launcher.choose("ticket");
    w.launcher.then("ticket", |_| runtime::LaunchResult {
        error: Some("the worker's synced files don't match .factory/sync.lock".into()),
        ..exit(127)
    });
    w.launcher.then("ticket", |_| runtime::LaunchResult {
        denials: vec![runtime::Denial::new(
            "Bash",
            &json!({ "command": "git commit -m mine" }),
        )],
        ..done("tickets written")
    });

    assert_eq!(w.drive(), Progress::Waiting);

    let exits = w.of("worker-exited");
    assert_eq!(
        exits[0]["outcome"]["reason"],
        "the worker ended with exit code 127: the worker's synced files don't match .factory/sync.lock"
    );
    assert!(exits[0].get("denials").is_none(), "no denials, no field");
    assert_eq!(
        exits[1]["denials"],
        json!([{ "tool": "Bash", "input": r#"{"command":"git commit -m mine"}"# }])
    );
}

#[test]
fn an_event_written_before_denials_existed_still_reads() {
    let line = json!({
        "at": "2026-12-18T10:00:00Z", "type": "worker-exited", "stage": "ticket", "round": 1,
        "launch": 1, "session": "s", "exit_code": 0, "is_error": false, "timed_out": false,
        "cost_usd": null, "turns": null, "command_line": null,
        "outcome": { "status": "done", "summary": "ok" }
    });
    let record: runtime::Record = serde_json::from_value(line).unwrap();
    assert!(matches!(
        record.event,
        runtime::Event::WorkerExited { ref denials, .. } if denials.is_empty()
    ));
}

// ---- minutes in result.md

fn exited(at: &str, stage: &str, session: &str, millis: Option<u64>) -> runtime::Record {
    let mut line = json!({
        "at": at, "type": "worker-exited", "stage": stage, "round": 1, "launch": 1,
        "session": session, "exit_code": 0, "is_error": false, "timed_out": false,
        "cost_usd": 0.5, "turns": 3, "command_line": null,
        "outcome": { "status": "done", "summary": "ok" }
    });
    if let Some(millis) = millis {
        line["millis"] = json!(millis);
    }
    serde_json::from_value(line).unwrap()
}

fn started(at: &str, stage: &str, session: &str) -> runtime::Record {
    serde_json::from_value(json!({
        "at": at, "type": "stage-started", "stage": stage, "worker": stage, "round": 1,
        "launch": 1, "session": session, "mode": "start"
    }))
    .unwrap()
}

#[test]
fn parallel_starts_show_their_own_minutes_and_an_old_record_the_time_between_records() {
    // Any finished run's state will do: the table reads only the records.
    let w = World::new("minutes-own");
    w.launcher.choose("ticket");
    w.launcher.then("ticket", |_| done("t"));
    w.drive();
    let state = w.store.state().unwrap();
    // Three starts begin together and their exits are recorded together, a batch's way.
    let records = [
        started("2026-12-21T08:00:00Z", "a", "sa"),
        started("2026-12-21T08:00:00Z", "b", "sb"),
        started("2026-12-21T08:00:00Z", "c", "sc"),
        exited("2026-12-21T08:06:00Z", "a", "sa", Some(360_000)),
        exited("2026-12-21T08:06:00Z", "b", "sb", Some(90_000)),
        exited("2026-12-21T08:06:00Z", "c", "sc", None),
    ];
    let result = runtime::result(&state, &records, "", None);
    assert!(
        result.contains("| `a`, round 1 | 0.50 | 3 | 6.0 |\n"),
        "{result}"
    );
    assert!(
        result.contains("| `b`, round 1 | 0.50 | 3 | 1.5 |\n"),
        "{result}"
    );
    assert!(
        result.contains("| `c`, round 1 | 0.50 | 3 | 6.0 |\n"),
        "{result}"
    );
}

// ---- tags and a review's head

#[test]
fn tags_show_their_value_who_set_them_and_why_also_on_a_tag_only_comment() {
    let log = [
        json!({ "eid": "d", "type": "diff", "at": "2026-12-18T10:00:00Z", "actor": { "name": "factory", "type": "agent" },
                "diff": { "base": "a", "head": "b" } }),
        json!({ "eid": "t", "type": "tag", "at": "2026-12-18T10:00:01Z", "actor": { "name": "risk", "type": "agent", "version": "1.0.0" },
                "target": "diff", "tag": { "id": "risk", "by": "risk@1.0.0", "value": 0.7, "reason": "Touches pricing." } }),
        json!({ "eid": "c", "type": "comment", "at": "2026-12-18T10:00:02Z", "actor": { "name": "reviewer", "type": "agent", "version": "1.0.0" },
                "comment": { "id": "c-1", "body": "", "path": "src/Price.kt",
                             "tags": [{ "id": "attention", "by": "reviewer@1.0.0", "value": 0.9, "reason": "Currency assumed." }] } }),
    ]
    .iter()
    .map(|e| format!("{e}\n"))
    .collect::<String>();
    let text = review_input(&log);
    assert!(
        text.contains("- `risk` 0.7 by risk@1.0.0: Touches pricing.\n"),
        "{text}"
    );
    assert!(
        text.contains(
            "Other annotations: 1\n\n- `c-1`, at src/Price.kt, by reviewer@1.0.0:\n  tag `attention` 0.9 by reviewer@1.0.0: Currency assumed.\n"
        ),
        "{text}"
    );
    assert!(!text.contains("(no text)"), "{text}");
}

#[test]
fn a_review_without_a_head_gets_the_diffs() {
    let log = format!(
        "{}\n{}\n",
        json!({ "eid": "d1", "type": "diff", "diff": { "base": "a", "head": "a" } }),
        json!({ "eid": "d2", "type": "diff", "diff": { "base": "a", "head": "b" } })
    );
    let mut review = json!({ "type": "review", "review": { "id": "r", "verdict": "APPROVE" } });
    runtime::fill_head(&mut review, &log);
    assert_eq!(review["review"]["head"], "b");
    let mut given =
        json!({ "type": "review", "review": { "id": "r", "head": "a", "verdict": "APPROVE" } });
    runtime::fill_head(&mut given, &log);
    assert_eq!(given["review"]["head"], "a", "a head the worker gave stays");
    let mut comment = json!({ "type": "comment", "comment": { "id": "c", "body": "x" } });
    runtime::fill_head(&mut comment, &log);
    assert!(comment["comment"].get("head").is_none());
}

// ---- result.md on a real run's records (storm-review SR-1, when it is next to this checkout)

#[test]
fn the_result_of_a_real_run_lists_denials_minutes_publication_and_every_verdict_and_thread() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../storm-review");
    let dir = repo.join(".factory/runs/20261221-082446");
    if !dir.join("events.jsonl").is_file() {
        eprintln!("note: {} not found, skipping", dir.display());
        return;
    }
    let store = runtime::Store::open(&dir);
    let (state, records) = (store.state().unwrap(), store.events().unwrap());
    let review = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["show", "refs/orf/20261221-082446:review.jsonl"])
        .output()
        .unwrap();
    let review = String::from_utf8(review.stdout).unwrap();
    let result = runtime::result(&state, &records, &review, None);
    for part in [
        // The start's minutes: from its start to its worker's exit.
        "| Start | Cost (USD) | Turns | Minutes |\n",
        "| `acceptance-tests`, round 1 | 1.0742 | 32 | 6.0 |\n",
        "| `verify-build`, round 1 | 0.0829 | 2 | 0.2 |\n",
        // Every denied call, on one line, a path in the worktree from its root.
        "\n## Denials\n\n- `build`, round 1:\n  - Bash: `cd spec/open-review-format/examples; for f in *.diff valid/*.diff invalid/*.diff; do echo \"=== $f\"; cat -A $f | head -30…`\n  - Bash: `python3 - <<'EOF'…`\n  - Edit: `AGENTS.md`\n",
        "  - Write: `/tmp/sr1/cut-off.diff`\n",
        "- `qa-run`, round 1:\n  - Write: `build/qa/cutoff.diff`\n",
        // A path is whole even where the recorded input was cut after it.
        "  - Write: `src/test/kotlin/community/flock/storm/harness/QaR3ProbeTest.kt`\n",
        "- `risk`, round 2:\n  - Bash: `git diff 80302f8e4d0e15b44a3f2132cdec5f5b82913e2f7cfabc381a232856b89453f7..HEAD -U0 -- src/main`\n",
        // What the last publication left: the branch and the pull request, not the review.
        "Published: branch factory/20261221-082446, pull request #1 (https://github.com/flock-community/storm-review/pull/1).\nNot published: the review ref refs/orf/20261221-082446: git push to origin failed: ",
        // Every verdict, stale and superseded marked.
        "- Verdicts: 5\n  - `qa-r1` by qa@1.4.0: REJECT on `1c1c1bca15b7` (stale, superseded)\n",
        "  - `reviewer-r1` by reviewer@1.3.2: REJECT on `4108c2a97845` (stale, superseded)\n",
        "  - `reviewer-r2` by reviewer@1.3.2: APPROVE on `598e2cae4d6b`\n",
        "- Open threads: 4, blocking: 0\n  - `coding-agent-a2` by builder@1.3.0, attention, not blocking, at core/src/commonMain/kotlin/community/flock/storm/core/UnifiedDiff.kt:90: Assumption for SR-1: ",
    ] {
        assert!(result.contains(part), "{part}\n---\n{result}");
    }
    // The pull request's body says nothing of the publication.
    let (title, body) = runtime::pull_request(&state, &records, &review, None);
    assert_eq!(
        title,
        "SR-1: Parse a unified diff into files, hunks and lines"
    );
    assert!(!body.contains("Published:"), "{body}");
}

// ---- a pull request's text that is longer than GitHub takes (storm-review SR-40: 86 408 characters)

/// A run whose `build` ended `rounds` times, each with a report of `length` letters é.
fn run_with_long_reports(rounds: u64, length: usize) -> (runtime::RunState, Vec<runtime::Record>) {
    let created = runtime::Event::RunCreated {
        id: "run-1".into(),
        factory: runtime::FactoryRef {
            reference: "f".into(),
            name: "f".into(),
            version: "1.0.0".into(),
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
    let records = (1..=rounds)
        .flat_map(|round| {
            let report = format!("Report {round}. {}", "é".repeat(length));
            [
                json!({ "at": "2026-12-24T07:00:00Z", "type": "stage-started", "stage": "build",
                    "worker": "builder", "round": round, "launch": 1, "session": "s",
                    "mode": "start" }),
                json!({ "at": "2026-12-24T07:01:00Z", "type": "worker-exited", "stage": "build",
                    "round": round, "launch": 1, "session": "s", "exit_code": 0,
                    "is_error": false, "timed_out": false, "cost_usd": 0.5, "turns": 3,
                    "command_line": null,
                    "message": "", "outcome": { "status": "done", "summary": report } }),
            ]
        })
        .map(|record| serde_json::from_value(record).unwrap())
        .collect();
    (runtime::rebuild([&created]).unwrap(), records)
}

#[test]
fn a_text_longer_than_github_takes_leaves_out_the_oldest_reports_and_says_so() {
    let (state, records) = run_with_long_reports(6, 10_000);
    let (_, body) = runtime::pull_request(&state, &records, "", None);
    assert!(body.len() <= 65_536, "{}", body.len());
    for round in 1..=3 {
        assert!(!body.contains(&format!("Report {round}.")), "{round}");
    }
    for round in 4..=6 {
        assert!(body.contains(&format!("### `build`, round {round}\n\nReport {round}. éé")));
    }
    assert!(
        body.contains(
            "The first 3 reports are left out: GitHub takes no longer text. They are in the run's `result.md`.\n"
        ),
        "the reader must know"
    );
    // Everything else stays: the table has every start, and the text ends as always.
    assert!(body.contains("| `build`, round 1 | 0.50 | 3 |"));
    assert!(body.contains("\n## Checks\n") && body.contains("\n## Review\n"));
    assert!(body.ends_with("\n\n</details>\n"));

    let result = runtime::result(&state, &records, "", None);
    for round in 1..=6 {
        assert!(result.contains(&format!("Report {round}. éé")), "{round}");
    }
    assert!(!result.contains("left out"));
}

#[test]
fn a_text_that_fits_leaves_nothing_out() {
    let (state, records) = run_with_long_reports(6, 5_000);
    let (_, body) = runtime::pull_request(&state, &records, "", None);
    assert!(body.contains("Report 1. éé") && !body.contains("left out"));
}

#[test]
fn a_text_too_long_without_any_report_is_cut_and_keeps_its_form() {
    let (mut state, records) = run_with_long_reports(2, 100);
    let summary = format!("Read this first.\n\n```\n{}```\n", "é<b>\n".repeat(20_000));
    state.summaries.push(runtime::Summary {
        stage: "merge".into(),
        round: 1,
        summary,
    });
    let (_, body) = runtime::pull_request(&state, &records, "", None);
    assert!(body.len() <= 65_536, "{}", body.len());
    assert!(body.starts_with("## Summary\n\nRead this first.\n"));
    // The code block that was cut is closed, so what follows is read as text.
    assert!(
        body.contains(
            "\n```\n\nThe rest is left out: GitHub takes no longer text. It is in the run's `result.md`.\n"
        ),
        "{}",
        &body[body.len() - 400..]
    );
    assert!(body.contains("<summary>Everything the run did</summary>"));
    assert!(body.ends_with("\n\n</details>\n"));
}
