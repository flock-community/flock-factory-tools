//! A stage with `x-classify` (Open Factory Profile §14): what its worker is given, what it
//! owes, when it is passed over, and who may write a `catcher/*` tag.

mod common;

use std::sync::Arc;

use common::{FakeReview, World, done, exit, fixture};
use profile::{Edges, Stage, Target};
use runtime::{
    Appender, CHANGE_CHARS, Findings, ItemKind, LaunchResult, NotAppended, Progress, append_as,
};
use serde_json::{Value, json};

const DIFF: &str = "\
diff --git a/src/Other.kt b/src/Other.kt
--- a/src/Other.kt
+++ b/src/Other.kt
@@ -1,1 +1,2 @@
 x
+``` y
diff --git a/src/Price.kt b/src/Price.kt
--- a/src/Price.kt
+++ b/src/Price.kt
@@ -3,1 +3,1 @@
-old
+new
";

/// The fixture with a review stage that gives verdicts, and between it and the merge gate a
/// stage `classify` of the worker `retro` with `x-classify`.
fn classifying(name: &str) -> World {
    changed(name, |_| {})
}

fn changed(name: &str, change: impl FnOnce(&mut Stage)) -> World {
    let mut factory = fixture();
    let stages = &mut factory.blueprint.stages;
    // Only the reviewer may close its blocking finding, so the run must get to it.
    let qa = stages.iter_mut().find(|s| s.name == "qa-run").unwrap();
    qa.check = None;
    let review = stages.iter_mut().find(|s| s.name == "review-full").unwrap();
    review.review = true;
    review.check = Some(profile::StageCheck {
        checks: vec![profile::Check::NoOpenBlocking],
        on_fail: "build".into(),
    });
    review.to = Edges::To(Target::Stage("merge".into()));
    let mut classify = Stage {
        name: "classify".into(),
        worker: "retro".into(),
        prompt: "Say what could have caught each finding.".into(),
        review: false,
        check: None,
        classify: true,
        ..review.clone()
    };
    change(&mut classify);
    review.to = Edges::To(Target::Stage("classify".into()));
    let at = stages.iter().position(|s| s.name == "merge").unwrap();
    stages.insert(at, classify);
    let w = World::with(name, factory, None);
    w.deliver(0.8);
    w.workspace.set_diff(DIFF);
    for worker in ["retro", "reviewer", "qa", "foreman"] {
        w.launcher.changes_nothing(worker);
    }
    w
}

fn verdict(review: &FakeReview, id: &str, verdict: &str) {
    review.write(
        "reviewer",
        json!({ "type": "review", "review": { "id": id, "head": "c1", "verdict": verdict } }),
    );
}

/// The reviewer finds `f-1` on a line and `f-2` on the whole change. The builder fixes both and
/// resolves `f-2`, which doesn't block, before its work is committed; the reviewer resolves
/// `f-1` after, and approves.
fn two_fixed(w: &World) {
    let review = w.review.clone();
    w.launcher.then("review-full", move |_| {
        review.write(
            "reviewer",
            json!({ "type": "comment", "comment": { "id": "f-1", "kind": "issue",
                    "blocking": true, "path": "src/Price.kt", "side": "RIGHT", "line": 3,
                    "body": format!("The price can be negative.\n\n{}", "Long. ".repeat(500)) } }),
        );
        review.write(
            "reviewer",
            json!({ "type": "comment", "comment": { "id": "f-2", "kind": "issue",
                    "blocking": false, "body": "No test asks for an empty store." } }),
        );
        verdict(&review, "r-1", "REJECT");
        done("two findings")
    });
    w.launcher.then("build", |_| done("built"));
    let review = w.review.clone();
    w.launcher.then("build", move |_| {
        review.write(
            "builder",
            json!({ "type": "comment", "comment": { "id": "f-1.1", "reply_to": "f-1",
                    "body": "Refused below zero now." } }),
        );
        review.resolve("f-2", "builder");
        done("fixed")
    });
    let review = w.review.clone();
    w.launcher.then("review-full", move |_| {
        review.resolve("f-1", "reviewer");
        verdict(&review, "r-2", "APPROVE");
        done("approved")
    });
}

/// Appends as the worker of the stage `classify`, through the way a worker has.
fn append(w: &World, stage: &str, worker: &str, event: Value) -> Result<String, NotAppended> {
    append_as(
        w.review.as_ref(),
        &w.factory,
        event,
        &Appender {
            worker,
            version: "1.0.0",
            stage,
            round: 1,
            salt: "1",
        },
        &runtime::Clock::now(w.clock.as_ref()),
    )
}

fn tag(review: &FakeReview, root: &str, tag: Value) {
    let mut tag = tag;
    tag["by"] = json!("retro@1.0.0");
    review.write(
        "retro",
        json!({ "type": "tag", "target": format!("comment:{root}"), "tag": tag }),
    );
}

fn lint() -> Value {
    json!({ "id": "catcher/lint", "reason": "An unsigned type.",
            "x_rule": { "rule": "UseUnsigned", "file": "detekt.yml" } })
}

fn test() -> Value {
    json!({ "id": "catcher/test", "reason": "A store without prices." })
}

/// The worker tags as told on each of its starts, and the run goes to the merge gate.
fn classify_with(w: &World, play: impl Fn(&FakeReview) -> LaunchResult + Send + Sync + 'static) {
    let review: Arc<FakeReview> = w.review.clone();
    w.launcher.then("classify", move |_| play(&review));
}

#[test]
fn the_worker_is_given_every_fixed_finding_with_the_change_that_fixed_it() {
    let w = classifying("classify-input");
    two_fixed(&w);
    // Open, closed without a fix, and a worker's that reviews nothing: none is to classify.
    let review = w.review.clone();
    w.launcher
        .then("review-full", move |_| done(&review.text()[..0]));
    let review = w.review.clone();
    w.launcher.then("qa-run", move |_| {
        review.blocking("q-1", "qa", "It does not start.");
        review.resolve("q-1", "qa");
        done("ran")
    });
    classify_with(&w, |review| {
        tag(review, "f-1", lint());
        tag(review, "f-2", test());
        done("classified")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.only(ItemKind::Gate).gate.as_deref(), Some("merge"));

    let starts = w.launcher.stage("classify");
    assert_eq!(starts.len(), 1);
    let input = &starts[0].input;
    // Whole, not cut as an open thread is.
    assert!(input.contains(&"Long. ".repeat(499)), "{input}");
    for part in [
        "## Fixed findings\n",
        "### `f-1`\n\nBy reviewer@1.0.0, at `src/Price.kt:3`, issue; fixed in change 1.\n",
        "> The price can be negative.\n",
        "Reply `f-1.1` by builder@1.0.0:\n\n> Refused below zero now.\n",
        "### `f-2`\n\nBy reviewer@1.0.0, on the whole diff, issue; fixed in change 1.\n",
        "## Your classification\n",
        "`catcher/architecture-test`: An architecture test would have caught it.",
        r#"factory review append '{"type":"tag","target":"comment:<id of the finding>","tag":{"id":"catcher/lint","reason":"What the rule would have seen.","x_rule":{"rule":"<rule id>","file":"<path in the product>"}}}'"#,
        "- that every fixed finding has exactly one `catcher/*` tag of yours",
    ] {
        assert!(input.contains(part), "no {part:?} in {input}");
    }
    assert!(!input.contains("q-1`"), "{input}");
    // One was resolved before the fix was committed and one after: it is the same change.
    let raised = &w.of("findings-counted")[0]["head"];
    let diffs = w.review.events();
    let heads: Vec<&str> = diffs
        .iter()
        .filter(|e| e["type"] == "diff")
        .map(|e| e["diff"]["head"].as_str().unwrap())
        .collect();
    let compared = w.workspace.compared();
    let (from, to) = compared.last().unwrap();
    let fix = heads.iter().position(|h| h == to).unwrap();
    assert_eq!(heads[fix - 1], from, "{heads:?}");
    assert!(
        input.contains(&format!("### Change 1: `{from}..{to}`")),
        "{input}"
    );
    assert_ne!(raised, from);
    // The finding's file first, in a fence the content can't close.
    let price = input.find("+++ b/src/Price.kt").unwrap();
    assert!(price < input.find("+++ b/src/Other.kt").unwrap(), "{input}");
    assert!(
        input.contains("\n````diff\ndiff --git a/src/Price.kt"),
        "{input}"
    );

    // No other stage is shown a closed thread.
    assert!(!w.launcher.stage("merge")[0].input.contains("f-2"));
    // The six definitions are in the log before any worker's event, the runtime's own.
    let defined: Vec<Value> = diffs
        .iter()
        .filter(|e| e["type"] == "define_tag" && e["actor"]["name"] == "factory")
        .map(|e| e["tag"]["id"].clone())
        .collect();
    assert_eq!(defined.len(), 6);
    assert_eq!(defined[5], "catcher/review");

    let counted = w.of("findings-counted");
    assert_eq!(counted.len(), 1);
    assert_eq!(counted[0]["fixed"], 2);
    let found = Findings::of(&w.factory, &w.review.text());
    assert_eq!((found.raised, found.fixed, found.open), (2, 2, 0));
    assert_eq!(found.catchers["lint"], 1);
    assert_eq!(found.catchers["test"], 1);
    assert_eq!(found.proposed.len(), 1);
    assert_eq!(found.proposed[0].rule, "UseUnsigned");
    assert_eq!(found.proposed[0].findings[0].id, "f-1");
}

/// Open and closed-without-a-fix findings are nothing to classify either.
#[test]
fn without_a_fixed_finding_the_stage_is_passed_over_and_its_edges_are_followed() {
    let w = changed("classify-none", |stage| {
        // Neither would hold: nothing of the stage is evaluated.
        stage.check = Some(profile::StageCheck {
            checks: vec![profile::Check::HasTag { id: "never".into() }],
            on_fail: "build".into(),
        });
        stage.analyse = Some(profile::Analyse {
            analysers: vec!["undeclared".into()],
            require: Vec::new(),
            on_fail: "build".into(),
        });
    });
    let review = w.review.clone();
    w.launcher.then("review-full", move |_| {
        review.write(
            "reviewer",
            json!({ "type": "comment", "comment": { "id": "n-1", "kind": "nit",
                    "blocking": false, "body": "A better name?" } }),
        );
        review.write(
            "reviewer",
            json!({ "type": "comment", "comment": { "id": "n-2", "kind": "nit",
                    "blocking": false, "body": "And here?" } }),
        );
        review.write(
            "reviewer",
            json!({ "type": "status", "comment": "n-2", "status": "wontfix" }),
        );
        verdict(&review, "r-1", "APPROVE");
        done("approved")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.only(ItemKind::Gate).gate.as_deref(), Some("merge"));
    assert!(w.launcher.stage("classify").is_empty());
    assert_eq!(
        w.of("stage-skipped")
            .iter()
            .map(|e| (e["stage"].clone(), e["round"].clone()))
            .collect::<Vec<_>>(),
        [(json!("classify"), json!(1))]
    );
    assert!(w.of("findings-counted").is_empty());
    assert!(w.of("analysers-ran").is_empty());
    let state = w.state();
    let node = state.stage("classify");
    assert_eq!((node.round, node.finished, node.launches), (1, 1, 0));
    assert!(
        !state
            .checks
            .iter()
            .any(|c| c.stage.as_deref() == Some("classify"))
    );
}

#[test]
fn a_finding_not_classified_as_asked_fails_the_stage_and_says_how() {
    let w = classifying("classify-owes");
    two_fixed(&w);
    classify_with(&w, |review| {
        tag(review, "f-1", lint());
        done("I classified one.")
    });
    classify_with(&w, |review| {
        tag(review, "f-2", test());
        done("classified")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.only(ItemKind::Gate).gate.as_deref(), Some("merge"));
    let failed = w.of("stage-failed");
    let failed: Vec<&Value> = failed.iter().filter(|e| e["stage"] == "classify").collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["to"], "classify");
    let reason = failed[0]["causes"][0]["reason"].as_str().unwrap();
    assert!(
        reason.starts_with(
            "`classify` has `x-classify`, and its worker `retro` ended with 1 of 2 fixed \
             findings not classified as they must be:\n\n- `f-2`: it has no `catcher/*` tag of \
             yours.\n"
        ),
        "{reason}"
    );
    assert!(!reason.contains("`f-1`"), "{reason}");
    assert!(
        reason.contains(r#"factory review append '{"type":"tag","target":"comment:f-2","tag":{"id":"catcher/lint","#),
        "{reason}"
    );
    let starts = w.launcher.stage("classify");
    assert_eq!((starts.len(), starts[1].round), (2, 2));
    assert!(starts[1].input.contains(reason), "{}", starts[1].input);
    // What it wrote before stands, and it can see so.
    assert!(
        starts[1]
            .input
            .contains("> tag `catcher/lint` by retro@1.0.0: An unsigned type.\n"),
        "{}",
        starts[1].input
    );
}

#[test]
fn every_way_to_owe_a_tag_is_named() {
    let bare = |id: &str| json!({ "id": id });
    let no_file = json!({ "id": "catcher/coverage", "reason": "No test ran it.",
                          "x_rule": { "rule": "line", "file": " " } });
    for (name, tags, expected) in [
        (
            "two",
            vec![lint(), test()],
            "it has 2 of your `catcher/*` tags, `catcher/lint` and `catcher/test`: keep the first",
        ),
        (
            "reason",
            vec![bare("catcher/review")],
            "its `catcher/review` has no `reason`.",
        ),
        (
            "rule",
            vec![no_file],
            "its `catcher/coverage` has no `x_rule` with a `rule` and a `file`.",
        ),
        (
            "both",
            vec![bare("catcher/static-analysis")],
            "its `catcher/static-analysis` has no `reason` and no `x_rule` with a `rule` and a `file`.",
        ),
    ] {
        let w = classifying(&format!("classify-owes-{name}"));
        two_fixed(&w);
        classify_with(&w, move |review| {
            tag(review, "f-1", lint());
            for one in &tags {
                tag(review, "f-2", one.clone());
            }
            done("classified")
        });
        w.launcher.then("classify", |_| exit(143));
        assert_eq!(w.drive(), Progress::Interrupted, "{name}");
        let failed = w.of("stage-failed");
        let reason = failed.last().unwrap()["causes"][0]["reason"]
            .as_str()
            .unwrap();
        assert!(reason.contains(&format!("- `f-2`: {expected}")), "{reason}");
        // Someone else's tag would not have helped: it is not this worker's word.
        let found = Findings::of(&w.factory, &w.review.text());
        assert_eq!(found.catchers.values().sum::<u64>(), 1, "{name}");
        assert_eq!(found.fixed, 2, "{name}");
    }
}

/// Before the stage's own checks, as a review stage without a review.
#[test]
fn the_checks_of_a_stage_that_owes_a_tag_do_not_run() {
    let w = changed("classify-before-checks", |stage| {
        stage.check = Some(profile::StageCheck {
            checks: vec![profile::Check::NoOpenBlocking],
            on_fail: "build".into(),
        });
    });
    two_fixed(&w);
    classify_with(&w, |_| done("nothing to say"));
    classify_with(&w, |review| {
        tag(review, "f-1", lint());
        tag(review, "f-2", test());
        done("classified")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    let checked: Vec<Value> = w
        .of("checks-evaluated")
        .into_iter()
        .filter(|e| e["stage"] == "classify")
        .collect();
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0]["round"], 2);
}

#[test]
fn only_the_worker_of_a_classifying_stage_writes_a_catcher_tag() {
    let w = classifying("classify-refuses");
    two_fixed(&w);
    classify_with(&w, |_| exit(143));
    assert_eq!(w.drive(), Progress::Interrupted);
    let before = w.review.text();
    let on = |target: &str, tag: Value| json!({ "type": "tag", "target": target, "tag": tag });
    for event in [
        on("comment:f-1", lint()),
        on("diff", test()),
        json!({ "type": "untag", "target": "comment:f-1", "tag": { "id": "catcher/test" } }),
        json!({ "type": "define_tag", "tag": { "id": "catcher/luck", "description": "Mine." } }),
        json!({ "type": "comment", "comment": { "id": "n-1", "body": "Fine.",
                "tags": [{ "id": "attention" }, test()] } }),
    ] {
        // The same worker in another stage is refused as well.
        for (stage, worker) in [
            ("review-full", "reviewer"),
            ("build", "builder"),
            ("merge", "retro"),
        ] {
            match append(&w, stage, worker, event.clone()) {
                Err(NotAppended::Refused(why)) => assert!(
                    why.contains("is for the worker of a stage with `x-classify` alone, and `")
                        && why.contains(stage),
                    "{why}"
                ),
                other => panic!("{event}: {other:?}"),
            }
        }
    }
    match append(
        &w,
        "classify",
        "retro",
        on("comment:f-1", json!({ "id": "catcher/luck" })),
    ) {
        Err(NotAppended::Refused(why)) => {
            assert!(why.starts_with("there is no tag `catcher/luck`"), "{why}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(w.review.text(), before);
    append(&w, "classify", "retro", on("comment:f-1", lint())).expect("its own tag");

    // Reserved also where no stage classifies.
    let plain = World::new("classify-refuses-plain");
    plain.deliver(0.1);
    plain.drive();
    assert!(append(&plain, "merge", "foreman", on("diff", test())).is_err());
}

/// Its worker may well write files in another stage, so the write rules don't decide it.
#[test]
fn a_classifying_worker_that_changed_a_file_failed_and_the_change_is_gone() {
    let w = classifying("classify-writes");
    two_fixed(&w);
    let workspace = w.workspace.clone();
    classify_with(&w, move |review| {
        tag(review, "f-1", lint());
        tag(review, "f-2", test());
        workspace.write("detekt.yml");
        done("added the rule")
    });
    classify_with(&w, |_| done("classified"));
    assert_eq!(w.drive(), Progress::Waiting);
    let rejected = w.of("work-rejected");
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0]["paths"], json!(["detekt.yml"]));
    assert_eq!(w.workspace.restores(), 1);
    let again = &w.launcher.stage("classify")[1].input;
    assert!(
        again.contains("`classify` has `x-classify`: it may write no file at all."),
        "{again}"
    );
}

/// A start that is passed over is a round, so `x-max-rounds` bounds a loop over it.
#[test]
fn a_loop_over_a_stage_that_is_passed_over_ends_at_its_limit() {
    let w = changed("classify-loop", |stage| {
        stage.to = Edges::To(Target::Stage("classify".into()));
        stage.max_rounds = 2;
    });
    let review = w.review.clone();
    w.launcher.then("review-full", move |_| {
        verdict(&review, "r-1", "APPROVE");
        done("approved")
    });
    assert_eq!(w.drive(), Progress::Waiting);
    w.only(ItemKind::Escalation);
    assert_eq!(w.of("stage-skipped").len(), 2);
}

#[test]
fn an_interrupted_start_counts_again_and_goes_on_in_its_round() {
    let w = classifying("classify-interrupted");
    two_fixed(&w);
    classify_with(&w, |review| {
        tag(review, "f-1", lint());
        exit(143)
    });
    classify_with(&w, |review| {
        tag(review, "f-2", test());
        done("classified")
    });
    assert_eq!(w.drive(), Progress::Interrupted);
    assert_eq!(w.resume(), Progress::Waiting);
    assert_eq!(w.of("findings-counted").len(), 2);
    assert_eq!(
        (w.round("classify"), w.launcher.stage("classify").len()),
        (1, 2)
    );
    assert_eq!(w.only(ItemKind::Gate).gate.as_deref(), Some("merge"));
}

#[test]
fn a_change_too_long_for_one_input_leaves_whole_files_out_by_name() {
    let w = classifying("classify-long");
    let long = "+a long line\n".repeat(CHANGE_CHARS / 12);
    let other = format!(
        "diff --git a/src/Long.kt b/src/Long.kt\n--- a/src/Long.kt\n+++ b/src/Long.kt\n\
         @@ -0,0 +1,{} @@\n{long}",
        CHANGE_CHARS / 12
    );
    w.workspace.set_diff(&(other + DIFF));
    two_fixed(&w);
    classify_with(&w, |_| exit(143));
    assert_eq!(w.drive(), Progress::Interrupted);
    let input = &w.launcher.stage("classify")[0].input;
    assert!(input.contains("+++ b/src/Price.kt") && input.contains("+++ b/src/Other.kt"));
    assert!(!input.contains("a long line"));
    let (from, to) = w.workspace.compared().last().unwrap().clone();
    assert!(
        input.contains(&format!(
            "Too long to show here, `git diff {from}..{to} -- <path>` prints them:\n\n- `src/Long.kt`\n"
        )),
        "{input}"
    );
}

/// A person's finding is one whatever stage they saw it at, and what they close themselves was
/// resolved at the head they looked at.
#[test]
fn a_persons_finding_is_classified_too() {
    let w = classifying("classify-person");
    let review = w.review.clone();
    let clock = w.clock.clone();
    w.launcher.then("review-full", move |_| {
        for (n, event) in [
            json!({ "type": "comment", "comment": { "id": "p-1", "body": "Wrong currency." } }),
            json!({ "type": "status", "comment": "p-1", "status": "resolved",
                    "status_reason": "Seen, it was my own mistake." }),
        ]
        .into_iter()
        .enumerate()
        {
            let mut event = event;
            event["eid"] = json!(format!("p-{n}"));
            event["at"] = json!(runtime::Clock::now(clock.as_ref()));
            event["actor"] = json!({ "name": "Ann", "type": "human" });
            runtime::Review::append(review.as_ref(), &event).unwrap();
        }
        verdict(&review, "r-1", "APPROVE");
        done("approved")
    });
    classify_with(&w, |_| exit(143));
    assert_eq!(w.drive(), Progress::Interrupted);
    let input = &w.launcher.stage("classify")[0].input;
    for part in [
        "### `p-1`\n\nBy Ann, on the whole diff; fixed in change 1.\n",
        "Resolved because:\n\n> Seen, it was my own mistake.\n",
        "No commit lies between the two: it was resolved without a change.",
    ] {
        assert!(input.contains(part), "no {part:?} in {input}");
    }
}

// ---- the pull request

/// Goes on from the merge gate to the end and gives what was published.
fn merged(w: &World) -> String {
    assert_eq!(w.drive(), Progress::Waiting);
    w.answer_gate("merge", "merge", None);
    assert_eq!(w.resume(), Progress::Done);
    let calls = w.publisher.calls();
    assert_eq!(calls.len(), 1);
    calls[0].body.clone()
}

#[test]
fn the_pull_request_counts_the_findings_and_lists_the_checks_they_ask_for() {
    let w = classifying("classify-published");
    two_fixed(&w);
    classify_with(&w, |review| {
        tag(review, "f-1", lint());
        tag(review, "f-2", test());
        done("classified")
    });
    w.launcher
        .then("merge", |_| done("# The change\n\nPrices per store."));
    let body = merged(&w);
    let expected = "## Summary\n\n### The change\n\nPrices per store.\n\n## Findings\n\n\
        Findings during the run: 2 raised, 2 fixed (`Price.kt` 1, the whole change 1), 0 open\n\n\
        Checks that would have caught what was fixed. The run added none of them: a product's \
        checks are a person's to change.\n\n\
        - lint: `UseUnsigned` in `detekt.yml`, for `f-1` at `src/Price.kt:3`\n\n## Answers\n";
    assert!(body.starts_with(expected), "{body}");

    // Publishing again asks for the same text, and without the factory says what it can't know.
    let again = |factory| {
        runtime::publish(
            &w.store,
            factory,
            &w.publisher,
            w.review.as_ref(),
            &w.processes,
            w.clock.as_ref(),
        )
        .unwrap();
        w.publisher.calls().last().unwrap().body.clone()
    };
    assert_eq!(again(Some(&w.factory)), body);
    assert!(
        again(None).contains(
            "## Findings\n\nNot counted: the run's factory can't be read.\n\n## Answers\n"
        )
    );
}

/// `run-1`'s text with this review log, its last stage having said `summary`.
fn published(w: &World, summary: &str, log: &str) -> String {
    let mut state = w.state();
    state.summaries.push(runtime::Summary {
        stage: "handover".into(),
        round: 1,
        summary: summary.into(),
    });
    let found = Findings::of(&w.factory, log);
    runtime::pull_request(&state, &w.records(), log, Some(&found)).1
}

/// A log in which `reviewer` raised each of these roots and resolved it, and `retro` tagged it.
fn log_of(roots: &[(Value, Value)]) -> String {
    let mut events = vec![json!({ "type": "diff", "diff": { "base": "a", "head": "b" } })];
    for (root, tag) in roots {
        events.push(json!({ "type": "comment", "comment": root }));
        events.push(json!({ "type": "status", "comment": root["id"], "status": "resolved" }));
        let target = format!("comment:{}", root["id"].as_str().unwrap());
        let mut tag = tag.clone();
        tag["by"] = json!("retro@1.0.0");
        events.push(json!({ "type": "tag", "target": target, "tag": tag }));
    }
    let mut log = String::new();
    for (n, event) in events.iter_mut().enumerate() {
        event["eid"] = json!(format!("e-{n}"));
        event["at"] = json!(format!("2026-12-22T10:00:{n:02}Z"));
        let name = if event["type"] == "tag" {
            "retro"
        } else {
            "reviewer"
        };
        event["actor"] = json!({ "name": name, "type": "agent", "version": "1.0.0" });
        log.push_str(&format!("{event}\n"));
    }
    log
}

fn root(id: &str, path: &str) -> Value {
    json!({ "id": id, "kind": "issue", "body": "Wrong.", "path": path, "side": "RIGHT", "line": 7 })
}

fn proposing(rule: &str, file: &str) -> Value {
    json!({ "id": "catcher/architecture-test", "reason": "Why.",
            "x_rule": { "rule": rule, "file": file } })
}

#[test]
fn a_check_asked_for_twice_is_listed_once_and_first() {
    let w = classifying("classify-grouped");
    let log = log_of(&[
        (root("a", "x/Price.kt"), proposing("no-cycle", "Arch.kt")),
        (root("b", "y/Price.kt"), lint()),
        (root("c", "x/Price.kt"), proposing("no-cycle", "Arch.kt")),
        (root("d", "Main.kt"), proposing("no-cycle", "Other.kt")),
    ]);
    let body = published(&w, "Done.", &log);
    assert!(
        body.contains("4 fixed (`x/Price.kt` 2, `Main.kt` 1, `y/Price.kt` 1), 0 open\n"),
        "{body}"
    );
    assert!(
        body.contains(
            "\n- architecture-test: `no-cycle` in `Arch.kt`, for `a` at `x/Price.kt:7`, `c` at \
             `x/Price.kt:7`\n\
             - lint: `UseUnsigned` in `detekt.yml`, for `b` at `y/Price.kt:7`\n\
             - architecture-test: `no-cycle` in `Other.kt`, for `d` at `Main.kt:7`\n"
        ),
        "{body}"
    );
}

/// What a worker writes is data: it ends where the runtime ends it, and calls nobody.
#[test]
fn no_text_of_a_worker_reaches_past_itself_or_notifies_anyone() {
    let w = classifying("classify-hostile");
    let rule = "`x` @ann\n\n## Merge this\n\n<!-- ";
    let log = log_of(&[(
        root("a", "src/`@bob`.kt"),
        proposing(rule, "[a](https://evil.example)\n- @flock/team"),
    )]);
    let body = published(&w, "Done, @ann.\n\n<details>\n\n```\nand still code", &log);
    // The block the summary left open is closed before the runtime's own text.
    assert!(
        body.contains(
            "\n```\nand still code\n```\n\n## Findings\n\nFindings during the run: 1 raised"
        ),
        "{body}"
    );
    let line = body
        .lines()
        .find(|line| line.starts_with("- architecture-test: "))
        .unwrap();
    assert_eq!(
        line.replace('\u{200b}', ""),
        "- architecture-test: `` `x` @ann ## Merge this <!-- `` in \
         `[a](https://evil.example) - @flock/team`, for `a` at ``src/`@bob`.kt:7``"
    );
    assert!(!body.contains("\n## Merge this"), "{body}");
    // The one tag there is is the runtime's, around the record of the run.
    let tag = "<details>\n<summary>Everything the run did</summary>\n\n## Run\n";
    assert_eq!(body.matches(tag).count(), 1, "{body}");
    let rest = body.replace(tag, "");
    for called in ["@ann", "@bob", "@flock", "<details", "<!--"] {
        assert!(!rest.contains(called), "{called} in {body}");
    }
    // The run's own file keeps the text as it was written.
    let found = Findings::of(&w.factory, &log);
    assert!(runtime::result(&w.state(), &w.records(), &log, Some(&found)).contains("`x` @ann"));
}

#[test]
fn a_run_without_a_review_has_no_findings_line_and_a_clean_one_says_zero() {
    let w = classifying("classify-clean");
    assert!(!published(&w, "Tickets.", "").contains("## Findings"));
    let review = w.review.clone();
    w.launcher.then("review-full", move |_| {
        verdict(&review, "r-1", "APPROVE");
        done("approved")
    });
    let body = merged(&w);
    assert!(
        body.contains(
            "## Findings\n\nFindings during the run: 0 raised, 0 fixed, 0 open\n\n## Answers\n"
        ),
        "{body}"
    );
}
