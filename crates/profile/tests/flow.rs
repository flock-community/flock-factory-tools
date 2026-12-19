//! The flow rules of M5 beyond their one fixture each: how "less checking" is counted (PROFILE
//! §4) and what counts as reaching a stage.

mod common;

use common::{clean, edit, fixture, render, single};
use profile::Rule;

const REVIEW_LIGHT_X_WHEN: &str =
    "          x-when: { orf: { tagBelow: { id: risk, value: 0.3 } } }\n";

#[test]
fn start_edges_are_exempt_from_the_count() {
    // `ticket` reaches `end` past one gate, `prepare` past four checks and a gate; neither has
    // x-when, and the tree is clean.
    let factory = clean(&common::example());
    let profile::Edges::When(start) = &factory.blueprint.start else {
        panic!("start is a list")
    };
    assert!(start.iter().all(|e| e.x_when.is_none()));
}

#[test]
fn equal_counts_need_no_x_when() {
    // review-light (check) then merge (gate): 2; review-full, verify-findings (check), merge: 2.
    let dir = fixture("equal-counts");
    edit(&dir, "factory.yaml", REVIEW_LIGHT_X_WHEN, "");
    clean(&dir);
}

#[test]
fn x_review_counts() {
    let dir = fixture("x-review-counts");
    edit(&dir, "factory.yaml", REVIEW_LIGHT_X_WHEN, "");
    edit(
        &dir,
        "factory.yaml",
        "      prompt: { file: stages/review-full.md }\n",
        "      prompt: { file: stages/review-full.md }\n      x-review: true\n",
    );
    let d = single(&dir);
    assert_eq!(d.rule, Rule::LessCheckingWithoutXWhen, "{d}");
    assert_eq!((d.file.as_str(), d.line), ("factory.yaml", Some(139)));
    assert_eq!(d.path, "/blueprint/stages/qa-run/to/0");
}

#[test]
fn an_edge_that_cannot_reach_end_is_not_less() {
    let dir = fixture("no-end");
    edit(
        &dir,
        "factory.yaml",
        "          when: \"Otherwise.\"\n",
        "          when: \"Otherwise.\"\n        - { stage: spin, when: \"Never done.\" }\n",
    );
    edit(
        &dir,
        "factory.yaml",
        "    merge:\n      worker: foreman\n",
        "    spin:\n      worker: foreman\n      prompt: Again.\n      to: spin\n\n    merge:\n      worker: foreman\n",
    );
    clean(&dir);
}

#[test]
fn on_fail_is_not_followed_when_counting() {
    // Over its edges `loop` never reaches `end`, so it is not less, although through its onFail
    // it would get there past one check, fewer than the two of its siblings.
    let dir = fixture("on-fail-not-counted");
    edit(
        &dir,
        "factory.yaml",
        "          when: \"Otherwise.\"\n",
        "          when: \"Otherwise.\"\n        - { stage: loop, when: \"Retry.\" }\n",
    );
    edit(
        &dir,
        "factory.yaml",
        "    merge:\n      worker: foreman\n",
        "    loop:\n      worker: foreman\n      prompt: Again.\n      x-check:\n        checks: [{ run: \"true\" }]\n        onFail: out\n      to: loop\n\n    out:\n      worker: foreman\n      prompt: Give up.\n      to: end\n\n    merge:\n      worker: foreman\n",
    );
    clean(&dir);
}

#[test]
fn a_stage_reached_only_through_on_fail_is_reachable() {
    let dir = fixture("on-fail-reaches");
    edit(
        &dir,
        "factory.yaml",
        "        onFail: build\n      to: merge\n\n    merge:\n      worker: foreman\n",
        "        onFail: fix\n      to: merge\n\n    fix:\n      worker: builder\n      prompt: Fix the findings.\n      to: verify-findings\n\n    merge:\n      worker: foreman\n",
    );
    clean(&dir);
}

#[test]
fn a_broken_edge_is_reported_alone_not_as_unreachable_stages() {
    let dir = fixture("broken-edge");
    edit(&dir, "factory.yaml", "to: risk\n", "to: risky\n");
    let d = single(&dir);
    assert_eq!(d.rule, Rule::UnknownEdgeTarget, "{d}");
}

#[test]
fn two_foremen_point_at_the_one_the_blueprint_does_not_name() {
    let dir = fixture("two-foremen");
    edit(
        &dir,
        "workers/ops/worker.md",
        "workerRole: triage",
        "workerRole: foreman",
    );
    let d = single(&dir);
    assert_eq!(d.rule, Rule::Foreman, "{d}");
    assert_eq!(
        (d.file.as_str(), d.line, d.path.as_str()),
        ("workers/ops/worker.md", Some(3), "/workerRole")
    );
}

#[test]
fn a_blueprint_naming_another_worker_than_the_foreman() {
    let dir = fixture("not-the-foreman");
    edit(
        &dir,
        "factory.yaml",
        "blueprint:\n  worker: foreman\n",
        "blueprint:\n  worker: ops\n",
    );
    let loaded = profile::load(&dir);
    let rendered = render(&loaded.diagnostics);
    assert_eq!(
        rendered,
        [
            "error[foreman] factory.yaml:72 /blueprint/worker: `blueprint.worker` names `ops`, but the foreman is `foreman`, the one worker with `workerRole: foreman`"
        ]
    );
}

const ORPHANS: &str = "    orphan:\n      worker: foreman\n      prompt: Entered from outside the blueprint.\n      to: orphan-next\n\n    orphan-next:\n      worker: foreman\n      prompt: Follows the entry.\n      to: end\n\n    merge:\n      worker: foreman\n";

#[test]
fn a_stage_an_automation_enters_is_reachable_and_so_is_what_follows_it() {
    let dir = fixture("automation-entry");
    edit(
        &dir,
        "factory.yaml",
        "    merge:\n      worker: foreman\n",
        ORPHANS,
    );
    edit(
        &dir,
        "automations/define-on-idea/automation.md",
        "stage: ticket",
        "stage: orphan",
    );
    clean(&dir);
}

#[test]
fn a_stage_a_benchmark_suite_enters_is_reachable() {
    let dir = fixture("suite-entry");
    edit(
        &dir,
        "factory.yaml",
        "    merge:\n      worker: foreman\n",
        ORPHANS,
    );
    edit(
        &dir,
        "benchmarks/core/suite.yaml",
        "stage: prepare",
        "stage: orphan",
    );
    clean(&dir);
}

#[test]
fn without_an_entry_both_stages_are_unreachable() {
    let dir = fixture("no-entry");
    edit(
        &dir,
        "factory.yaml",
        "    merge:\n      worker: foreman\n",
        ORPHANS,
    );
    let loaded = profile::load(&dir);
    let found: Vec<(Rule, String)> = loaded
        .diagnostics
        .iter()
        .map(|d| (d.rule, d.path.clone()))
        .collect();
    assert_eq!(
        found,
        [
            (Rule::UnreachableStage, "/blueprint/stages/orphan".into()),
            (
                Rule::UnreachableStage,
                "/blueprint/stages/orphan-next".into()
            ),
        ],
        "{:#?}",
        render(&loaded.diagnostics)
    );
}

#[test]
fn an_entry_does_not_make_end_reachable() {
    // `end` counts from `start` only: the orphan reaches it, the blueprint's own path does not.
    let dir = fixture("entry-not-end");
    edit(
        &dir,
        "factory.yaml",
        "    merge:\n      worker: foreman\n",
        ORPHANS,
    );
    edit(
        &dir,
        "automations/define-on-idea/automation.md",
        "stage: ticket",
        "stage: orphan",
    );
    edit(
        &dir,
        "factory.yaml",
        "{ stage: end,    when: \"The gate answered 'approved'.\"",
        "{ stage: prepare, when: \"The gate answered 'approved'.\"",
    );
    edit(
        &dir,
        "factory.yaml",
        "{ stage: end,   when: \"The gate answered 'merge'.\"",
        "{ stage: build, when: \"The gate answered 'merge'.\"",
    );
    let d = single(&dir);
    assert_eq!(d.rule, Rule::EndUnreachable, "{d}");
}

#[test]
fn edges_of_a_parallel_stage_are_exempt_from_the_count() {
    // `notes` reaches `end` past nothing, its siblings past several checks; all are followed.
    let dir = fixture("parallel-exempt");
    edit(
        &dir,
        "factory.yaml",
        "        - { stage: acceptance-tests, when: \"Always: the ticket's examples as black-box tests.\" }\n",
        "        - { stage: acceptance-tests, when: \"Always: the ticket's examples as black-box tests.\" }\n        - { stage: notes, when: \"Always: release notes.\" }\n",
    );
    edit(
        &dir,
        "factory.yaml",
        "    merge:\n      worker: foreman\n",
        "    notes:\n      worker: foreman\n      prompt: Write release notes.\n      to: end\n\n    merge:\n      worker: foreman\n",
    );
    clean(&dir);
}

#[test]
fn the_same_edges_without_x_parallel_need_x_when() {
    let dir = fixture("parallel-dropped");
    edit(
        &dir,
        "factory.yaml",
        "        - { stage: acceptance-tests, when: \"Always: the ticket's examples as black-box tests.\" }\n",
        "        - { stage: acceptance-tests, when: \"Always: the ticket's examples as black-box tests.\" }\n        - { stage: notes, when: \"Always: release notes.\" }\n",
    );
    edit(
        &dir,
        "factory.yaml",
        "    merge:\n      worker: foreman\n",
        "    notes:\n      worker: foreman\n      prompt: Write release notes.\n      to: end\n\n    merge:\n      worker: foreman\n",
    );
    edit(&dir, "factory.yaml", "      x-parallel: true\n", "");
    let d = single(&dir);
    assert_eq!(d.rule, Rule::LessCheckingWithoutXWhen, "{d}");
    assert_eq!(d.path, "/blueprint/stages/prepare/to/2");
}
