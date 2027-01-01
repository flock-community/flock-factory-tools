//! The pure machine on small hand-built blueprints: no files, no processes, no clock.

use std::collections::BTreeMap;
use std::path::PathBuf;

use profile::{
    Analyse, Blueprint, Check, Edge, Edges, Factory, Gate, Stage, StageCheck, Target, When,
};
use runtime::machine::{Decision, Exit, Fact, Refusal, Started, decide, handle};
use runtime::{
    AnalyserRan, AnswerSource, CheckPurpose, CheckResult, Event, FactoryRef, ItemKind,
    LaunchResult, Phase, Publication, RunState, StartMode, Status, rebuild,
};
use serde_json::{Value, json};

// ---- blueprints

fn to(target: &str) -> Edges {
    Edges::To(target_of(target))
}

fn target_of(name: &str) -> Target {
    if name == "end" {
        Target::End
    } else {
        Target::Stage(name.into())
    }
}

fn edge(target: &str, x_when: Option<When>) -> Edge {
    Edge {
        target: target_of(target),
        when: format!("go to {target}"),
        x_when,
    }
}

fn all(targets: &[&str]) -> Edges {
    Edges::When(targets.iter().map(|t| edge(t, None)).collect())
}

fn stage(name: &str, to: Edges) -> Stage {
    Stage {
        name: name.into(),
        worker: format!("{name}-worker"),
        prompt: format!("Do {name}."),
        inputs: None,
        outputs: None,
        gates: Vec::new(),
        to,
        check: None,
        max_rounds: 3,
        parallel: false,
        join: Vec::new(),
        questions: false,
        review: false,
        analyse: None,
        classify: false,
        raw: Value::Null,
    }
}

fn parallel(name: &str, to: Edges) -> Stage {
    Stage {
        parallel: true,
        ..stage(name, to)
    }
}

fn join(name: &str, listed: &[&str], to: Edges) -> Stage {
    Stage {
        join: listed.iter().map(ToString::to_string).collect(),
        ..stage(name, to)
    }
}

fn gradle(on_fail: &str) -> Option<StageCheck> {
    Some(StageCheck {
        checks: vec![Check::Run {
            command: "./gradlew check".into(),
            timeout: None,
        }],
        on_fail: on_fail.into(),
    })
}

fn low_risk() -> When {
    When::Check(Check::TagBelow {
        id: "risk".into(),
        value: 0.3,
    })
}

fn factory(start: Edges, stages: Vec<Stage>) -> Factory {
    Factory {
        root: PathBuf::new(),
        name: "small".into(),
        version: "1.0.0".into(),
        document: Value::Null,
        workers: BTreeMap::new(),
        blueprint: Blueprint {
            worker: "foreman".into(),
            start,
            stages,
        },
        hooks: Vec::new(),
        worker_defaults: Value::Null,
        mcp_servers: None,
        secrets: None,
        learning: None,
        accept: None,
        suites: Vec::new(),
        skill_sources: None,
        tags: Vec::new(),
        addons: None,
        shared_guides: Vec::new(),
        documents: Vec::new(),
        tickets: None,
        limits: profile::Limits::default(),
        stacks: None,
        analysers: Vec::new(),
        not_run: Default::default(),
    }
}

/// `p` starts `a` and `b` together; both lead to the join `j`.
fn diamond() -> Factory {
    factory(
        to("p"),
        vec![
            parallel("p", all(&["a", "b"])),
            stage("a", to("j")),
            stage("b", to("j")),
            join("j", &["a", "b"], to("end")),
        ],
    )
}

// ---- results

fn result(exit_code: i32, structured_output: Option<Value>) -> LaunchResult {
    LaunchResult {
        exit_code,
        is_error: false,
        structured_output,
        session_id: None,
        cost_usd: None,
        turns: None,
        timed_out: false,
        command_line: None,
        ..LaunchResult::default()
    }
}

fn done() -> LaunchResult {
    result(0, Some(json!({ "status": "done", "summary": "done" })))
}

fn chose(stage: &str) -> LaunchResult {
    result(0, Some(json!({ "choice": stage })))
}

fn check(passed: bool) -> CheckResult {
    CheckResult {
        check: "a check".into(),
        passed,
        detail: if passed { "" } else { "it failed" }.into(),
        millis: None,
    }
}

// ---- the machine, driven by hand

struct Sim {
    factory: Factory,
    state: RunState,
    events: Vec<Event>,
    commits: u64,
    sessions: u64,
}

impl Sim {
    fn new(factory: Factory) -> Sim {
        let created = Event::RunCreated {
            id: "run-1".into(),
            factory: FactoryRef {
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
        Sim {
            state: rebuild([&created]).unwrap(),
            factory,
            events: vec![created],
            commits: 0,
            sessions: 0,
        }
    }

    fn try_feed(&mut self, fact: Fact) -> Result<(), Refusal> {
        for event in handle(&self.factory, &self.state, &Default::default(), fact)? {
            self.state.apply(&event);
            self.events.push(event);
        }
        // The state is nothing but the events, folded.
        assert_eq!(rebuild(&self.events).as_ref(), Some(&self.state));
        Ok(())
    }

    fn feed(&mut self, fact: Fact) {
        self.try_feed(fact).expect("the fact fits");
    }

    /// The next decision that needs a worker, a check or a human; the start, the commits and
    /// the machine's own steps are done on the way.
    fn step(&mut self) -> Decision {
        loop {
            match decide(&self.factory, &self.state, &Default::default()) {
                Decision::Begin => self.feed(Fact::Began { head: "c0".into() }),
                Decision::Commit { .. } => {
                    self.commits += 1;
                    self.feed(Fact::Committed {
                        head: format!("c{}", self.commits),
                    });
                }
                Decision::Settle => self.feed(Fact::Settled),
                other => return other,
            }
        }
    }

    /// Starts the batch the machine asks for and says which stages, in which rounds.
    fn launch(&mut self) -> Vec<(String, u64)> {
        let Decision::Launch(batch) = self.step() else {
            panic!("expected a launch, got {:?}", self.step());
        };
        let started = batch
            .iter()
            .map(|launch| {
                self.sessions += 1;
                Started {
                    stage: launch.stage.clone(),
                    session: format!("s{}", self.sessions),
                }
            })
            .collect();
        self.feed(Fact::Launched(started));
        batch.into_iter().map(|l| (l.stage, l.round)).collect()
    }

    fn end(&mut self, exits: &[(&str, LaunchResult)]) {
        let exits = exits.iter().map(|(stage, result)| Exit {
            stage: stage.to_string(),
            result: result.clone(),
            review: None,
            unclassified: None,
            unsolved: None,
        });
        self.feed(Fact::Ended(exits.collect()));
    }

    /// Launches, expects exactly these stages, and lets every worker end `done`.
    fn run(&mut self, expected: &[(&str, u64)]) {
        let launched = self.launch();
        let expected: Vec<(String, u64)> =
            expected.iter().map(|(s, r)| (s.to_string(), *r)).collect();
        assert_eq!(launched, expected);
        let exits: Vec<_> = expected.iter().map(|(s, _)| (s.as_str(), done())).collect();
        self.end(&exits);
    }

    fn choose(&mut self, result: LaunchResult) {
        self.sessions += 1;
        let session = format!("s{}", self.sessions);
        self.feed(Fact::ChoiceStarted {
            session: session.clone(),
        });
        self.feed(Fact::Chosen { session, result });
    }

    fn answer(&mut self, answer: &str, notes: Option<&str>) {
        let id = self
            .state
            .open_items()
            .next()
            .expect("an open item")
            .id
            .clone();
        self.feed(Fact::Answered {
            id,
            answer: answer.into(),
            notes: notes.map(str::to_string),
            source: Some(AnswerSource::Terminal),
        });
    }

    fn finish(&mut self) {
        assert_eq!(self.step(), Decision::Publish);
        self.feed(Fact::Published(Publication::default()));
        assert_eq!(self.step(), Decision::Finished(Status::Done));
    }

    fn types(&self) -> Vec<String> {
        self.events
            .iter()
            .map(|e| json!(e)["type"].as_str().unwrap().to_string())
            .collect()
    }

    fn followed(&self) -> Vec<(Option<String>, Vec<String>)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::EdgesFollowed { stage, to, .. } => Some((stage.clone(), to.clone())),
                _ => None,
            })
            .collect()
    }
}

// ---- before a worker starts

/// `stage` that runs the analyser `coverage` and requires one check before its worker starts.
fn guarded(stage: Stage, on_fail: &str) -> Stage {
    Stage {
        analyse: Some(Analyse {
            analysers: vec!["coverage".into()],
            require: vec![Check::NoOpenBlocking],
            on_fail: on_fail.into(),
        }),
        ..stage
    }
}

fn ran(passed: bool) -> Fact {
    Fact::Analysed(vec![AnalyserRan {
        analyser: "coverage".into(),
        passed,
        already: false,
        hunks: 0,
        detail: if passed { "" } else { "no report" }.into(),
        millis: None,
    }])
}

/// The stage and round the machine wants analysed next.
fn analysing(sim: &mut Sim) -> (String, u64) {
    match sim.step() {
        Decision::Analyse {
            stage,
            round,
            analysers,
        } => {
            assert_eq!(analysers, ["coverage"]);
            (stage, round)
        }
        other => panic!("expected analysers, got {other:?}"),
    }
}

/// The stage and round whose `require` the machine wants evaluated next.
fn requiring(sim: &mut Sim) -> (String, u64) {
    match sim.step() {
        Decision::Evaluate {
            stage,
            round,
            purpose,
            checks,
        } => {
            assert_eq!((purpose, checks.len()), (CheckPurpose::Require, 1));
            (stage.unwrap(), round)
        }
        other => panic!("expected checks, got {other:?}"),
    }
}

/// Two stages of one batch: the one that may not start leaves it, and the other one starts.
#[test]
fn a_stage_that_may_not_start_leaves_the_batch_to_the_others() {
    let mut sim = Sim::new(factory(
        to("p"),
        vec![
            parallel("p", all(&["a", "b"])),
            guarded(stage("a", to("end")), "fix"),
            guarded(stage("b", to("end")), "fix"),
            stage("fix", to("a")),
        ],
    ));
    sim.run(&[("p", 1)]);
    assert_eq!(analysing(&mut sim), ("a".into(), 1));
    sim.feed(ran(true));
    assert_eq!(requiring(&mut sim), ("a".into(), 1));
    sim.feed(Fact::Evaluated(vec![check(false)]));
    // The start counts, without a launch.
    let a = sim.state.stage("a");
    assert_eq!((a.round, a.launches, &a.phase), (1, 0, &Phase::Idle));
    assert_eq!(a.pending, None);

    assert_eq!(analysing(&mut sim), ("b".into(), 1));
    sim.feed(ran(true));
    assert_eq!(requiring(&mut sim), ("b".into(), 1));
    sim.feed(Fact::Evaluated(vec![check(true)]));
    // What a failed is no longer waited for, so its fix starts with b.
    sim.run(&[("b", 1), ("fix", 1)]);

    // At the new head a is judged again, in its second round.
    assert_eq!(analysing(&mut sim), ("a".into(), 2));
    sim.feed(ran(true));
    assert_eq!(requiring(&mut sim), ("a".into(), 2));
    sim.feed(Fact::Evaluated(vec![check(true)]));
    sim.run(&[("a", 2)]);
    sim.finish();
}

/// A failed analyser is failure enough: its facts are missing, so nothing is judged on them.
#[test]
fn a_failed_analyser_leaves_require_unasked() {
    let mut sim = Sim::new(factory(to("a"), vec![guarded(stage("a", to("end")), "a")]));
    for round in 1..=3 {
        assert_eq!(analysing(&mut sim), ("a".into(), round));
        sim.feed(ran(false));
    }
    assert_eq!(sim.step(), Decision::Wait);
    let item = sim.state.open_items().next().unwrap();
    assert_eq!(item.kind, ItemKind::Escalation);
    assert!(item.evidence.contains("no report"), "{}", item.evidence);
    assert_eq!(sim.state.failing.len(), 1);
    assert!(!sim.types().contains(&"stage-started".to_string()));
}

/// Results for other analysers than asked are refused.
#[test]
fn results_must_be_of_the_analysers_asked() {
    let mut sim = Sim::new(factory(to("a"), vec![guarded(stage("a", to("end")), "a")]));
    analysing(&mut sim);
    assert!(matches!(
        sim.try_feed(Fact::Analysed(Vec::new())),
        Err(Refusal::Unexpected(_))
    ));
}

// ---- join

#[test]
fn several_arrivals_at_a_join_give_one_start() {
    let mut sim = Sim::new(diamond());
    sim.run(&[("p", 1)]);
    sim.run(&[("a", 1), ("b", 1)]);
    sim.run(&[("j", 1)]);
    sim.finish();
    assert_eq!(sim.state.stage("j").round, 1);
    assert_eq!(sim.commits, 3, "one commit per quiet point");
}

#[test]
fn a_join_waits_while_a_listed_stage_is_about_to_run_again() {
    let mut sim = Sim::new(diamond());
    sim.run(&[("p", 1)]);
    sim.launch();
    sim.end(&[("a", done()), ("b", result(1, None))]);

    // `a` has arrived, but `b` has not finished once and is about to start.
    assert_eq!(sim.launch(), [("b".to_string(), 2)]);
    assert!(sim.state.stage("j").pending.is_some());
    assert_eq!(sim.state.stage("j").round, 0);
    sim.end(&[("b", done())]);

    sim.run(&[("j", 1)]);
    sim.finish();
}

#[test]
fn a_join_starts_again_after_one_branch_ran_again() {
    let mut blueprint = diamond();
    blueprint.blueprint.stages[3].check = gradle("a");
    let mut sim = Sim::new(blueprint);
    sim.run(&[("p", 1)]);
    sim.run(&[("a", 1), ("b", 1)]);
    sim.run(&[("j", 1)]);
    let Decision::Evaluate { purpose, .. } = sim.step() else {
        panic!("the join has a check");
    };
    assert_eq!(purpose, CheckPurpose::Checks);
    sim.feed(Fact::Evaluated(vec![check(false)]));

    // Only `a` runs again; `b` finished once and that is enough for the join.
    sim.run(&[("a", 2)]);
    sim.run(&[("j", 2)]);
    assert!(matches!(sim.step(), Decision::Evaluate { .. }));
    sim.feed(Fact::Evaluated(vec![check(true)]));
    sim.finish();
    assert_eq!(sim.state.stage("b").round, 1);
}

#[test]
fn a_join_waits_for_a_listed_stage_that_finished_once_and_runs_again() {
    let mut blueprint = diamond();
    blueprint.blueprint.stages[3].check = gradle("p");
    let mut sim = Sim::new(blueprint);
    sim.run(&[("p", 1)]);
    sim.run(&[("a", 1), ("b", 1)]);
    sim.run(&[("j", 1)]);
    assert!(matches!(sim.step(), Decision::Evaluate { .. }));
    sim.feed(Fact::Evaluated(vec![check(false)]));
    sim.run(&[("p", 2)]);
    sim.launch();
    sim.end(&[("a", done()), ("b", result(1, None))]);

    // Both finished in round 1, but `b` is about to start again: no start on `a`'s arrival.
    assert_eq!(sim.launch(), [("b".to_string(), 3)]);
    assert_eq!(sim.state.stage("j").round, 1);
    sim.end(&[("b", done())]);
    sim.run(&[("j", 2)]);
}

#[test]
fn a_join_that_can_never_start_fails_the_run() {
    let mut sim = Sim::new(factory(
        to("a"),
        vec![
            stage("a", to("j")),
            stage("z", to("j")),
            join("j", &["a", "z"], to("end")),
        ],
    ));
    sim.run(&[("a", 1)]);
    assert_eq!(sim.step(), Decision::Finished(Status::Failed));
    assert!(sim.state.failure.as_deref().unwrap().contains("stuck: j"));
    assert_eq!(sim.state.stage("j").round, 0);
}

// ---- order, parallel, end

#[test]
fn ended_stages_are_handled_in_the_order_they_ended() {
    let mut sim = Sim::new(diamond());
    sim.run(&[("p", 1)]);
    sim.launch();
    sim.end(&[("b", done()), ("a", done())]);
    assert_eq!(sim.launch(), [("j".to_string(), 1)]);
    let followed = sim.followed();
    assert_eq!(followed[2].0.as_deref(), Some("b"));
    assert_eq!(followed[3].0.as_deref(), Some("a"));
    let types = sim.types();
    let committed = types.iter().rposition(|t| t == "committed").unwrap();
    assert_eq!(
        types[committed - 2..],
        [
            "worker-exited",
            "worker-exited",
            "committed",
            "edges-followed",
            "edges-followed",
            "stage-started"
        ]
    );
}

#[test]
fn the_run_is_not_done_while_a_parallel_branch_still_runs() {
    let mut sim = Sim::new(factory(
        to("p"),
        vec![
            parallel("p", all(&["a", "b"])),
            stage("a", to("end")),
            stage("b", to("c")),
            stage("c", to("end")),
        ],
    ));
    sim.run(&[("p", 1)]);
    sim.run(&[("a", 1), ("b", 1)]);

    // `a` reached the end, but `c` is about to start.
    assert_eq!(sim.launch(), [("c".to_string(), 1)]);
    assert!(sim.state.reached_end);
    assert_eq!(sim.state.status, Status::Running);
    assert!(!sim.types().contains(&"run-done".to_string()));
    sim.end(&[("c", done())]);
    sim.finish();
    assert_eq!(sim.types().iter().filter(|t| *t == "run-done").count(), 1);
}

#[test]
fn a_parallel_stage_follows_every_eligible_edge_and_no_other() {
    let mut sim = Sim::new(factory(
        to("p"),
        vec![
            parallel(
                "p",
                Edges::When(vec![
                    edge("a", None),
                    edge("b", Some(low_risk())),
                    edge("c", None),
                ]),
            ),
            stage("a", to("end")),
            stage("b", to("end")),
            stage("c", to("end")),
        ],
    ));
    sim.run(&[("p", 1)]);
    let Decision::Evaluate {
        purpose, checks, ..
    } = sim.step()
    else {
        panic!("the edge has a check");
    };
    assert_eq!((purpose, checks.len()), (CheckPurpose::Edges, 1));
    sim.feed(Fact::Evaluated(vec![check(false)]));
    sim.run(&[("a", 1), ("c", 1)]);
    sim.finish();
    assert_eq!(sim.state.stage("b").round, 0);
}

// ---- edges and the foreman

/// A stage `s` with these edges; every other stage goes to the end.
fn routed(edges: Vec<Edge>) -> Sim {
    let mut stages = vec![stage("s", Edges::When(edges))];
    stages.extend(["x", "y", "z"].map(|name| stage(name, to("end"))));
    Sim::new(factory(to("s"), stages))
}

#[test]
fn a_condition_that_holds_is_followed_and_the_foreman_is_not_asked() {
    let mut sim = routed(vec![edge("x", Some(low_risk())), edge("y", None)]);
    sim.run(&[("s", 1)]);
    assert!(matches!(sim.step(), Decision::Evaluate { .. }));
    sim.feed(Fact::Evaluated(vec![check(true)]));
    // A choice here would not be a launch.
    sim.run(&[("x", 1)]);
    sim.finish();
    assert_eq!(sim.state.stage("y").round, 0);
    assert!(!sim.types().contains(&"choice-needed".to_string()));
}

#[test]
fn of_several_conditions_that_hold_the_first_in_the_list_is_followed() {
    let mut sim = routed(vec![
        edge("y", None),
        edge("x", Some(When::Ticket(false))),
        edge("z", Some(low_risk())),
    ]);
    sim.run(&[("s", 1)]);
    assert!(matches!(sim.step(), Decision::Evaluate { .. }));
    sim.feed(Fact::Evaluated(vec![check(true)]));
    sim.run(&[("x", 1)]);
    sim.finish();
    assert_eq!(
        sim.followed()[1],
        (Some("s".to_string()), vec!["x".to_string()])
    );
    assert!(!sim.types().contains(&"choice-needed".to_string()));
}

#[test]
fn when_no_condition_holds_the_foreman_chooses_among_the_edges_without_one() {
    let mut sim = routed(vec![
        edge("x", Some(low_risk())),
        edge("y", None),
        edge("z", None),
    ]);
    sim.run(&[("s", 1)]);
    assert!(matches!(sim.step(), Decision::Evaluate { .. }));
    sim.feed(Fact::Evaluated(vec![check(false)]));
    let Decision::Choose(choice) = sim.step() else {
        panic!("two edges without a condition");
    };
    assert_eq!(choice.eligible, ["y", "z"]);
    assert!(choice.input.contains("- `y`: go to y"), "{}", choice.input);
    assert!(!choice.input.contains("- `x`"), "{}", choice.input);
    // The edge whose condition did not hold is not the foreman's to take.
    sim.choose(chose("x"));
    let Decision::Choose(again) = sim.step() else {
        panic!("asked again");
    };
    assert_eq!(again.attempt, 2);
    sim.choose(chose("z"));
    sim.run(&[("z", 1)]);
    sim.finish();
    assert_eq!(sim.state.stage("x").round, 0);
}

#[test]
fn when_no_condition_holds_a_single_edge_without_one_is_followed() {
    let mut sim = routed(vec![edge("x", Some(low_risk())), edge("y", None)]);
    sim.run(&[("s", 1)]);
    assert!(matches!(sim.step(), Decision::Evaluate { .. }));
    sim.feed(Fact::Evaluated(vec![check(false)]));
    sim.run(&[("y", 1)]);
    sim.finish();
    assert!(!sim.types().contains(&"choice-needed".to_string()));
}

#[test]
fn no_eligible_edge_opens_the_escalation_gate() {
    let small = || {
        let mut s = stage("s", Edges::When(vec![edge("x", Some(low_risk()))]));
        s.max_rounds = 1;
        factory(to("s"), vec![s, stage("x", to("end"))])
    };
    let escalated = || {
        let mut sim = Sim::new(small());
        sim.run(&[("s", 1)]);
        assert!(matches!(sim.step(), Decision::Evaluate { .. }));
        sim.feed(Fact::Evaluated(vec![check(false)]));
        assert_eq!(sim.step(), Decision::Wait);
        assert_eq!(sim.state.status, Status::Escalated);
        let item = sim.state.open_items().next().unwrap();
        assert_eq!(item.kind, ItemKind::Escalation);
        assert_eq!(item.stage.as_deref(), Some("s"));
        assert_eq!(item.answers, ["continue", "rework", "stop"]);
        assert!(
            item.prompt.starts_with("`s` ended with no edge to follow."),
            "{}",
            item.prompt
        );
        assert!(sim.followed().iter().all(|(from, _)| from.is_none()));
        sim
    };

    // One more start, though the stage is at its round limit.
    let mut sim = escalated();
    sim.answer("continue", None);
    assert_eq!(sim.launch(), [("s".to_string(), 2)]);
    assert_eq!(sim.state.granted, 1);
    assert_eq!(sim.state.status, Status::Running);

    let mut sim = escalated();
    sim.answer("stop", None);
    assert_eq!(sim.step(), Decision::Finished(Status::Failed));
    assert_eq!(sim.state.stage("x").round, 0);
}

#[test]
fn a_choice_that_is_not_eligible_is_never_followed() {
    let mut sim = Sim::new(factory(
        all(&["x", "y"]),
        vec![
            stage("x", to("end")),
            stage("y", to("end")),
            stage("z", to("end")),
        ],
    ));
    for attempt in 1..=3 {
        let Decision::Choose(choice) = sim.step() else {
            panic!("two start edges hold");
        };
        assert_eq!(choice.attempt, attempt);
        assert_eq!(choice.eligible, ["x", "y"]);
        assert_eq!(choice.worker, "foreman");
        // A stage that exists, the end, and no answer: none is an eligible target.
        sim.choose(match attempt {
            1 => chose("z"),
            2 => chose("end"),
            _ => result(0, Some(json!({ "status": "done", "summary": "x" }))),
        });
    }
    assert_eq!(sim.step(), Decision::Wait, "no fourth attempt");
    assert!(sim.followed().is_empty());
    assert_eq!(sim.state.status, Status::Escalated);
    assert_eq!(sim.state.open_items().next().unwrap().stage, None);

    // `rework` at the start asks again, with the note.
    sim.answer("rework", Some("Take y."));
    let Decision::Choose(choice) = sim.step() else {
        panic!("the foreman is asked again");
    };
    assert_eq!(choice.attempt, 1);
    assert!(choice.input.contains("Take y."), "{}", choice.input);
    sim.choose(chose("y"));
    sim.run(&[("y", 1)]);
    sim.finish();
    assert_eq!(sim.state.stage("x").round, 0);
    assert_eq!(sim.state.stage("z").round, 0);
}

#[test]
fn an_interrupted_foreman_is_not_an_attempt() {
    let mut sim = Sim::new(factory(
        all(&["x", "y"]),
        vec![stage("x", to("end")), stage("y", to("end"))],
    ));
    assert!(matches!(sim.step(), Decision::Choose(_)));
    sim.choose(result(143, None));
    assert_eq!(sim.step(), Decision::Interrupted);
    assert_eq!(sim.step(), Decision::Interrupted, "only resume goes on");

    sim.feed(Fact::Resumed);
    let Decision::Choose(choice) = sim.step() else {
        panic!("the foreman is asked again");
    };
    assert_eq!(choice.attempt, 1);
    assert_eq!(choice.number, 2, "a directory of its own");
}

#[test]
fn edges_to_one_target_need_no_choice() {
    let mut sim = Sim::new(factory(
        Edges::When(vec![edge("x", None), edge("x", None)]),
        vec![stage("x", to("end"))],
    ));
    sim.run(&[("x", 1)]);
    sim.finish();
}

// ---- gates and rounds

#[test]
fn a_stage_waiting_at_its_gate_starts_again_only_after_the_answer() {
    let mut gated = stage("g", to("end"));
    gated.gates = vec![Gate {
        name: "ok".into(),
        prompt: "Is it ok?".into(),
        outputs: "yes or no".into(),
        answers: vec!["yes".into(), "no".into()],
    }];
    let mut failing = stage("f", to("end"));
    failing.check = gradle("g");
    let mut sim = Sim::new(factory(
        to("p"),
        vec![parallel("p", all(&["g", "f"])), gated, failing],
    ));
    sim.run(&[("p", 1)]);
    sim.run(&[("g", 1), ("f", 1)]);
    assert!(matches!(sim.step(), Decision::Evaluate { .. }));
    sim.feed(Fact::Evaluated(vec![check(false)]));

    // `f` sends the run to `g`, which is in the middle of a round.
    assert_eq!(sim.step(), Decision::Wait);
    assert_eq!(sim.state.stage("g").phase, Phase::Gates);
    assert!(sim.state.stage("g").pending.is_some());

    sim.answer("yes", None);
    assert_eq!(sim.launch(), [("g".to_string(), 2)]);
}

#[test]
fn a_restart_keeps_the_round_and_a_new_start_counts() {
    let mut sim = Sim::new(factory(to("a"), vec![stage("a", to("end"))]));
    sim.launch();
    sim.end(&[("a", result(143, None))]);
    assert_eq!(sim.step(), Decision::Interrupted);
    assert_eq!(sim.commits, 0, "nothing is committed");

    sim.feed(Fact::Resumed);
    let Decision::Launch(batch) = sim.step() else {
        panic!("the stage starts again");
    };
    assert_eq!(batch[0].mode, StartMode::Restart);
    assert_eq!((batch[0].round, batch[0].launch), (1, 2));
    assert_eq!(sim.launch(), [("a".to_string(), 1)]);

    // A failure is a new start.
    sim.end(&[("a", result(1, None))]);
    assert_eq!(sim.launch(), [("a".to_string(), 2)]);
}

// ---- failures and the round limit

/// `a` leads to `b`, whose check sends the run back to `a`; each may start once.
fn loop_of_two() -> Factory {
    let mut a = stage("a", to("b"));
    a.max_rounds = 1;
    let mut b = stage("b", to("end"));
    b.max_rounds = 1;
    b.check = gradle("a");
    factory(to("a"), vec![a, b])
}

#[test]
fn a_failed_worker_starts_its_own_stage_and_a_failed_check_goes_to_on_fail() {
    let mut blueprint = loop_of_two();
    for stage in &mut blueprint.blueprint.stages {
        stage.max_rounds = 3;
    }
    let mut sim = Sim::new(blueprint);
    sim.run(&[("a", 1)]);
    sim.launch();
    sim.end(&[("b", result(1, None))]);

    // The worker failed: `b` again, and no check ran on what it left behind.
    assert_eq!(sim.launch(), [("b".to_string(), 2)]);
    assert_eq!(sim.state.stage("a").round, 1);
    sim.end(&[("b", done())]);

    // The check failed: `a`, as `onFail` says.
    assert!(matches!(sim.step(), Decision::Evaluate { .. }));
    sim.feed(Fact::Evaluated(vec![check(false)]));
    assert_eq!(sim.launch(), [("a".to_string(), 2)]);
}

#[test]
fn an_escalation_answer_raises_every_stages_limit_by_one() {
    let mut sim = Sim::new(loop_of_two());
    let fail_the_check = |sim: &mut Sim| {
        assert!(matches!(sim.step(), Decision::Evaluate { .. }));
        sim.feed(Fact::Evaluated(vec![check(false)]));
    };
    let escalated_at = |sim: &mut Sim, stage: &str| {
        assert_eq!(sim.step(), Decision::Wait);
        assert_eq!(sim.state.status, Status::Escalated);
        let open: Vec<_> = sim.state.open_items().collect();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].kind, ItemKind::Escalation);
        assert_eq!(open[0].stage.as_deref(), Some(stage));
    };
    sim.run(&[("a", 1)]);
    sim.run(&[("b", 1)]);
    fail_the_check(&mut sim);
    escalated_at(&mut sim, "a");
    assert_eq!(sim.state.granted, 0);

    // One answer: `a` and `b` each start once more, though both were at their limit.
    sim.answer("continue", None);
    assert_eq!(sim.state.granted, 1);
    sim.run(&[("a", 2)]);
    sim.run(&[("b", 2)]);

    // The grant is used up: the next failure escalates again.
    fail_the_check(&mut sim);
    escalated_at(&mut sim, "a");
    assert_eq!(sim.state.stage("a").round, 2);

    sim.answer("rework", Some("try the other way"));
    assert_eq!(sim.state.granted, 2);
    sim.run(&[("a", 3)]);
    sim.run(&[("b", 3)]);
    assert!(matches!(sim.step(), Decision::Evaluate { .. }));
    sim.feed(Fact::Evaluated(vec![check(true)]));
    sim.finish();
}

// ---- refusals

#[test]
fn a_fact_that_does_not_fit_is_refused() {
    let mut sim = Sim::new(diamond());
    sim.run(&[("p", 1)]);
    assert!(matches!(sim.step(), Decision::Launch(_)));
    let before = sim.events.len();

    let unexpected = |refused: Result<(), Refusal>| {
        assert!(
            matches!(refused, Err(Refusal::Unexpected(_))),
            "{refused:?}"
        );
    };
    unexpected(sim.try_feed(Fact::Committed { head: "c9".into() }));
    unexpected(sim.try_feed(Fact::Evaluated(vec![check(true)])));
    unexpected(sim.try_feed(Fact::Published(Publication::default())));
    unexpected(sim.try_feed(Fact::Began { head: "c0".into() }));
    unexpected(sim.try_feed(Fact::Chosen {
        session: "s".into(),
        result: chose("a"),
    }));
    // The machine planned `a` and `b`; nothing else starts, and nothing ends that isn't running.
    unexpected(sim.try_feed(Fact::Launched(vec![Started {
        stage: "j".into(),
        session: "s".into(),
    }])));
    unexpected(sim.try_feed(Fact::Ended(vec![Exit {
        stage: "a".into(),
        result: done(),
        review: None,
        unclassified: None,
        unsolved: None,
    }])));
    let unknown = sim.try_feed(Fact::Answered {
        id: "run-1.1".into(),
        answer: "continue".into(),
        notes: None,
        source: None,
    });
    assert!(matches!(unknown, Err(Refusal::UnknownItem { .. })));
    assert_eq!(sim.events.len(), before, "a refused fact leaves no event");
}
