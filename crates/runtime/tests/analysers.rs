//! Analysers at a stage's start (Open Factory Profile §13): what they are given, what the log
//! gets, and `require` before the worker.

mod common;

use common::{World, exit, fixture, questions};
use profile::{Analyse, Analyser, Check};
use runtime::{Appender, ItemKind, NotAppended, Progress, append_as};
use serde_json::{Value, json};

/// A hunk with new lines, one that only removes, and a deleted file.
const DIFF: &str = "\
diff --git a/src/Price.kt b/src/Price.kt
--- a/src/Price.kt
+++ b/src/Price.kt
@@ -1,2 +1,4 @@ class Price
 a
+b
+c
 d
@@ -20,1 +21,0 @@ fun total()
-x
diff --git a/src/Old.kt b/src/Old.kt
deleted file mode 100644
--- a/src/Old.kt
+++ /dev/null
@@ -1,1 +0,0 @@
-gone
";

fn below(value: f64) -> Vec<Check> {
    vec![Check::TagBelow {
        id: "untested".into(),
        value,
    }]
}

/// The fixture whose `risk` stage runs the analyser `coverage` (`cover`), with `require` and
/// its `onFail`.
fn analysed(name: &str, require: Vec<Check>, on_fail: &str) -> World {
    let mut factory = fixture();
    factory.analysers = vec![Analyser {
        id: "coverage".into(),
        run: "cover".into(),
        tags: vec!["untested".into()],
        timeout: Some(60),
    }];
    let stages = &mut factory.blueprint.stages;
    let risk = stages.iter_mut().find(|s| s.name == "risk").unwrap();
    risk.analyse = Some(Analyse {
        analysers: vec!["coverage".into()],
        require,
        on_fail: on_fail.into(),
    });
    let w = World::with(name, factory, None);
    w.deliver(0.8);
    w.workspace.set_diff(DIFF);
    w
}

fn untested(value: f64) -> Value {
    json!({ "id": "untested", "value": value, "reason": "no test ran line 2", "x_lines": 2 })
}

/// What the analyser prints: this value on the first hunk and on the diff.
fn printed(value: f64) -> String {
    json!({ "hunks": [{ "id": "h1", "tags": [untested(value)] }], "diff": [untested(value)] })
        .to_string()
}

fn by_coverage(w: &World) -> Vec<Value> {
    let events = w.review.events().into_iter();
    events
        .filter(|e| e["actor"]["name"] == "coverage")
        .collect()
}

#[test]
fn an_analyser_reads_every_hunk_and_its_tags_are_in_the_log_as_its_own() {
    let w = analysed("analyser-writes", Vec::new(), "risk");
    w.commands.prints(
        "cover",
        &json!({
            "hunks": [
                { "id": "h2", "tags": [untested(0.25)] },
                { "id": "h1", "tags": [untested(0.5)] },
                { "id": "h3", "tags": [] },
            ],
            "diff": [untested(0.4)],
        })
        .to_string(),
    );
    assert_eq!(w.drive(), Progress::Waiting);

    let ran = w.commands.calls();
    let ran: Vec<_> = ran.iter().filter(|c| c.command == "cover").collect();
    assert_eq!(ran.len(), 1);
    assert_eq!(ran[0].timeout, Some(60));
    assert_eq!(ran[0].worktree, w.store.worktree());
    let input: Value = serde_json::from_str(ran[0].input.as_deref().unwrap()).unwrap();
    assert_eq!(
        input,
        json!({ "base": "c0", "head": "c3", "hunks": [
            { "id": "h1", "path": "src/Price.kt", "old": { "start": 1, "lines": 2 },
              "new": { "start": 1, "lines": 4 }, "text": " a\n+b\n+c\n d" },
            { "id": "h2", "path": "src/Price.kt", "old": { "start": 20, "lines": 1 },
              "new": { "start": 21, "lines": 0 }, "text": "-x" },
            { "id": "h3", "path": "src/Old.kt", "old": { "start": 1, "lines": 1 },
              "new": { "start": 0, "lines": 0 }, "text": "-gone" },
        ] })
    );

    let events = by_coverage(&w);
    let actor = json!({ "name": "coverage", "type": "agent", "version": "2.0.0" });
    let tag = |value: f64| {
        json!({ "id": "untested", "value": value, "reason": "no test ran line 2", "x_lines": 2,
                "head": "c3", "by": "coverage@2.0.0" })
    };
    assert_eq!(events.len(), 3, "{events:#?}");
    assert!(events.iter().all(|e| e["actor"] == actor), "{events:#?}");
    // In the diff's order, not the analyser's.
    assert_eq!(
        events[0]["comment"],
        json!({ "id": "coverage-c3-1", "body": "", "path": "src/Price.kt", "side": "RIGHT",
                "line": 1, "tags": [tag(0.5)] })
    );
    assert_eq!(
        events[1]["comment"],
        json!({ "id": "coverage-c3-2", "body": "", "path": "src/Price.kt", "side": "LEFT",
                "line": 20, "tags": [tag(0.25)] })
    );
    assert_eq!(
        (&events[2]["type"], &events[2]["target"], &events[2]["tag"]),
        (&json!("tag"), &json!("diff"), &tag(0.4))
    );

    // Before the worker, which finds the facts in its input.
    let types = w.types();
    let at = types.iter().position(|t| t == "analysers-ran").unwrap();
    assert_eq!(types[at + 1], "stage-started");
    assert_eq!(w.events()[at + 1]["stage"], "risk");
    let recorded = &w.of("analysers-ran")[0];
    assert_eq!(recorded["head"], "c3");
    assert_eq!(recorded["analysers"][0]["analyser"], "coverage");
    assert_eq!(recorded["analysers"][0]["passed"], true);
    assert_eq!(recorded["analysers"][0]["hunks"], 2);
    let input = &w.launcher.stage("risk")[0].input;
    for told in [
        "- `untested` 0.4 by coverage@2.0.0: no test ran line 2\n",
        "- `coverage-c3-1`, at src/Price.kt:1, by coverage@2.0.0:\n  tag `untested` 0.5 by \
         coverage@2.0.0: no test ran line 2\n",
        "- `risk`, round 1, before its worker: `analyser: coverage` passed\n",
    ] {
        assert!(input.contains(told), "{told}\nnot in\n{input}");
    }
}

/// Every way an analyser fails: the worker isn't started, nothing is written, and the stage
/// starts again as after a failed check.
#[test]
fn a_failed_analyser_fails_the_stage_before_its_worker() {
    let hunk = |id: &str, tag: Value| json!({ "hunks": [{ "id": id, "tags": [tag] }] }).to_string();
    let good = untested(0.1);
    let with = |key: &str, value: Value| {
        let mut tag = good.clone();
        tag[key] = value;
        tag
    };
    for (what, output, why) in [
        ("no JSON", "All good!".to_string(), "is not one JSON value"),
        ("nothing", String::new(), "is not one JSON value"),
        ("a list", "[]".into(), "the output is not a JSON object"),
        ("no hunks", "{}".into(), "the output has no `hunks`"),
        (
            "an unknown key",
            json!({ "hunks": [], "note": 1 }).to_string(),
            "unknown key `note`",
        ),
        (
            "an unknown hunk",
            hunk("h9", good.clone()),
            "names hunk `h9`, which was not in its input",
        ),
        (
            "another tag id",
            hunk("h1", json!({ "id": "attention", "value": 0.1 })),
            "carries the tag `attention`, which is not among its `tags` (untested)",
        ),
        (
            "a tag it signed",
            hunk("h1", with("by", json!("me"))),
            "has `by`, which is the runtime's to write",
        ),
        (
            "a tag with a head",
            hunk("h1", with("head", json!("c3"))),
            "has `head`, which is the runtime's to write",
        ),
        (
            "a value the log refuses, after a good one",
            json!({ "hunks": [{ "id": "h1", "tags": [good.clone()] },
                              { "id": "h2", "tags": [with("value", json!(2))] }] })
            .to_string(),
            "The review log refuses what it found, so none of it was written",
        ),
    ] {
        let w = analysed("analyser-fails", Vec::new(), "risk");
        w.commands.prints("cover", &output);
        w.commands.prints("cover", &printed(0.1));
        assert_eq!(w.drive(), Progress::Waiting, "{what}");

        let ran = w.of("analysers-ran");
        assert_eq!(ran.len(), 2, "{what}");
        assert_eq!(ran[0]["analysers"][0]["passed"], false, "{what}");
        let detail = ran[0]["analysers"][0]["detail"].as_str().unwrap();
        assert!(detail.contains(why), "{what}: {detail}");
        let failed = &w.of("stage-failed")[0];
        assert_eq!(failed["stage"], "risk", "{what}");
        assert_eq!(failed["round"], 1, "{what}");
        assert_eq!(failed["to"], "risk", "{what}");
        assert_eq!(failed["causes"][0]["kind"], "require-failed", "{what}");

        // One start of the worker, in round 2, told why round 1 had none.
        let starts = w.launcher.stage("risk");
        assert_eq!(starts.len(), 1, "{what}");
        assert_eq!(starts[0].round, 2, "{what}");
        assert!(
            starts[0]
                .input
                .contains("### `risk` could not start in round 1: `analyser: coverage` failed\n")
                && starts[0].input.contains(why),
            "{what}: {}",
            starts[0].input
        );
        assert_eq!(by_coverage(&w).len(), 2, "{what}: only the good result");
        let report = runtime::status(&w.store).unwrap();
        assert_eq!(report.failed_checks[0].check, "analyser: coverage");
        assert_eq!(report.failed_checks[0].stage.as_deref(), Some("risk"));
    }
}

#[test]
fn an_analyser_that_exits_non_zero_or_too_late_fails_with_what_it_said() {
    let w = analysed("analyser-exits", Vec::new(), "build");
    w.commands
        .then("cover", false, "no report at build/x.xml\n");
    w.commands.prints("cover", &printed(0.1));
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.of("stage-failed")[0]["to"], "build");
    let build = w.launcher.stage("build");
    assert_eq!(build.len(), 2);
    assert!(
        build[1].input.contains("no report at build/x.xml"),
        "{}",
        build[1].input
    );
    let log = std::fs::read_to_string(w.store.dir().join("checks/risk-1.log")).unwrap();
    assert_eq!(log, "$ cover\nno report at build/x.xml\n-- failed\n");
}

#[test]
fn require_starts_the_worker_only_when_its_checks_hold() {
    let w = analysed("require", below(0.5), "build");
    w.commands.prints("cover", &printed(0.8));
    w.commands.prints("cover", &printed(0.2));
    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Gate);

    let evaluated: Vec<Value> = w
        .of("checks-evaluated")
        .into_iter()
        .filter(|e| e["purpose"] == "require")
        .collect();
    assert_eq!(evaluated.len(), 2);
    assert_eq!(evaluated[0]["round"], 1);
    assert_eq!(evaluated[0]["results"][0]["passed"], false);
    assert_eq!(evaluated[1]["round"], 2);
    // The first head's 0.8 is stale at the second.
    assert_eq!(evaluated[1]["results"][0]["passed"], true);

    // Round 1 counted and had no worker; round 2 has it.
    let risk = w.launcher.stage("risk");
    assert_eq!(risk.len(), 1);
    assert_eq!(risk[0].round, 2);
    assert_eq!(w.round("risk"), 2);

    // The stage that handles it is told the places, the values and why.
    let build = w.launcher.stage("build");
    assert_eq!(build.len(), 2);
    let told = "### `risk` could not start in round 1: `orf: tag-below untested 0.5` failed\n\n\
         This is checked before its worker starts, so its worker did not run.\n\n\
         - the whole diff: not below 0.5: `untested` 0.8 by coverage@2.0.0: no test ran line 2\n\
         - src/Price.kt:1, in `coverage-c3-1`: not below 0.5: `untested` 0.8 by coverage@2.0.0: \
         no test ran line 2\n";
    assert!(build[1].input.contains(told), "{}", build[1].input);
    // Once the facts are read again, nobody is sent back for the old ones.
    let qa = &w.launcher.stage("qa-run")[0].input;
    assert!(!qa.contains("could not start"), "{qa}");

    let shown = runtime::result(&w.state(), &w.records(), &w.review.text(), None);
    for line in [
        "### `risk`, round 1\n\nThe worker did not start: `orf: tag-below untested 0.5` failed.\n",
        "- `risk`, round 1, before its worker: `orf: tag-below untested 0.5` failed in 0 s\n",
        "- `risk`, round 2, before its worker: `orf: tag-below untested 0.5` passed in 0 s\n",
    ] {
        assert!(shown.contains(line), "{line}\nnot in\n{shown}");
    }
}

/// Sent back to itself nothing changes, so its rounds run out; and at one head the analyser
/// runs once, whatever the round.
#[test]
fn a_require_that_keeps_failing_reaches_the_round_limit_without_running_again() {
    let w = analysed("require-limit", below(0.5), "risk");
    w.commands.prints("cover", &printed(0.8));
    assert_eq!(w.drive(), Progress::Waiting);
    let item = w.only(ItemKind::Escalation);
    assert_eq!(item.stage.as_deref(), Some("risk"));
    assert!(
        item.evidence.contains("src/Price.kt:1"),
        "{}",
        item.evidence
    );
    assert_eq!(w.round("risk"), 3);
    assert_eq!(w.launcher.stage("risk").len(), 0);

    let calls = w.commands.calls();
    assert_eq!(calls.iter().filter(|c| c.command == "cover").count(), 1);
    assert_eq!(by_coverage(&w).len(), 2);
    let ran = w.of("analysers-ran");
    assert_eq!(ran.len(), 3);
    assert_eq!(ran[0]["analysers"][0].get("already"), None);
    assert_eq!(ran[1]["analysers"][0]["already"], true);

    // An answer buys one more start, which is judged the same way.
    w.answer(&item.id, "continue", None);
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.only(ItemKind::Escalation).round, 4);
}

#[test]
fn a_restart_after_an_interruption_writes_nothing_twice() {
    let w = analysed("analyser-resume", below(0.5), "build");
    w.commands.prints("cover", &printed(0.2));
    w.launcher.then("risk", |_| exit(143));
    assert_eq!(w.drive(), Progress::Interrupted);
    assert_eq!(w.resume(), Progress::Waiting);

    let risk = w.launcher.stage("risk");
    assert_eq!(risk.len(), 2);
    assert_eq!((risk[0].round, risk[1].round), (1, 1));
    let calls = w.commands.calls();
    assert_eq!(calls.iter().filter(|c| c.command == "cover").count(), 1);
    assert_eq!(by_coverage(&w).len(), 2);
    // It is a start all the same: what it requires is looked at again.
    let required = w.of("checks-evaluated").into_iter();
    assert_eq!(required.filter(|e| e["purpose"] == "require").count(), 2);
}

#[test]
fn an_analyser_that_was_ended_is_run_again() {
    let w = analysed("analyser-ended", below(0.5), "build");
    w.commands.interrupted("cover");
    w.commands.prints("cover", &printed(0.2));
    assert_eq!(w.drive(), Progress::Interrupted);
    assert!(w.of("analysers-ran").is_empty());

    assert_eq!(w.resume(), Progress::Waiting);
    assert_eq!(w.of("analysers-ran")[0]["analysers"][0]["passed"], true);
    assert_eq!(w.round("build"), 1);
}

/// The driver died after the analyser's result was in the log and before the run's event was:
/// what the events say is that nothing ran.
#[test]
fn a_result_the_events_miss_is_found_in_the_log() {
    let w = analysed("analyser-died", below(0.5), "build");
    w.commands.prints("cover", &printed(0.2));
    // Nothing is committed after it, so the log is as the driver left it.
    w.launcher.then("risk", |_| exit(143));
    assert_eq!(w.drive(), Progress::Interrupted);
    let file = w.store.dir().join("events.jsonl");
    let events = std::fs::read_to_string(&file).unwrap();
    let kept: String = events
        .lines()
        .take_while(|line| !line.contains("\"analysers-ran\""))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&file, kept).unwrap();

    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.of("analysers-ran")[0]["analysers"][0]["already"], true);
    assert_eq!(by_coverage(&w).len(), 2);
    let calls = w.commands.calls();
    assert_eq!(calls.iter().filter(|c| c.command == "cover").count(), 1);
}

/// A worker that goes on with the answers to its questions is no start.
#[test]
fn a_session_that_goes_on_with_answers_is_not_judged_again() {
    let mut w = analysed("analyser-questions", below(0.5), "build");
    let stages = &mut w.factory.blueprint.stages;
    stages
        .iter_mut()
        .find(|s| s.name == "risk")
        .unwrap()
        .questions = true;
    w.commands.prints("cover", &printed(0.2));
    w.launcher
        .then("risk", |_| questions(&["How risky is it?"]));
    assert_eq!(w.drive(), Progress::Waiting);
    let question = w.only(ItemKind::Question);
    w.answer(&question.id, "Very.", None);
    w.drive();
    assert_eq!(w.launcher.stage("risk").len(), 2);
    assert_eq!(w.of("analysers-ran").len(), 1);
}

#[test]
fn no_worker_writes_a_tag_an_analyser_declares() {
    let w = analysed("analyser-refuses", Vec::new(), "risk");
    w.commands.prints("cover", &printed(0.2));
    w.drive();
    let who = Appender {
        worker: "risk",
        version: "1.0.0",
        stage: "risk",
        round: 1,
        salt: "1",
    };
    let append = |event: Value| {
        append_as(
            w.review.as_ref(),
            &w.factory,
            event,
            &who,
            "2026-12-21T12:00:00Z",
        )
    };
    let before = w.review.text();
    let tag = json!({ "id": "untested", "value": 0.0 });
    for event in [
        json!({ "type": "tag", "target": "diff", "tag": tag }),
        json!({ "type": "untag", "target": "diff", "tag": { "id": "untested" } }),
        json!({ "type": "define_tag", "tag": { "id": "untested", "description": "Mine." } }),
        json!({ "type": "comment", "comment": { "id": "n-1", "body": "Fine.", "tags": [
            { "id": "attention" }, tag] } }),
        json!({ "type": "review", "review": { "id": "r-1", "verdict": "APPROVE", "tags": [tag] } }),
    ] {
        match append(event.clone()) {
            Err(NotAppended::Refused(why)) => assert!(
                why.starts_with("the tag `untested` is the analyser `coverage`'s alone"),
                "{why}"
            ),
            other => panic!("{event}: {other:?}"),
        }
    }
    assert_eq!(w.review.text(), before);
    append(json!({ "type": "tag", "target": "diff", "tag": { "id": "attention" } }))
        .expect("a tag no analyser declares");
}

/// A stage that checks a tag only an analyser writes is not told to write it itself.
#[test]
fn a_missing_analyser_tag_is_not_asked_of_a_worker() {
    let mut w = analysed("analyser-has-tag", Vec::new(), "risk");
    let stages = &mut w.factory.blueprint.stages;
    let risk = stages.iter_mut().find(|s| s.name == "risk").unwrap();
    risk.analyse.as_mut().unwrap().require = vec![Check::HasTag {
        id: "untested".into(),
    }];
    w.commands.prints("cover", "{\"hunks\":[]}");
    w.commands.prints("cover", &printed(0.2));
    assert_eq!(w.drive(), Progress::Waiting);
    let input = &w.launcher.stage("risk")[0].input;
    assert!(
        input.contains("Only the analyser `coverage` writes `untested`"),
        "{input}"
    );
    assert!(
        !input.contains("\"id\":\"untested\",\"value\":0.5"),
        "{input}"
    );
}
