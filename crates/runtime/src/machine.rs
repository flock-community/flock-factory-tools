//! The state machine of DESIGN §3, without any I/O: the run's state and the factory in, the
//! next thing to do out. Every rule of the run lives here; the driver only executes.
//!
//! [`decide`] says which effect the run needs next. The driver performs it and reports back
//! with a [`Fact`]; [`handle`] turns the fact into events and goes on as far as it can without
//! another effect.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use profile::{Addon, Check, Edges, Factory, Stage, Target, When};

use crate::addons::lesson_shape;
use crate::documents::{Handout, StartDocuments};
use crate::event::{AnalyserRan, CheckPurpose, CheckResult, Event, StartMode, WaitingAt};
use crate::input::{addon_paths, answers_input, choice_input, render_causes, stage_input_with};
use crate::markdown::demote;
use crate::seam::{LaunchResult, Publication, Resume, WorkerProgram};
use crate::state::{
    AnswerSource, Cause, ClosedThread, DriveOptions, END, Item, ItemKind, Outcome, Phase, Question,
    RECHECKS, RunState, Status, Stuck,
};

/// DESIGN §3 rule 5: the foreman is asked three times at most.
pub const CHOICE_ATTEMPTS: u32 = 3;

/// The answers of the implicit escalation gate (Open Factory Profile §3).
pub const ESCALATION_ANSWERS: [&str; 3] = ["continue", "rework", "stop"];

/// SIGTERM: interrupted, not failed.
pub(crate) const INTERRUPTED: i32 = 143;

/// DESIGN §3: a failed worker's last message goes to the next start, cut at this many
/// characters.
pub const MESSAGE_CHARS: usize = 2000;

/// The effect the run needs next.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// First drive: read the head, write the review's first `diff` event. Then [`Fact::Began`].
    Begin,
    /// Start these workers together and wait for all of them: [`Fact::Launched`] before,
    /// [`Fact::Ended`] after.
    Launch(Vec<Launch>),
    /// No worker runs: check the head and the changed paths against
    /// [`ended_workers`]; then commit once and write a `diff` event if the head moved, and
    /// [`Fact::Committed`], or put the work back and [`Fact::Rejected`].
    Commit {
        /// The commit message.
        message: String,
    },
    /// Count the run's fixed findings, before anything else of the stage. Then
    /// [`Fact::Counted`].
    CountFixed {
        /// The stage, which has `x-classify`.
        stage: String,
        /// The round that is about to start.
        round: u64,
    },
    /// Run these analysers on the run's diff and write what they find to the review, before
    /// the stage's worker starts. Then [`Fact::Analysed`].
    Analyse {
        /// The stage.
        stage: String,
        /// The round that is about to start.
        round: u64,
        /// Their ids, in order.
        analysers: Vec<String>,
    },
    /// Evaluate these checks, in order. Then [`Fact::Evaluated`].
    Evaluate {
        /// The stage; `None` for the edges of the run's start.
        stage: Option<String>,
        /// Its round.
        round: u64,
        /// The stage's own checks, its edges' conditions, or what it requires before its worker
        /// starts.
        purpose: CheckPurpose,
        /// What to evaluate.
        checks: Vec<Check>,
    },
    /// Ask the foreman: [`Fact::ChoiceStarted`] before, [`Fact::Chosen`] after.
    Choose(Choice),
    /// Gates or questions are open and nothing else can be done.
    Wait,
    /// Workers were stopped; only [`Fact::Resumed`] goes on.
    Interrupted,
    /// The run is done: call the publisher. Then [`Fact::Published`].
    Publish,
    /// The run is over, `done` or `failed`.
    Finished(Status),
    /// The machine can go on by itself: [`Fact::Settled`].
    Settle,
}

/// One worker to start.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    /// The stage.
    pub stage: String,
    /// Its worker.
    pub worker: String,
    /// The round this launch runs in.
    pub round: u64,
    /// The launch within the round, from 1.
    pub launch: u64,
    /// A new round, a resumed question session, or a restart.
    pub mode: StartMode,
    /// The session to go on with, and the answers.
    pub resume: Option<Resume>,
    /// The worker's input.
    pub input: String,
    /// The product's add-ons the start is given, by path, in the order given.
    pub addons: Vec<String>,
    /// The product's documents the start is given and those left out; `None` without
    /// `x-documents`.
    pub documents: Option<StartDocuments>,
}

/// One question to the foreman.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    /// The stage whose edges it chooses among; `None` at the run's start.
    pub stage: Option<String>,
    /// That stage's round.
    pub round: u64,
    /// The blueprint's worker.
    pub worker: String,
    /// The only targets accepted.
    pub eligible: Vec<String>,
    /// 1 to 3.
    pub attempt: u32,
    /// The foreman's launch for this round's choice, from 1: names its directory.
    pub number: u64,
    /// The foreman's input.
    pub input: String,
}

/// What the driver did or learned.
#[derive(Debug, Clone, PartialEq)]
pub enum Fact {
    /// The branch head at the first drive.
    Began {
        /// The head.
        head: String,
    },
    /// The batch of [`Decision::Launch`] is about to start, each under this session.
    Launched(Vec<Started>),
    /// Every worker of the batch has exited, in the order they ended.
    Ended(Vec<Exit>),
    /// The driver was asked to stop and ended the batch's workers; they are interrupted,
    /// whatever they returned.
    Stopped(Vec<Exit>),
    /// The quiet point's commit.
    Committed {
        /// The head after it.
        head: String,
    },
    /// The quiet point's check failed; the worktree and the branch are back at the last commit.
    Rejected {
        /// Where a worker left the branch head, when it moved it.
        moved: Option<String>,
        /// Changed paths no write rule of a stage that ended covers.
        paths: Vec<String>,
        /// What the changes under the add-on folder break, as `path: rule`.
        addons: Vec<String>,
    },
    /// How many findings of the run are fixed, for [`Decision::CountFixed`].
    Counted(u64),
    /// One result per analyser of [`Decision::Analyse`], in order.
    Analysed(Vec<AnalyserRan>),
    /// One result per check of [`Decision::Evaluate`], in order.
    Evaluated(Vec<CheckResult>),
    /// The foreman is about to start.
    ChoiceStarted {
        /// Its session.
        session: String,
    },
    /// The foreman has exited.
    Chosen {
        /// Its session.
        session: String,
        /// Its result.
        result: LaunchResult,
    },
    /// The driver was asked to stop and ended the foreman: interrupted, whatever it returned.
    ChoiceStopped {
        /// Its session.
        session: String,
        /// Its result.
        result: LaunchResult,
    },
    /// An answer was found in `answers/`.
    Answered {
        /// The item.
        id: String,
        /// The answer.
        answer: String,
        /// The notes.
        notes: Option<String>,
        /// Where it was given, if the file says.
        source: Option<AnswerSource>,
    },
    /// A close was found in `closed/`.
    Closed(ClosedThread),
    /// The publisher was called.
    Published(Publication),
    /// `resume`: the worktree is back at the last commit.
    Resumed,
    /// A drive or resume took the run, with workers run by this program.
    Driving(WorkerProgram),
    /// A drive or resume took the run with these options.
    Options {
        /// `resume` rather than `drive`.
        resume: bool,
        /// What it was given.
        options: DriveOptions,
    },
    /// Answer to [`Decision::Settle`].
    Settled,
}

/// A worker about to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    /// The stage.
    pub stage: String,
    /// The session it runs under.
    pub session: String,
}

/// A worker that exited.
#[derive(Debug, Clone, PartialEq)]
pub struct Exit {
    /// The stage.
    pub stage: String,
    /// The launcher's result.
    pub result: LaunchResult,
    /// For a stage with `x-review`: what its worker left in the review log. `None` counts as
    /// nothing left.
    pub review: Option<ReviewLeft>,
    /// For a stage with `x-classify`: which fixed findings its worker did not classify as the
    /// profile asks, and how to. `None` when it owes nothing.
    pub unclassified: Option<String>,
    /// For the stage that solves a conflict: where it left markers. `None` when nowhere.
    pub unsolved: Option<String>,
}

/// What a worker left in the run's review log (DESIGN §3 rule 9).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReviewLeft {
    /// The verdicts of the `review` events it appended during this start, in log order.
    pub verdicts: Vec<String>,
    /// The ids of the open thread roots with `blocking: true` it authored.
    pub blocking: Vec<String>,
}

/// Why the machine refuses a fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// No gate or question has this id.
    UnknownItem {
        /// The id.
        id: String,
    },
    /// The item has its answer.
    AlreadyAnswered {
        /// The id.
        id: String,
    },
    /// The answer is not one the item accepts.
    AnswerNotAllowed {
        /// The id.
        id: String,
        /// The answer given.
        answer: String,
        /// The answers accepted.
        allowed: Vec<String>,
    },
    /// The fact doesn't fit where the run is.
    Unexpected(String),
}

/// The name an edge target has in events and choices.
pub fn target_name(target: &Target) -> String {
    match target {
        Target::Stage(name) => name.clone(),
        Target::End => END.to_string(),
    }
}

/// Whether this answer may be given to this item now.
pub fn check_answer<'a>(state: &'a RunState, id: &str, answer: &str) -> Result<&'a Item, Refusal> {
    let id = id.to_string();
    let Some(item) = state.items.iter().find(|item| item.id == id) else {
        return Err(Refusal::UnknownItem { id });
    };
    if item.answer.is_some() {
        return Err(Refusal::AlreadyAnswered { id });
    }
    // A question has no list: it takes free text.
    if !item.answers.is_empty() && !item.answers.iter().any(|allowed| allowed == answer) {
        return Err(Refusal::AnswerNotAllowed {
            id,
            answer: answer.to_string(),
            allowed: item.answers.clone(),
        });
    }
    Ok(item)
}

/// The stages that ended at this quiet point, with their workers: whose write rules cover the
/// changed paths.
pub fn ended_workers(factory: &Factory, state: &RunState) -> Vec<(String, String)> {
    state
        .queue
        .iter()
        .flatten()
        .filter(|name| matches!(state.stage(name).phase, Phase::Ended(_)))
        .filter_map(|name| {
            let stage = factory.blueprint.stage(name)?;
            Some((name.clone(), stage.worker.clone()))
        })
        .collect()
}

/// What the product repository gives the run's workers (profile §9 and §15).
#[derive(Debug, Clone, Default)]
pub struct Product {
    /// The accepted add-ons, as the run kept them at `run start`.
    pub addons: Vec<Addon>,
    /// The stages whose worker may write a lesson file under the add-on folder: the write rules
    /// are a seam, so the driver asks them and the machine only reads the answer.
    pub proposers: BTreeSet<String>,
    /// What each worker is given of the product's documents, as the run kept it at `run start`;
    /// empty without `x-documents`.
    pub documents: BTreeMap<String, Handout>,
}

/// The effect the run needs next.
pub fn decide(factory: &Factory, state: &RunState, product: &Product) -> Decision {
    match next(factory, state, product) {
        Next::Begin => Decision::Begin,
        Next::Publish => Decision::Publish,
        Next::Finished(status) => Decision::Finished(status),
        Next::Interrupted => Decision::Interrupted,
        Next::Commit => Decision::Commit {
            message: commit_message(state),
        },
        Next::Checks(stage, checks) => Decision::Evaluate {
            round: state.stage(&stage).round,
            stage: Some(stage),
            purpose: CheckPurpose::Checks,
            checks,
        },
        Next::EdgeChecks(origin, checks) => Decision::Evaluate {
            round: state.node(&origin).round,
            stage: origin,
            purpose: CheckPurpose::Edges,
            checks,
        },
        Next::Count(start) => Decision::CountFixed {
            stage: start.stage,
            round: start.round,
        },
        Next::Analyse(start, analysers) => Decision::Analyse {
            stage: start.stage,
            round: start.round,
            analysers,
        },
        Next::Require(start, checks) => Decision::Evaluate {
            stage: Some(start.stage),
            round: start.round,
            purpose: CheckPurpose::Require,
            checks,
        },
        Next::Choose(origin) => match choice(factory, state, &origin) {
            Some(choice) => Decision::Choose(choice),
            None => Decision::Settle,
        },
        Next::Launch(batch) => Decision::Launch(batch),
        Next::Wait => Decision::Wait,
        Next::Fail(..)
        | Next::Ask(..)
        | Next::Gates(_)
        | Next::Route(_)
        | Next::Escalate(_)
        | Next::Conclude(_) => Decision::Settle,
    }
}

/// The events a fact leads to, up to the next effect. The state is not changed: apply the
/// events to it.
pub fn handle(
    factory: &Factory,
    state: &RunState,
    product: &Product,
    fact: Fact,
) -> Result<Vec<Event>, Refusal> {
    let mut turn = Turn {
        factory,
        product,
        state: state.clone(),
        events: Vec::new(),
    };
    turn.take(fact)?;
    turn.settle();
    Ok(turn.events)
}

/// Where the run is: an effect the driver must perform, or a step the machine takes alone.
enum Next {
    Begin,
    Publish,
    Finished(Status),
    Interrupted,
    Commit,
    Checks(String, Vec<Check>),
    EdgeChecks(Option<String>, Vec<Check>),
    Choose(Option<String>),
    /// The start that is due happens only when there is something to classify.
    Count(Due),
    /// The start that is due needs its analysers.
    Analyse(Due, Vec<String>),
    /// The start that is due needs these checks to hold.
    Require(Due, Vec<Check>),
    Launch(Vec<Launch>),
    Wait,
    /// The worker failed its stage.
    Fail(String, String),
    /// The worker ended with questions.
    Ask(String, Vec<Question>),
    /// The checks passed and the stage has gates.
    Gates(String),
    /// The edges need no check to be evaluated.
    Route(Option<String>),
    /// These stages would start past their round limit.
    Escalate(Vec<String>),
    /// Nothing runs, waits or can start: done, or stuck for this reason.
    Conclude(Result<(), String>),
}

/// A start of a stage whose worker has not started.
struct Due {
    stage: String,
    round: u64,
}

fn next(factory: &Factory, state: &RunState, product: &Product) -> Next {
    match state.status {
        Status::Created => return Next::Begin,
        Status::Done if state.published => return Next::Finished(Status::Done),
        Status::Done => return Next::Publish,
        Status::Failed => return Next::Finished(Status::Failed),
        Status::Running | Status::Waiting | Status::Escalated => {}
    }
    if state.again.is_some() && state.interrupted() {
        return Next::Conclude(Err(
            "interrupted: a rerun is not resumed, start it again".into()
        ));
    }
    if state.in_flight() {
        return Next::Interrupted;
    }
    if state.uncommitted {
        return Next::Commit;
    }
    if let Some(origin) = state.queue.first() {
        return next_for(factory, state, origin);
    }
    let (batch, over) = plan(factory, state, product);
    if !over.is_empty() {
        return Next::Escalate(over);
    }
    if let Some(before) = batch
        .iter()
        .find_map(|launch| before_start(factory, state, launch))
    {
        return before;
    }
    if !batch.is_empty() {
        return Next::Launch(batch);
    }
    if state.open_items().next().is_some() {
        return Next::Wait;
    }
    Next::Conclude(conclusion(state))
}

/// Profile §13 and §14: what still has to run at the current head before this launch, if
/// anything. A session that goes on with the answers to its questions is not a start.
fn before_start(factory: &Factory, state: &RunState, launch: &Launch) -> Option<Next> {
    if launch.resume.is_some() {
        return None;
    }
    let stage = factory.blueprint.stage(&launch.stage)?;
    let node = state.stage(&launch.stage);
    let due = Due {
        stage: launch.stage.clone(),
        round: launch.round,
    };
    if stage.classify && node.counted != state.head {
        return Some(Next::Count(due));
    }
    let analyse = stage.analyse.as_ref()?;
    if node.analysed != state.head {
        Some(Next::Analyse(due, analyse.analysers.clone()))
    } else if !analyse.require.is_empty() && node.required != state.head {
        Some(Next::Require(due, analyse.require.clone()))
    } else {
        None
    }
}

/// The next step for the stage at the head of the quiet point's queue.
fn next_for(factory: &Factory, state: &RunState, origin: &Option<String>) -> Next {
    let stage = origin
        .as_deref()
        .and_then(|name| factory.blueprint.stage(name));
    let broken = || {
        let name = origin.as_deref().unwrap_or("the start");
        Next::Conclude(Err(format!(
            "{name} can't be handled: it is not a stage of this factory at a point the runtime knows"
        )))
    };
    match (&state.node(origin).phase, stage) {
        (Phase::Ended(Outcome::Failed { reason }), Some(stage)) => {
            Next::Fail(stage.name.clone(), reason.clone())
        }
        (Phase::Ended(Outcome::Questions { questions }), Some(_)) if state.again.is_some() => {
            let asked: Vec<&str> = questions.iter().map(|q| q.question.trim()).collect();
            Next::Conclude(Err(format!(
                "the worker ended with questions, and nobody answers a rerun: {}",
                asked.join(" / ")
            )))
        }
        (Phase::Ended(Outcome::Questions { questions }), Some(stage)) => {
            Next::Ask(stage.name.clone(), questions.clone())
        }
        (Phase::Ended(Outcome::Done { .. }), Some(stage)) => match &stage.check {
            Some(check) if !check.checks.is_empty() => {
                Next::Checks(stage.name.clone(), check.checks.clone())
            }
            _ => after_checks(factory, state, origin, stage),
        },
        (Phase::Checked, Some(stage)) => after_checks(factory, state, origin, stage),
        (Phase::Passed, Some(stage)) if state.again.is_some() => {
            after_checks(factory, state, origin, stage)
        }
        (Phase::Passed, _) if edges_of(factory, state, origin).is_some() => {
            edges(factory, state, origin)
        }
        (Phase::Choosing { .. }, _) if edges_of(factory, state, origin).is_some() => {
            Next::Choose(origin.clone())
        }
        _ => broken(),
    }
}

fn after_checks(
    factory: &Factory,
    state: &RunState,
    origin: &Option<String>,
    stage: &Stage,
) -> Next {
    // A rerun is of the stage alone: its gates and edges are the other run's.
    if state.again.is_some() {
        Next::Conclude(Ok(()))
    } else if stage.gates.is_empty() {
        edges(factory, state, origin)
    } else {
        Next::Gates(stage.name.clone())
    }
}

fn edges(factory: &Factory, state: &RunState, origin: &Option<String>) -> Next {
    let checks = edge_checks(factory, state, origin);
    if checks.is_empty() {
        Next::Route(origin.clone())
    } else {
        Next::EdgeChecks(origin.clone(), checks)
    }
}

fn edges_of<'a>(
    factory: &'a Factory,
    state: &RunState,
    origin: &Option<String>,
) -> Option<Cow<'a, Edges>> {
    match origin {
        Some(name) => factory
            .blueprint
            .stage(name)
            .map(|stage| Cow::Borrowed(&stage.to)),
        // OFS lets a benchmark enter at a stage: the start then has one edge, to it.
        None => Some(match &state.entry {
            Some(entry) => Cow::Owned(Edges::To(Target::Stage(entry.clone()))),
            None => Cow::Borrowed(&factory.blueprint.start),
        }),
    }
}

/// The checks among the edges' `x-when`, in edge order.
fn edge_checks(factory: &Factory, state: &RunState, origin: &Option<String>) -> Vec<Check> {
    match edges_of(factory, state, origin).as_deref() {
        Some(Edges::When(list)) => list
            .iter()
            .filter_map(|edge| match &edge.x_when {
                Some(When::Check(check)) => Some(check.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// What can start at this quiet point, and which stages would start past their round limit.
fn plan(factory: &Factory, state: &RunState, product: &Product) -> (Vec<Launch>, Vec<String>) {
    let (mut batch, mut over) = (Vec::new(), Vec::new());
    let only = state.again.as_ref().map(|again| &again.stage);
    for stage in &factory.blueprint.stages {
        if only.is_some_and(|only| *only != stage.name) {
            continue;
        }
        let node = state.stage(&stage.name);
        let role = factory
            .workers
            .get(&stage.worker)
            .map_or("custom", |worker| worker.role.as_str());
        let given = profile::addons::for_start(
            &product.addons,
            &factory.shared_guides,
            role,
            &stage.worker,
            &stage.name,
        );
        let documents = product.documents.get(&stage.worker);
        let shape = (factory.addons.is_some() && product.proposers.contains(&stage.name))
            .then(|| lesson_shape(factory, state));
        let paths: Vec<String> = given.iter().map(|addon| addon.path.clone()).collect();
        let again = |mode| {
            // A session that was resumed with answers is resumed with them again.
            let resume = node.answers.clone().map(|answers| Resume {
                session: node.session.clone().unwrap_or_default(),
                answers,
            });
            Launch {
                stage: stage.name.clone(),
                worker: stage.worker.clone(),
                round: node.round,
                launch: node.launches + 1,
                mode,
                // A resumed session had the add-ons' text at its start.
                input: match &resume {
                    Some(resume) => answers_input(&resume.answers) + &addon_paths(&given),
                    None => stage_input_with(
                        state,
                        stage,
                        node.round,
                        &node.causes,
                        &given,
                        shape.as_deref(),
                        documents,
                    ),
                },
                // It has the documents too: profile §15 gives it none again.
                documents: documents.map(|handout| match &resume {
                    Some(_) => StartDocuments::default(),
                    None => handout.names(),
                }),
                resume,
                addons: paths.clone(),
            }
        };
        match (&node.phase, &node.pending) {
            (Phase::Resume, _) => batch.push(again(StartMode::Resume)),
            (Phase::Restart, _) => batch.push(again(StartMode::Restart)),
            // A rerun's start happened: what let it start then is not asked of today's factory.
            (Phase::Idle, Some(causes))
                if only.is_some() || (node.escalation.is_none() && join_ready(state, stage)) =>
            {
                let limit = stage.max_rounds + state.granted;
                let stuck = state.stuck.is_some() && causes.iter().any(Cause::is_command);
                if only.is_none() && (stuck || node.round + 1 > limit) {
                    over.push(stage.name.clone());
                } else {
                    batch.push(Launch {
                        stage: stage.name.clone(),
                        worker: stage.worker.clone(),
                        round: node.round + 1,
                        launch: 1,
                        mode: StartMode::Start,
                        resume: None,
                        input: stage_input_with(
                            state,
                            stage,
                            node.round + 1,
                            causes,
                            &given,
                            shape.as_deref(),
                            documents,
                        ),
                        addons: paths.clone(),
                        documents: documents.map(Handout::names),
                    });
                }
            }
            _ => {}
        }
    }
    (batch, over)
}

/// `x-join`: every listed stage has finished at least once, and none is running, waiting on a
/// human or about to start.
fn join_ready(state: &RunState, stage: &Stage) -> bool {
    stage.join.iter().all(|listed| {
        let node = state.stage(listed);
        node.finished >= 1 && !node.active()
    })
}

fn conclusion(state: &RunState) -> Result<(), String> {
    let waiting: Vec<&str> = state
        .stages
        .iter()
        .filter(|(_, node)| node.active())
        .map(|(name, _)| name.as_str())
        .collect();
    if !waiting.is_empty() {
        // DESIGN is silent on a join whose listed stages never all finish. Ending the run as
        // done would skip the work that was asked for, so it fails.
        return Err(format!(
            "stuck: {} can never start, the stages it joins will not all finish",
            waiting.join(", ")
        ));
    }
    if state.reached_end {
        Ok(())
    } else {
        Err("stuck: nothing is running or waiting, and no edge has reached the end".into())
    }
}

fn commit_message(state: &RunState) -> String {
    let stages: Vec<String> = state
        .queue
        .iter()
        .flatten()
        .map(|name| format!("{name} {}", state.stage(name).round))
        .collect();
    format!("factory {}: {}", state.id, stages.join(", "))
}

fn choice(factory: &Factory, state: &RunState, origin: &Option<String>) -> Option<Choice> {
    let node = state.node(origin);
    let Phase::Choosing {
        eligible,
        attempts,
        refused,
        ..
    } = &node.phase
    else {
        return None;
    };
    Some(Choice {
        stage: origin.clone(),
        round: node.round,
        worker: factory.blueprint.worker.clone(),
        eligible: eligible.clone(),
        attempt: attempts + 1,
        number: node.choices + 1,
        input: choice_input(factory, state, origin, eligible, refused),
    })
}

/// How a stage's worker ended. DESIGN §4: the exit code, then `is_error`, then the output.
fn classify(stage: &Stage, result: &LaunchResult) -> Outcome {
    let failed = |reason: &str| Outcome::Failed {
        reason: reason.to_string(),
    };
    // Before the exit code: a worker the launcher stopped for its time limit also dies of
    // SIGTERM, and that is a failure, not an interruption.
    if result.timed_out {
        return failed("the worker timed out: it ran past its time limit and was stopped");
    }
    if result.exit_code == INTERRUPTED || result.unserved.is_some() {
        return Outcome::Interrupted;
    }
    // What the launcher knows beyond the exit code, such as a stale synced file.
    let detail = |reason: String| match &result.error {
        Some(error) => failed(&format!("{reason}: {error}")),
        None => failed(&reason),
    };
    if result.exit_code != 0 {
        return detail(format!(
            "the worker ended with exit code {}",
            result.exit_code
        ));
    }
    if result.is_error {
        return detail("the worker's result says is_error".into());
    }
    let Some(output) = &result.structured_output else {
        return detail("the worker ended with no structured output".into());
    };
    let malformed = |what: &str| failed(&format!("malformed structured output: {what}"));
    match output.get("status").and_then(|status| status.as_str()) {
        Some("done") => match output.get("summary").and_then(|summary| summary.as_str()) {
            Some(summary) => Outcome::Done {
                summary: summary.to_string(),
            },
            None => malformed("`done` without a `summary` text"),
        },
        Some("questions") => {
            let questions: Option<Vec<Question>> = output
                .get("questions")
                .and_then(|questions| serde_json::from_value(questions.clone()).ok());
            match questions {
                Some(questions) if !questions.is_empty() => {
                    if stage.questions {
                        Outcome::Questions { questions }
                    } else {
                        failed("the worker ended with questions, in a stage without x-questions")
                    }
                }
                _ => malformed("`questions` without a list of question texts"),
            }
        }
        _ => malformed("`status` is neither `done` nor `questions`"),
    }
}

/// DESIGN §3 rule 9: why the worker of an `x-review` stage that ended `done` has failed, if it
/// has. The reason is read in the stage's next start, a new round (rule 3), so its command
/// carries that round's review id and says so. One line: the drive log and `run status` show a
/// reason on one line, and so does the worker's input.
pub fn review_missing(stage: &Stage, next_round: u64, left: Option<&ReviewLeft>) -> Option<String> {
    let (round, launch) = (next_round, 1);
    let worker = &stage.worker;
    let left = left.cloned().unwrap_or_default();
    match left.verdicts.last().map(String::as_str) {
        None => Some(format!(
            "`{}` has `x-review`, and its worker `{worker}` ended without recording a review: \
             the review log holds no `review` event from `{worker}` in this start. In round \
             {round}, before you end, record your verdict (APPROVE, REJECT or COMMENT) with \
             this one command: `{}`",
            stage.name,
            review_command(worker, round, launch, "APPROVE")
        )),
        Some("REJECT") if left.blocking.is_empty() => Some(format!(
            "`{}` has `x-review`, and its worker `{worker}` recorded `REJECT` with no open \
             blocking thread of its own: a `REJECT` needs at least one open thread with \
             `blocking: true` by `{worker}`, so the next round finds what must change. In round \
             {round}, append one thread for each thing that must change, then the verdict: \
             `factory review append '{{\"type\":\"comment\",\"comment\":{{\"id\":\"{}-1\",\"kind\":\"issue\",\"blocking\":true,\"body\":\"What must change, and where.\"}}}}'`, \
             then `{}`",
            stage.name,
            review_id(worker, round, launch),
            review_command(worker, round, launch, "REJECT")
        )),
        Some(_) => None,
    }
}

/// The id a worker is shown for its review: one per launch, since ORF refuses a second
/// review with the same id.
fn review_id(worker: &str, round: u64, launch: u64) -> String {
    if launch <= 1 {
        format!("{worker}-r{round}")
    } else {
        format!("{worker}-r{round}.{launch}")
    }
}

/// The command that records a review, in the single quotes a shell call needs.
pub fn review_command(worker: &str, round: u64, launch: u64, verdict: &str) -> String {
    format!(
        "factory review append '{{\"type\":\"review\",\"review\":{{\"id\":\"{}\",\"verdict\":\"{verdict}\"}}}}'",
        review_id(worker, round, launch)
    )
}

/// The skills the worker asked for, one line each. It is a wish and not part of the work, so one
/// that can't be read is left out and fails nothing.
fn skills_asked(result: &LaunchResult) -> Vec<String> {
    let line = |text: &str| {
        let words: Vec<&str> = text.split_whitespace().collect();
        words
            .join(" ")
            .chars()
            .take(SKILL_CHARS)
            .collect::<String>()
    };
    result
        .structured_output
        .as_ref()
        .and_then(|output| output.get("skills")?.as_array())
        .into_iter()
        .flatten()
        .filter_map(|skill| skill.as_str().map(line))
        .filter(|skill| !skill.is_empty())
        .take(SKILLS)
        .collect()
}

/// Skills kept of one start, and characters of each.
const SKILLS: usize = 5;
const SKILL_CHARS: usize = 300;

/// The worker's last message for the record: what the harness reported, else its summary.
fn last_message(result: &LaunchResult) -> Option<String> {
    let text = result.message.clone().or_else(|| {
        let output = result.structured_output.as_ref()?;
        output.get("summary")?.as_str().map(str::to_string)
    })?;
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut cut: String = text.chars().take(MESSAGE_CHARS).collect();
    if cut.len() < text.len() {
        cut.push('…');
    }
    Some(cut)
}

/// The foreman's answer: an eligible target, or why not, with what it said.
fn verdict(eligible: &[String], result: &LaunchResult) -> Result<String, (Option<String>, String)> {
    let refuse = |reason: String| match &result.error {
        Some(error) => Err((None, format!("{reason}: {error}"))),
        None => Err((None, reason)),
    };
    if result.timed_out {
        return refuse("the foreman timed out".into());
    }
    if result.exit_code != 0 {
        return refuse(format!(
            "the foreman ended with exit code {}",
            result.exit_code
        ));
    }
    if result.is_error {
        return refuse("the foreman's result says is_error".into());
    }
    let choice = result
        .structured_output
        .as_ref()
        .and_then(|output| output.get("choice"))
        .and_then(|choice| choice.as_str());
    match choice {
        Some(choice) if eligible.iter().any(|target| target == choice) => Ok(choice.to_string()),
        Some(choice) => Err((
            Some(choice.to_string()),
            format!("`{choice}` is not one of the eligible targets"),
        )),
        None => refuse("the foreman's result has no `choice`".into()),
    }
}

/// DESIGN §3 rule 7: what the workers of the last attempt said, next to the failure: the
/// escalated stage's last summary and every summary since, in the order they came. A worker
/// that saw it was stuck says so there, and a check's output can't.
fn last_attempt(state: &RunState, stage: &str) -> String {
    let mut text = String::new();
    for summary in state
        .summaries
        .iter()
        .skip_while(|summary| summary.stage != stage)
    {
        let _ = write!(
            text,
            "\n### What `{}` said last, in round {}\n\n",
            summary.stage, summary.round
        );
        for line in demote(summary.summary.trim(), 4).lines() {
            let _ = writeln!(text, "> {line}");
        }
    }
    text
}

/// Why a stage failed, without the output of its checks.
pub(crate) fn failure(causes: &[Cause]) -> String {
    let why: Vec<String> = causes
        .iter()
        .map(|cause| match cause {
            Cause::WorkerFailed { reason, .. } => reason.clone(),
            Cause::CheckFailed { check, .. } => format!("`{check}` failed"),
            Cause::RequireFailed { check, .. } => {
                format!("the worker did not start: `{check}` failed")
            }
            Cause::Gate { answer, .. } | Cause::Escalation { answer, .. } => answer.clone(),
            Cause::Conflict(conflict) => format!("it conflicted with `{}`", conflict.branch),
        })
        .collect();
    why.join("; ")
}

/// What the ticket writer has to know of a solution that did not work out: every finding of every
/// round, the build that never passed, and what the person who stopped it said.
fn went_wrong(state: &RunState, causes: &[Cause], notes: Option<&str>) -> String {
    // A finding that stayed open was there in every round after it.
    let mut all: Vec<Cause> = Vec::new();
    for cause in &state.rejected {
        let detail = |cause: &Cause| match cause {
            Cause::CheckFailed { detail, .. } => Some(detail.clone()),
            _ => None,
        };
        if !all.iter().any(|earlier| detail(earlier) == detail(cause)) {
            all.push(cause.clone());
        }
    }
    all.extend(causes.iter().filter(|cause| cause.is_command()).cloned());
    let mut text = render_causes(&all);
    if let Some(notes) = notes {
        let _ = write!(text, "\n### The person who stopped it said\n\n{notes}\n");
    }
    text
}

enum Why {
    Rounds,
    NoEdge,
    NoChoice,
}

struct Turn<'a> {
    factory: &'a Factory,
    product: &'a Product,
    state: RunState,
    events: Vec<Event>,
}

impl Turn<'_> {
    fn emit(&mut self, event: Event) {
        self.state.apply(&event);
        self.events.push(event);
    }

    fn next(&self) -> Next {
        next(self.factory, &self.state, self.product)
    }

    fn take(&mut self, fact: Fact) -> Result<(), Refusal> {
        let unexpected = |what: &str| Err(Refusal::Unexpected(format!("{what} at this point")));
        match (fact, self.next()) {
            (Fact::Settled, _) => {}
            (Fact::Began { head }, Next::Begin) => self.emit(Event::RunStarted {
                base: head.clone(),
                head,
            }),
            (Fact::Launched(started), Next::Launch(batch)) => {
                let planned: Vec<&str> = batch.iter().map(|launch| launch.stage.as_str()).collect();
                let given: Vec<&str> = started.iter().map(|start| start.stage.as_str()).collect();
                if planned != given {
                    return unexpected("a launch of other stages than planned");
                }
                for (launch, start) in batch.into_iter().zip(started) {
                    self.emit(Event::StageStarted {
                        stage: launch.stage,
                        worker: launch.worker,
                        round: launch.round,
                        launch: launch.launch,
                        session: start.session,
                        mode: launch.mode,
                        addons: launch.addons,
                        documents: launch.documents,
                    });
                }
            }
            (Fact::Ended(exits), _) => self.ended(exits, false)?,
            (Fact::Stopped(exits), _) => self.ended(exits, true)?,
            (
                Fact::Rejected {
                    moved,
                    paths,
                    addons,
                },
                Next::Commit,
            ) => self.rejected(moved, paths, addons),
            (Fact::Committed { head }, Next::Commit) => self.emit(Event::Committed {
                moved: self.state.head.as_ref() != Some(&head),
                head,
            }),
            (Fact::Evaluated(results), Next::Checks(stage, checks))
                if results.len() == checks.len() =>
            {
                self.checked(&stage, results);
            }
            (Fact::Evaluated(results), Next::EdgeChecks(origin, checks))
                if results.len() == checks.len() =>
            {
                self.emit(Event::ChecksEvaluated {
                    round: self.state.node(&origin).round,
                    stage: origin.clone(),
                    purpose: CheckPurpose::Edges,
                    results: results.clone(),
                });
                self.route(&origin, &results);
            }
            (Fact::Counted(0), Next::Count(due)) => self.emit(Event::StageSkipped {
                stage: due.stage,
                round: due.round,
            }),
            (Fact::Counted(fixed), Next::Count(due)) => self.emit(Event::FindingsCounted {
                stage: due.stage,
                round: due.round,
                head: self.state.head.clone().unwrap_or_default(),
                fixed,
            }),
            (Fact::Analysed(analysers), Next::Analyse(due, asked))
                if analysers.iter().map(|ran| &ran.analyser).eq(&asked) =>
            {
                let failed: Vec<CheckResult> =
                    analysers.iter().map(AnalyserRan::as_check).collect();
                self.emit(Event::AnalysersRan {
                    stage: due.stage.clone(),
                    round: due.round,
                    head: self.state.head.clone().unwrap_or_default(),
                    analysers,
                });
                self.not_started(&due, &failed);
            }
            (Fact::Evaluated(results), Next::Require(due, checks))
                if results.len() == checks.len() =>
            {
                self.emit(Event::ChecksEvaluated {
                    stage: Some(due.stage.clone()),
                    round: due.round,
                    purpose: CheckPurpose::Require,
                    results: results.clone(),
                });
                self.not_started(&due, &results);
            }
            (Fact::ChoiceStarted { session }, Next::Choose(origin)) => {
                if let Some(choice) = choice(self.factory, &self.state, &origin) {
                    self.emit(Event::ChoiceStarted {
                        stage: origin,
                        attempt: choice.attempt,
                        session,
                        worker: choice.worker,
                    });
                }
            }
            (Fact::Chosen { session, result }, Next::Choose(origin)) => {
                self.chosen(&origin, session, &result, false);
            }
            (Fact::ChoiceStopped { session, result }, Next::Choose(origin)) => {
                self.chosen(&origin, session, &result, true);
            }
            (
                Fact::Answered {
                    id,
                    answer,
                    notes,
                    source,
                },
                _,
            ) if !self.state.status.finished() => {
                self.answered(id, answer, notes, source)?;
            }
            // A close `run close` wrote before the run ended may reach the driver only after
            // the step that ended it; until the result is published it still belongs in it.
            (Fact::Closed(closed), _) if !self.state.published => {
                self.emit(Event::ThreadClosed(closed));
            }
            (Fact::Closed(_), _) => return unexpected("a closed thread, the run being published,"),
            (Fact::Published(publication), Next::Publish) => {
                self.emit(Event::Published { publication });
            }
            (Fact::Options { .. }, _) if self.state.status.finished() => {}
            (Fact::Options { resume, options }, _) => {
                self.emit(Event::DriveStarted { resume, options });
            }
            (Fact::Driving(_), _) if self.state.status.finished() => {}
            (Fact::Driving(program), _) => self.emit(Event::WorkerProgram {
                program: program.program,
                version: program.version,
                checked_against: program.checked_against,
            }),
            (Fact::Resumed, _) if self.state.status.finished() => {}
            (Fact::Resumed, _) => {
                // Without a commit their work is gone from the worktree, also when the worker
                // had already ended.
                let stages = self.stage_names(|state, name| {
                    let lost = state.uncommitted && state.queue.contains(&Some(name.to_string()));
                    lost || matches!(state.stage(name).phase, Phase::Running | Phase::Stopped)
                });
                let waiting = self
                    .state
                    .open_items()
                    .map(|item| WaitingAt {
                        item: item.id.clone(),
                        kind: item.kind,
                        stage: item.stage.clone(),
                        gate: item.gate.clone(),
                    })
                    .collect();
                self.emit(Event::Resumed { stages, waiting });
            }
            (Fact::Began { .. }, _) => return unexpected("the run's start"),
            (Fact::Launched(_), _) => return unexpected("a launch"),
            (Fact::Committed { .. }, _) => return unexpected("a commit"),
            (Fact::Rejected { .. }, _) => return unexpected("a rejected quiet point"),
            (Fact::Counted(_), _) => return unexpected("a count of the fixed findings"),
            (Fact::Analysed(_), _) => return unexpected("these analysers' results"),
            (Fact::Evaluated(_), _) => return unexpected("these check results"),
            (Fact::ChoiceStarted { .. } | Fact::Chosen { .. } | Fact::ChoiceStopped { .. }, _) => {
                return unexpected("a choice of the foreman");
            }
            (Fact::Answered { .. }, _) => return unexpected("an answer, the run being over,"),
            (Fact::Published(_), _) => return unexpected("publishing"),
        }
        Ok(())
    }

    /// The names of the factory's stages that this holds for, in blueprint order.
    fn stage_names(&self, holds: impl Fn(&RunState, &str) -> bool) -> Vec<String> {
        self.factory
            .blueprint
            .stages
            .iter()
            .filter(|stage| holds(&self.state, &stage.name))
            .map(|stage| stage.name.clone())
            .collect()
    }

    fn settle(&mut self) {
        loop {
            match self.next() {
                Next::Fail(stage, reason) => {
                    let node = self.state.stage(&stage);
                    // Profile §17: more time is not what the ticket needs.
                    if node.timed_out
                        && self.state.ticket.is_some()
                        && self.factory.tickets.is_some()
                        && self.state.again.is_none()
                    {
                        self.emit(Event::RunFailed {
                            reason: format!(
                                "`{stage}` ran past its time limit: the ticket is too big and is to be split"
                            ),
                            outgrown: Some(stage),
                            rethink: None,
                        });
                        continue;
                    }
                    let cause = Cause::WorkerFailed {
                        stage: stage.clone(),
                        round: node.round,
                        reason,
                        message: node.message.clone(),
                        denials: node.denials.clone(),
                    };
                    // DESIGN §3 rule 3: `onFail` is about the work, not about a crash.
                    let to = stage.clone();
                    self.fail(&stage, to, vec![cause]);
                }
                Next::Ask(stage, questions) => {
                    for question in questions {
                        self.ask(&stage, question);
                    }
                }
                Next::Gates(stage) => self.open_gates(&stage),
                Next::Route(origin) => self.route(&origin, &[]),
                Next::Escalate(stages) => {
                    if let Some((reason, wrong)) = self.did_not_work_out(&stages) {
                        self.emit(Event::RunFailed {
                            reason,
                            outgrown: None,
                            rethink: Some(wrong),
                        });
                        continue;
                    }
                    for stage in stages {
                        self.escalate(&Some(stage), Why::Rounds);
                    }
                }
                Next::Conclude(Ok(())) => self.emit(Event::RunDone),
                Next::Conclude(Err(reason)) => self.emit(Event::RunFailed {
                    reason,
                    outgrown: None,
                    rethink: None,
                }),
                _ => return,
            }
        }
    }

    fn ended(&mut self, exits: Vec<Exit>, stopped: bool) -> Result<(), Refusal> {
        let running = self.stage_names(|state, name| state.stage(name).phase == Phase::Running);
        let mut ended: Vec<&str> = exits.iter().map(|exit| exit.stage.as_str()).collect();
        ended.sort_unstable();
        let mut expected: Vec<&str> = running.iter().map(String::as_str).collect();
        expected.sort_unstable();
        if ended != expected || exits.is_empty() {
            return Err(Refusal::Unexpected(format!(
                "workers ended for {ended:?} while {expected:?} were running"
            )));
        }
        let mut interrupted = false;
        let mut unserved = None;
        for exit in exits {
            let Some(stage) = self.factory.blueprint.stage(&exit.stage) else {
                continue;
            };
            let node = self.state.stage(&exit.stage);
            let (round, launch) = (node.round, node.launches);
            let mut outcome = if stopped {
                Outcome::Interrupted
            } else {
                classify(stage, &exit.result)
            };
            // Before the stage's checks, which judge the review it should have left.
            if stage.review
                && matches!(outcome, Outcome::Done { .. })
                && let Some(reason) = review_missing(stage, round + 1, exit.review.as_ref())
            {
                outcome = Outcome::Failed { reason };
            }
            if let Some(reason) = exit.unclassified.or(exit.unsolved)
                && matches!(outcome, Outcome::Done { .. })
            {
                outcome = Outcome::Failed { reason };
            }
            interrupted |= outcome == Outcome::Interrupted;
            unserved = unserved.or_else(|| exit.result.unserved.clone());
            let message = last_message(&exit.result);
            let skills = skills_asked(&exit.result);
            let session = exit
                .result
                .session_id
                .or_else(|| node.session.clone())
                .unwrap_or_default();
            self.emit(Event::WorkerExited {
                stage: exit.stage,
                round,
                launch,
                session,
                exit_code: exit.result.exit_code,
                is_error: exit.result.is_error,
                timed_out: exit.result.timed_out,
                cost_usd: exit.result.cost_usd,
                turns: exit.result.turns,
                tokens: exit.result.tokens,
                millis: exit.result.millis,
                command_line: exit.result.command_line,
                denials: exit.result.denials,
                skills,
                message,
                outcome,
            });
        }
        if interrupted {
            // DESIGN §3 rule 4: nothing is committed, so the stages that ended well next to
            // the interrupted one start again too.
            self.emit(Event::Interrupted {
                stages: running,
                requested: stopped,
                reason: unserved,
            });
        }
        Ok(())
    }

    /// DESIGN §4: a worker that moved the head or wrote outside its rules failed its stage,
    /// and so did every stage that ended with it: their work was one worktree.
    fn rejected(&mut self, moved: Option<String>, paths: Vec<String>, addons: Vec<String>) {
        let ended: Vec<String> = ended_workers(self.factory, &self.state)
            .into_iter()
            .map(|(stage, _)| stage)
            .collect();
        let recorded = self.state.head.clone().unwrap_or_default();
        self.emit(Event::WorkRejected {
            stages: ended.clone(),
            moved: moved.clone(),
            paths: paths.clone(),
            addons: addons.clone(),
        });
        let list = |items: &[String]| {
            items
                .iter()
                .map(|item| format!("- {item}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let reason = match &moved {
            Some(found) => format!(
                "The branch head moved from {recorded} to {found}: a worker committed, reset or \
                 checked out. Workers never commit; the runtime commits at the quiet point. The \
                 branch is back at {recorded} and this round's work is gone."
            ),
            None => {
                let mut why = Vec::new();
                if !paths.is_empty() {
                    why.push(format!(
                        "These paths were changed, and no write rule of the stages that ended \
                         with this one covers them:\n{}",
                        list(&paths)
                    ));
                }
                if !addons.is_empty() {
                    why.push(format!(
                        "These changes under the product's add-on folder break its rules:\n{}\n{}",
                        list(&addons),
                        lesson_shape(self.factory, &self.state)
                    ));
                }
                format!(
                    "{}\nThe worktree is back at the last commit and this round's work is gone. \
                     Change only paths your stage may write.",
                    why.join("\n")
                )
            }
        };
        for stage in ended {
            let node = self.state.stage(&stage);
            let round = node.round;
            let failed = |reason: &str| Cause::WorkerFailed {
                stage: stage.clone(),
                round,
                reason: reason.to_string(),
                message: node.message.clone(),
                denials: node.denials.clone(),
            };
            let classifies = self
                .factory
                .blueprint
                .stage(&stage)
                .is_some_and(|stage| stage.classify);
            let mut causes = vec![if classifies {
                failed(&format!(
                    "{reason} `{stage}` has `x-classify`: it may write no file at all."
                ))
            } else {
                failed(&reason)
            }];
            if let Phase::Ended(Outcome::Failed { reason }) = &node.phase {
                causes.push(failed(reason));
            }
            self.fail(&stage, stage.clone(), causes);
        }
    }

    /// Checks that fail on the commit they failed on before say nothing about the work: who had to
    /// repair them found nothing to change. They are run again later, [`RECHECKS`] times.
    fn holds(&self, stage: &str, results: &[CheckResult]) -> Option<String> {
        let node = self.state.stage(stage);
        let failed: Vec<&CheckResult> = results.iter().filter(|r| !r.passed).collect();
        let same = self.state.head.is_some() && node.failed_at == self.state.head;
        if !same
            || node.rechecks >= RECHECKS
            || self.state.again.is_some()
            || failed.is_empty()
            || !failed.iter().all(|r| r.is_command())
        {
            return None;
        }
        let names: Vec<&str> = failed
            .iter()
            .map(|r| r.check.trim_start_matches("run: "))
            .collect();
        Some(format!(
            "`{}` failed again on the same commit: nothing in the work was found to repair, so look for the cause on this machine",
            names.join("`, `")
        ))
    }

    fn checked(&mut self, stage: &str, results: Vec<CheckResult>) {
        let round = self.state.stage(stage).round;
        let held = self.holds(stage, &results);
        let causes: Vec<Cause> = results
            .iter()
            .filter(|result| !result.passed)
            .map(|result| Cause::CheckFailed {
                stage: stage.to_string(),
                round,
                check: result.check.clone(),
                detail: result.detail.clone(),
            })
            .collect();
        self.emit(Event::ChecksEvaluated {
            stage: Some(stage.to_string()),
            round,
            purpose: CheckPurpose::Checks,
            results,
        });
        if let Some(reason) = held {
            self.emit(Event::ChecksHeld {
                stage: stage.to_string(),
                round,
                reason,
            });
            return;
        }
        if !causes.is_empty() {
            let on_fail = self
                .factory
                .blueprint
                .stage(stage)
                .and_then(|stage| stage.check.as_ref())
                .map_or(stage, |check| check.on_fail.as_str())
                .to_string();
            self.fail(stage, on_fail, causes);
        }
    }

    /// Profile §13: with anything failed among these results the worker is not started, and the
    /// start counts as a round.
    fn not_started(&mut self, due: &Due, results: &[CheckResult]) {
        let causes: Vec<Cause> = results
            .iter()
            .filter(|result| !result.passed)
            .map(|result| Cause::RequireFailed {
                stage: due.stage.clone(),
                round: due.round,
                check: result.check.clone(),
                detail: result.detail.clone(),
            })
            .collect();
        if causes.is_empty() {
            return;
        }
        let to = self
            .factory
            .blueprint
            .stage(&due.stage)
            .and_then(|stage| stage.analyse.as_ref())
            .map_or(due.stage.clone(), |analyse| analyse.on_fail.clone());
        self.fail_in(&due.stage, due.round, to, causes);
    }

    fn fail(&mut self, stage: &str, to: String, causes: Vec<Cause>) {
        self.fail_in(stage, self.state.stage(stage).round, to, causes);
    }

    fn fail_in(&mut self, stage: &str, round: u64, to: String, causes: Vec<Cause>) {
        if self.state.again.is_some() {
            self.emit(Event::RunFailed {
                reason: failure(&causes),
                outgrown: None,
                rethink: None,
            });
            return;
        }
        self.emit(Event::StageFailed {
            stage: stage.to_string(),
            round,
            to,
            causes,
        });
    }

    fn ask(&mut self, stage: &str, asked: Question) {
        self.open(Item {
            suggested: asked.suggested,
            ..self.item(&Some(stage.to_string()), ItemKind::Question, asked.question)
        });
    }

    /// The next item of `origin`, without anything a kind of its own adds.
    fn item(&self, origin: &Option<String>, kind: ItemKind, prompt: String) -> Item {
        let node = self.state.node(origin);
        Item {
            id: format!("{}.{}", self.state.id, self.state.items.len() + 1),
            kind,
            stage: origin.clone(),
            round: node.round,
            launch: node.launches,
            gate: None,
            prompt,
            answers: Vec::new(),
            suggested: None,
            evidence: String::new(),
            answer: None,
        }
    }

    fn open(&mut self, item: Item) {
        self.emit(Event::ItemOpened(item));
    }

    fn open_gates(&mut self, stage: &str) {
        let Some(gates) = self.factory.blueprint.stage(stage).map(|s| s.gates.clone()) else {
            return;
        };
        let summary = self
            .state
            .summaries
            .iter()
            .find(|summary| summary.stage == stage)
            .map_or(String::new(), |summary| summary.summary.clone());
        let evidence = format!(
            "`{stage}`, round {}, at commit {}: {summary}",
            self.state.stage(stage).round,
            self.state.head.as_deref().unwrap_or("?"),
        ) + &self.taken(stage);
        for gate in gates {
            self.open(Item {
                gate: Some(gate.name),
                answers: gate.answers,
                evidence: evidence.clone(),
                ..self.item(&Some(stage.to_string()), ItemKind::Gate, gate.prompt)
            });
        }
    }

    /// What the queue settled for a person, who judges it with the work that came of it.
    fn taken(&self, stage: &str) -> String {
        let mut text = String::new();
        for item in &self.state.items {
            let answer = item.answer.as_ref().filter(|answer| answer.taken);
            if let Some(answer) = answer
                && item.kind == ItemKind::Question
                && item.stage.as_deref() == Some(stage)
            {
                let heading = "\n\nNot asked, and settled by the queue:\n";
                text += if text.is_empty() { heading } else { "" };
                text += &format!("\n- {}\n  Taken: {}", item.prompt, answer.answer);
            }
        }
        text
    }

    /// The targets of the edges that hold, in the list's order, each with whether a condition
    /// made it hold. `results` are those of the edges' checks, in order.
    fn holding(&self, origin: &Option<String>, results: &[CheckResult]) -> Vec<(String, bool)> {
        let mut targets = Vec::new();
        match edges_of(self.factory, &self.state, origin).as_deref() {
            Some(Edges::To(target)) => targets.push((target_name(target), false)),
            Some(Edges::When(list)) => {
                let mut results = results.iter();
                for edge in list {
                    let holds = match &edge.x_when {
                        None => true,
                        Some(When::Check(_)) => results.next().is_some_and(|result| result.passed),
                        Some(When::Ticket(wanted)) => self.state.ticket.is_some() == *wanted,
                        Some(When::Gate { gate, answer }) => {
                            origin.as_deref().is_some_and(|stage| {
                                self.state
                                    .gate_answer(stage, gate)
                                    .is_some_and(|given| &given.answer == answer)
                            })
                        }
                    };
                    if holds {
                        targets.push((target_name(&edge.target), edge.x_when.is_some()));
                    }
                }
            }
            None => {}
        }
        targets
    }

    fn route(&mut self, origin: &Option<String>, results: &[CheckResult]) {
        let holding = self.holding(origin, results);
        let parallel = origin
            .as_deref()
            .and_then(|name| self.factory.blueprint.stage(name))
            .is_some_and(|stage| stage.parallel);
        // DESIGN §3 rule 5: a condition that holds is the decision, so no worker can take or
        // refuse a shortcut the blueprint put a condition on.
        let decided = holding
            .iter()
            .find(|(_, conditioned)| *conditioned)
            .filter(|_| !parallel);
        let mut to: Vec<String> = Vec::new();
        match decided {
            Some((target, _)) => to.push(target.clone()),
            None => {
                for (target, _) in &holding {
                    if !to.contains(target) {
                        to.push(target.clone());
                    }
                }
            }
        }
        if to.is_empty() {
            self.escalate(origin, Why::NoEdge);
        } else if parallel || to.len() == 1 {
            self.follow(origin, to);
        } else {
            self.emit(Event::ChoiceNeeded {
                stage: origin.clone(),
                eligible: to,
            });
        }
    }

    fn follow(&mut self, origin: &Option<String>, to: Vec<String>) {
        let round = self.state.node(origin).round;
        // A gate's answer and notes go as input to the stage the run continues with.
        let causes = self
            .state
            .items
            .iter()
            .filter(|item| item.kind == ItemKind::Gate && item.round == round)
            .filter(|item| origin.is_some() && item.stage == *origin)
            .filter_map(|item| {
                let answer = item.answer.as_ref()?;
                Some(Cause::Gate {
                    stage: item.stage.clone()?,
                    gate: item.gate.clone()?,
                    answer: answer.answer.clone(),
                    notes: answer.notes.clone(),
                })
            })
            .collect();
        self.emit(Event::EdgesFollowed {
            stage: origin.clone(),
            round,
            to,
            causes,
        });
    }

    fn chosen(
        &mut self,
        origin: &Option<String>,
        session: String,
        result: &LaunchResult,
        stopped: bool,
    ) {
        let Some(asked) = choice(self.factory, &self.state, origin) else {
            return;
        };
        let interrupted = stopped
            || (!result.timed_out
                && (result.exit_code == INTERRUPTED || result.unserved.is_some()));
        let verdict = verdict(&asked.eligible, result);
        let (choice, reason) = match &verdict {
            Ok(choice) => (Some(choice.clone()), None),
            Err(_) if interrupted => (None, result.unserved.clone()),
            Err((choice, reason)) => (choice.clone(), Some(reason.clone())),
        };
        self.emit(Event::ChoiceExited {
            stage: origin.clone(),
            attempt: asked.attempt,
            session: result.session_id.clone().unwrap_or(session),
            exit_code: result.exit_code,
            is_error: result.is_error,
            timed_out: result.timed_out,
            cost_usd: result.cost_usd,
            turns: result.turns,
            tokens: result.tokens,
            millis: result.millis,
            command_line: result.command_line.clone(),
            denials: result.denials.clone(),
            choice,
            accepted: verdict.is_ok() && !interrupted,
            interrupted,
            reason,
        });
        match verdict {
            _ if interrupted => {}
            Ok(choice) => self.follow(origin, vec![choice]),
            Err(_) if asked.attempt >= CHOICE_ATTEMPTS => self.escalate(origin, Why::NoChoice),
            Err(_) => {}
        }
    }

    /// Whether it is the ticket that did not work out, and there is a stage to think it through
    /// again.
    fn rethinks(&self, causes: &[Cause]) -> bool {
        let failed = causes.iter().any(Cause::is_rejection)
            || (self.state.stuck == Some(Stuck::Time) && causes.iter().any(Cause::is_command));
        failed && self.may_rethink()
    }

    /// Whether there is a ticket that can be written anew.
    fn may_rethink(&self) -> bool {
        self.state.ticket.is_some() && self.factory.tickets.is_some() && self.state.again.is_none()
    }

    /// Why the ticket is to be thought through again, and what went wrong, when that is what these
    /// stages past their limit say. Nobody is asked: one more round of the same is what the limit
    /// is there to end, and a person approves the new ticket.
    fn did_not_work_out(&self, stages: &[String]) -> Option<(String, String)> {
        stages.iter().find_map(|stage| {
            let node = self.state.stage(stage);
            let causes = node.pending.as_deref().unwrap_or_default();
            if !self.rethinks(causes) {
                return None;
            }
            let what = match causes.iter().any(Cause::is_command) && self.state.stuck.is_some() {
                true => "repairing the build took longer than a worker may".to_string(),
                false => format!(
                    "reviews still sent it back after round {} of `{stage}`",
                    node.round
                ),
            };
            Some((
                format!("{what}: the ticket is to be thought through again"),
                went_wrong(&self.state, causes, None),
            ))
        })
    }

    fn escalate(&mut self, origin: &Option<String>, why: Why) {
        let node = self.state.node(origin);
        let name = origin.as_deref().unwrap_or("the start of the run");
        let causes = node.pending.as_deref().unwrap_or_default();
        let rounds = match (self.state.stuck, causes.iter().any(Cause::is_command)) {
            (Some(Stuck::Time), true) => "The build still fails, and repairing it took longer than a worker may; its output is attached. Mostly the ticket's solution is too complex or doesn't fit.".to_string(),
            (Some(Stuck::Machine), true) => "The build fails again and again on the same commit, and nothing in the work was found to repair; its output is attached. Look for the cause on this machine.".to_string(),
            _ => format!(
                "`{name}` has started {} times, which is its limit (`x-max-rounds`); the last start's causes are attached.{}",
                node.round,
                match causes.iter().any(Cause::is_rejection) {
                    true => " Work that reviews keep sending back mostly has a ticket whose solution is too complex or doesn't fit.",
                    false => "",
                }
            ),
        };
        let (reason, evidence) = match why {
            Why::Rounds => (
                rounds,
                format!(
                    "{}{}",
                    render_causes(causes),
                    last_attempt(&self.state, name)
                ),
            ),
            Why::NoEdge => (
                format!("`{name}` ended with no edge to follow."),
                String::new(),
            ),
            Why::NoChoice => {
                let refused = match &node.phase {
                    Phase::Choosing { refused, .. } => refused.join("\n"),
                    _ => String::new(),
                };
                (
                    format!(
                        "The foreman gave no valid choice among the edges of `{name}` in {CHOICE_ATTEMPTS} attempts."
                    ),
                    refused,
                )
            }
        };
        let prompt = format!(
            "{reason} Answer `continue` (one more round), `rework` (one more round, with your \
             note as input) or `stop` (end the run as failed)."
        );
        let answers = ESCALATION_ANSWERS.map(str::to_string).to_vec();
        self.open(Item {
            answers,
            evidence,
            ..self.item(origin, ItemKind::Escalation, prompt)
        });
    }

    fn answered(
        &mut self,
        id: String,
        answer: String,
        notes: Option<String>,
        source: Option<AnswerSource>,
    ) -> Result<(), Refusal> {
        let item = check_answer(&self.state, &id, &answer)?.clone();
        self.emit(Event::ItemAnswered {
            id: id.clone(),
            answer: answer.clone(),
            notes: notes.clone(),
            source: source.clone(),
        });
        if item.kind != ItemKind::Escalation {
            return Ok(());
        }
        if answer == "stop" {
            let causes = self.state.node(&item.stage).pending.as_deref();
            let causes = causes.unwrap_or_default();
            // One that was asked before reviews ended a run by themselves.
            // The queue has nobody to ask what to do about it.
            let queue = source == Some(AnswerSource::Queue);
            let rethink = (self.rethinks(causes) || (queue && self.may_rethink()))
                .then(|| went_wrong(&self.state, causes, notes.as_deref()));
            self.emit(Event::RunFailed {
                reason: match queue {
                    true => format!("stopped by the queue at escalation {id}"),
                    false => format!("stopped by a human at escalation {id}"),
                },
                outgrown: None,
                rethink,
            });
            return Ok(());
        }
        let node = self.state.node(&item.stage);
        let reason = if self.state.stuck.is_some() {
            "building did not get on"
        } else if node.pending.is_some() {
            "the round limit was reached"
        } else {
            "no edge could be followed"
        };
        let cause = Cause::Escalation {
            reason: reason.to_string(),
            // DESIGN §3 rule 7: only `rework` carries the note.
            notes: notes.filter(|_| answer == "rework"),
            answer,
        };
        // DESIGN §3 rule 7: one answer buys one whole attempt, so the grant is the run's and
        // not the stage's. A stage is never more than one start past its limit, so one is
        // enough for the stage that waits here, whatever opened the gate.
        self.emit(Event::StartAllowed {
            stage: item.stage,
            // Repairing a command costs no round, so going on with it needs none.
            granted: self.state.granted + u64::from(self.state.stuck.is_none()),
            causes: vec![cause],
        });
        Ok(())
    }
}
