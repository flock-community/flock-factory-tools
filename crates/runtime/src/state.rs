//! The run's state: what `run.json` holds. It only ever changes by applying an [`Event`], so
//! folding `events.jsonl` from the start gives the same state.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::confine::Isolation;
use crate::event::{CheckPurpose, CheckResult, Event, StartMode};
use crate::seam::{Answered, Denial, Missing};

/// The edge target that ends the run.
pub const END: &str = "end";

/// `run.json`'s `status`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Created, not driven yet.
    Created,
    /// Stages are running or about to.
    Running,
    /// A gate or a question waits for a human.
    Waiting,
    /// An escalation gate waits for a human.
    Escalated,
    /// An edge reached `end` and nothing was left to do.
    Done,
    /// Stopped at an escalation, or stuck.
    Failed,
}

impl Status {
    /// Whether the run is over.
    pub fn finished(self) -> bool {
        matches!(self, Status::Done | Status::Failed)
    }
}

/// Which factory the run was created with.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct FactoryRef {
    /// Where the factory came from, as given at `run start`.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The factory's `name`.
    pub name: String,
    /// The factory's `x-version`.
    pub version: String,
    /// Whether the run keeps the factory and the synced worker files it started with in its
    /// own directory (`factory/`, `synced/`). A run from before copies has none: it loads from
    /// `ref`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
}

/// One run.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RunState {
    /// The run id: the directory name, `diff.run`, and the prefix of item ids.
    pub id: String,
    /// The factory this run belongs to.
    pub factory: FactoryRef,
    /// The ticket key: kept for tracing, and what an edge's `x-when: { ticket }` looks at.
    pub ticket: Option<String>,
    /// The run's branch.
    pub branch: String,
    /// The branch checked out when the run started, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_from: Option<String>,
    /// The run's input text.
    pub input: String,
    /// The file the input was read from; `None` for an idea.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_file: Option<String>,
    /// The stage the run enters at instead of `blueprint.start`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// Where the run is.
    pub status: Status,
    /// Why the run failed.
    pub failure: Option<String>,
    /// The stage that ran past the time limit, which ended the run: its ticket is to be split.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outgrown: Option<String>,
    /// What went wrong with a solution that did not work out: its ticket is to be thought through
    /// again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rethink: Option<String>,
    /// Why the model's provider ended the workers, until the run is resumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unserved: Option<String>,
    /// The commit the run's change is counted from (`diff.base`): the one it started from, or the
    /// last one merged into it for a conflict.
    pub base: Option<String>,
    /// The last commit the driver made or saw (`diff.head`).
    pub head: Option<String>,
    /// The stages that are running, waiting or about to start.
    pub current: Vec<String>,
    /// `blueprint.start`, handled like a stage that has only edges.
    pub start: StageState,
    /// Every stage the run has touched.
    pub stages: BTreeMap<String, StageState>,
    /// What the current quiet point still has to handle, in the order it ended. `None` is the
    /// run's start.
    pub queue: Vec<Option<String>>,
    /// Workers have ended since the last commit.
    pub uncommitted: bool,
    /// An edge has reached `end`.
    pub reached_end: bool,
    /// The publisher has been called.
    pub published: bool,
    /// What the last publication left missing on the remote.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpublished: Vec<Missing>,
    /// Gates, questions and escalations, open and answered.
    pub items: Vec<Item>,
    /// The last summary of every stage that ended `done`, oldest first.
    pub summaries: Vec<Summary>,
    /// Rounds past `x-max-rounds` that escalation answers allowed, for every stage alike.
    pub granted: u64,
    /// Why the checks that failed wait for `resume` instead of sending the run back: the commit is
    /// the one they failed on before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
    /// Why building does not go on without a person, though it has rounds left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck: Option<Stuck>,
    /// Everything reviews sent the run back for, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<Cause>,
    /// Review threads a person closed with `run close`, in the order the driver saw them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<ClosedThread>,
    /// The last result of every stage check that has run, in the order each first ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckRan>,
    /// Failed stage checks that have not run again: DESIGN §3 rule 3 gives their output to every
    /// stage that starts until they do, in the order they failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failing: Vec<Cause>,
    /// The conflicts the run was sent back for, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<Conflict>,
    /// The last of them is not solved yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub conflicted: bool,
    /// The last route every edge condition chose, in the order each was first asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<Route>,
    /// What the last `drive` or `resume` was given; `None` before the first one recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<DriveOptions>,
    /// How the run's workers and checks are confined, as `run start` fixed it.
    #[serde(default)]
    pub isolation: Isolation,
    /// The start of another run this one does again, and does nothing else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<Again>,
}

/// The stage start a rerun does again (`run again`).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Again {
    /// The run it was a start of.
    pub run: String,
    /// The stage.
    pub stage: String,
    /// Its round, in both runs.
    pub round: u64,
    /// The commit the stage started at.
    pub head: String,
}

impl Again {
    /// Why no command goes on with the rerun `id`.
    pub fn not_continued(&self, id: &str) -> String {
        format!(
            "run {id} is a rerun of {}: it is not continued and publishes nothing; start it again with `{}`",
            self.run,
            self.command()
        )
    }

    /// The command that does the same start again.
    pub fn command(&self) -> String {
        format!(
            "factory run again {} {} --round {}",
            self.run, self.stage, self.round
        )
    }
}

/// Work of a finished run that conflicted with the branch it goes to (DESIGN §3).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The branch it goes to.
    pub branch: String,
    /// Where that was: the commit merged into the run's branch.
    pub commit: String,
    /// The merge, which has the markers in it.
    pub head: String,
    /// The stage that solves it.
    pub stage: String,
    /// The files that conflict.
    pub paths: Vec<String>,
    /// What git says about them.
    pub says: String,
}

/// A review thread a person closed (`run close`).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ClosedThread {
    /// `closed/<id>.json`: the order `run close` was called in.
    pub id: String,
    /// The thread root's comment id.
    pub thread: String,
    /// `resolved` or `wontfix`.
    pub status: String,
    /// Why, as the ORF event's `status_reason`.
    pub reason: String,
    /// Where it was given.
    pub source: AnswerSource,
}

/// A check's last result in this run, for every later worker's input.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CheckRan {
    /// The stage it belongs to; `None` for the edges of the run's start.
    pub stage: Option<String>,
    /// The stage's round when it last ran.
    pub round: u64,
    /// A stage's check, or what it requires before its worker starts, its analysers included.
    pub purpose: CheckPurpose,
    /// As in [`crate::CheckResult::check`].
    pub check: String,
    /// Whether it passed.
    pub passed: bool,
}

/// What an edge condition asked and where the run went. It only chose among edges: DESIGN §3
/// rule 11 has it listed as a route, never as a failed or passed check.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// The stage whose edge it is; `None` for the edges of the run's start.
    pub stage: Option<String>,
    /// The stage's round when it was asked.
    pub round: u64,
    /// The condition, as in [`crate::CheckResult::check`].
    pub check: String,
    /// Whether it held.
    pub held: bool,
    /// Where the run went; `None` until the edges were followed or the run escalated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub went: Option<Went>,
}

/// Where the run went from a stage's edges.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Went {
    /// The edges' targets: stages, or `end`.
    To(Vec<String>),
    /// No edge could be followed, or the foreman gave no valid choice.
    Escalation,
}

/// Keeps `routes` up to date with one event: an edge condition opens a route, and the
/// `edges-followed` or escalation that comes after it for the same stage says where it went.
/// `last_only` keeps one route per stage and condition, as a worker's input lists them.
pub(crate) fn track_route(routes: &mut Vec<Route>, event: &Event, last_only: bool) {
    let mut settle = |stage: &Option<String>, went: Went| {
        for route in routes.iter_mut() {
            if route.stage == *stage && route.went.is_none() {
                route.went = Some(went.clone());
            }
        }
    };
    match event {
        Event::ChecksEvaluated {
            stage,
            round,
            purpose: CheckPurpose::Edges,
            results,
        } => {
            for result in results {
                let route = Route {
                    stage: stage.clone(),
                    round: *round,
                    check: result.check.clone(),
                    held: result.passed,
                    went: None,
                };
                let same = |r: &Route| r.stage == route.stage && r.check == route.check;
                match routes.iter_mut().find(|r| last_only && same(r)) {
                    Some(earlier) => *earlier = route,
                    None => routes.push(route),
                }
            }
        }
        Event::EdgesFollowed { stage, to, .. } => settle(stage, Went::To(to.clone())),
        Event::ItemOpened(item) if item.kind == ItemKind::Escalation => {
            settle(&item.stage, Went::Escalation);
        }
        _ => {}
    }
}

/// What a `drive` or `resume` was given, recorded so the next one without them keeps them
/// (DESIGN §3, "There is no daemon").
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct DriveOptions {
    /// The worker program of `--launcher`; `None` for Claude Code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    /// Seconds a worker may run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_timeout: Option<f64>,
    /// Claude Code's `--max-turns`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    /// Claude Code's `--max-budget-usd`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_budget_usd: Option<f64>,
}

/// One stage in one run.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct StageState {
    /// How often the stage has started.
    pub round: u64,
    /// How often the stage was left through its edges.
    pub finished: u64,
    /// Worker launches in this round: 1, plus one per resumed question session or restart.
    pub launches: u64,
    /// Foreman launches for this round's edge choice.
    pub choices: u64,
    /// Where this round is.
    pub phase: Phase,
    /// A start is requested, with what sent the run here.
    pub pending: Option<Vec<Cause>>,
    /// The open escalation item that holds this stage back.
    pub escalation: Option<String>,
    /// What sent the run here for the current round.
    pub causes: Vec<Cause>,
    /// The worker session of the last launch.
    pub session: Option<String>,
    /// The answers the session was, or is about to be, resumed with.
    pub answers: Option<Vec<Answered>>,
    /// The last message of the worker that last exited, cut short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The worker that last exited ran past its time limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub timed_out: bool,
    /// The tool calls denied to the worker that last exited.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub denials: Vec<Denial>,
    /// The head at which `x-classify` found something to classify for the start that is due.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counted: Option<String>,
    /// The head the analysers of `x-analyse` ran at for the start that is due.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysed: Option<String>,
    /// The head at which a command among the stage's checks failed first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<String>,
    /// How often the checks ran again at that head.
    #[serde(default, skip_serializing_if = "none")]
    pub rechecks: u64,
    /// What repairing the stage's commands took since they failed first, in milliseconds;
    /// `None` once they pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repairing: Option<u64>,
    /// The part of it that workers took since the commands failed last.
    #[serde(default, skip_serializing_if = "none")]
    pub repair: u64,
    /// The round after that failure was given back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub given_back: bool,
    /// The head at which `x-analyse.require` held for the start that is due.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<String>,
}

impl StageState {
    /// Running, waiting on a human, or about to start: what a join waits for.
    pub fn active(&self) -> bool {
        self.phase != Phase::Idle || self.pending.is_some() || self.escalation.is_some()
    }

    /// The start that was due in `round` never got a worker: it counts as a round all the same.
    fn without_worker(&mut self, round: u64) {
        if round > self.round {
            self.round = round;
            self.causes = self.pending.take().unwrap_or_default();
            self.launches = 0;
            self.choices = 0;
            self.answers = None;
        }
        self.start_is_past();
    }

    /// What was found out for the start that was due holds for no later one.
    fn start_is_past(&mut self) {
        self.counted = None;
        self.analysed = None;
        self.required = None;
    }
}

/// For a run that was not told how long a worker may take: as long as one may by default.
const REPAIR_LIMIT: u64 = 60 * 60 * 1000;

/// What a repair counts for at least: many quick ones cost as much as a few long ones.
const LEAST_REPAIR: u64 = 5 * 60 * 1000;

/// How often checks that failed again on an unchanged commit are only run again. After that a
/// person is asked.
pub(crate) const RECHECKS: u64 = 3;

fn none(number: &u64) -> bool {
    *number == 0
}

static UNTOUCHED: StageState = StageState {
    failed_at: None,
    rechecks: 0,
    repairing: None,
    repair: 0,
    given_back: false,
    round: 0,
    finished: 0,
    launches: 0,
    choices: 0,
    phase: Phase::Idle,
    pending: None,
    escalation: None,
    causes: Vec::new(),
    session: None,
    answers: None,
    message: None,
    timed_out: false,
    denials: Vec::new(),
    counted: None,
    analysed: None,
    required: None,
};

/// Where a stage's current round is.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    /// Not in a round.
    #[default]
    Idle,
    /// Its worker runs.
    Running,
    /// Its worker was interrupted, or ended next to one that was; only `resume` goes on.
    Stopped,
    /// Starts again in the same round.
    Restart,
    /// Its worker ended; the quiet point handles it.
    Ended(Outcome),
    /// Its questions wait for answers.
    Questions,
    /// All questions answered: the same session goes on.
    Resume,
    /// Its checks passed.
    Checked,
    /// Its gates wait for answers.
    Gates,
    /// Ready to follow its edges.
    Passed,
    /// No condition held and several edges have none; the foreman chooses.
    Choosing {
        /// The targets the choice must be one of.
        eligible: Vec<String>,
        /// Refused answers so far.
        attempts: u32,
        /// Why each was refused, for the next attempt's input.
        refused: Vec<String>,
        /// The foreman was interrupted; only `resume` goes on.
        stopped: bool,
    },
}

/// How a worker ended, read from its result without a model.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Outcome {
    /// `{ "status": "done", "summary": … }`.
    Done {
        /// The worker's summary.
        summary: String,
    },
    /// `{ "status": "questions", "questions": […] }` in a stage with `x-questions`.
    Questions {
        /// The questions.
        questions: Vec<Question>,
    },
    /// The worker failed the stage.
    Failed {
        /// Why.
        reason: String,
    },
    /// Exit code 143.
    Interrupted,
}

/// A worker's question.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(from = "QuestionForm", into = "QuestionForm")]
pub struct Question {
    /// The question.
    pub question: String,
    /// The answer the worker would take; `None` when it gave none.
    pub suggested: Option<String>,
}

/// As a worker's result and `events.jsonl` spell a [`Question`]: a bare text has no suggestion,
/// which is also how every question was written before there were suggestions.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum QuestionForm {
    Text(String),
    Full {
        question: String,
        suggested: Option<String>,
    },
}

impl From<QuestionForm> for Question {
    fn from(form: QuestionForm) -> Question {
        let (question, suggested) = match form {
            QuestionForm::Text(question) => (question, None),
            QuestionForm::Full {
                question,
                suggested,
            } => (question, suggested),
        };
        Question {
            question,
            suggested: suggested.filter(|s| !s.trim().is_empty()),
        }
    }
}

impl From<Question> for QuestionForm {
    fn from(asked: Question) -> QuestionForm {
        match asked.suggested {
            None => QuestionForm::Text(asked.question),
            suggested => QuestionForm::Full {
                question: asked.question,
                suggested,
            },
        }
    }
}

/// What a human can answer.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ItemKind {
    /// A stage's gate.
    Gate,
    /// A worker's question.
    Question,
    /// The implicit escalation gate.
    Escalation,
}

/// A gate, a question or an escalation.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// `<run id>.<n>`: unique over all runs, so `run answer <id>` needs no run.
    pub id: String,
    /// What it is.
    pub kind: ItemKind,
    /// The stage it belongs to; `None` for an escalation at the run's start.
    pub stage: Option<String>,
    /// The stage's round when it opened.
    pub round: u64,
    /// The stage's launch that led to it.
    pub launch: u64,
    /// The gate's name.
    pub gate: Option<String>,
    /// What to show the human.
    pub prompt: String,
    /// The only answers accepted; empty for a question, which takes free text.
    pub answers: Vec<String>,
    /// For a question: the answer its worker would take, if it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested: Option<String>,
    /// What the human can judge it by.
    pub evidence: String,
    /// The answer, once given.
    pub answer: Option<Answer>,
}

/// A human's answer.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// One of the item's answers, or free text for a question.
    pub answer: String,
    /// Notes given with it.
    pub notes: Option<String>,
    /// The queue gave it: no person saw what it answers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken: bool,
}

/// Where an answer was given. A hook gets nothing a model couldn't forge, so this is no proof
/// that a person answered; it is the record the pull request shows before anyone merges.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum AnswerSource {
    /// `factory run answer` in a terminal.
    Terminal,
    /// `/gate` in a control-room session.
    ControlRoom {
        /// The Claude Code session id the hook was given.
        session: String,
    },
    /// `queue run`: what a question's worker suggested, or its own decision when a person left it
    /// alone.
    Queue,
}

impl std::fmt::Display for AnswerSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Terminal => write!(f, "from a terminal"),
            Self::ControlRoom { session } => write!(f, "from control-room session {session}"),
            Self::Queue => write!(f, "by the queue"),
        }
    }
}

/// A stage's summary, for the stages after it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// The stage.
    pub stage: String,
    /// Its round.
    pub round: u64,
    /// What its worker said it did.
    pub summary: String,
}

/// What sent the run to a stage, beyond a plain edge. It becomes part of the worker's input.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Cause {
    /// A worker failed its stage.
    WorkerFailed {
        /// The stage that failed.
        stage: String,
        /// Its round.
        round: u64,
        /// Why.
        reason: String,
        /// The worker's last message, cut short.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// The tool calls it was denied.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        denials: Vec<Denial>,
    },
    /// A check of a stage failed.
    CheckFailed {
        /// The stage whose check failed.
        stage: String,
        /// Its round.
        round: u64,
        /// The check, as `run: <command>` or `orf: …`.
        check: String,
        /// The last 200 lines of output, or the failing threads or tags.
        detail: String,
    },
    /// An analyser of a stage's `x-analyse`, or a check of its `require`, failed: the stage's
    /// worker was not started.
    RequireFailed {
        /// The stage whose worker was not started.
        stage: String,
        /// Its round.
        round: u64,
        /// The check, or `analyser: <id>`.
        check: String,
        /// As in a failed check, or why the analyser failed.
        detail: String,
    },
    /// A gate was answered.
    Gate {
        /// The stage of the gate.
        stage: String,
        /// The gate.
        gate: String,
        /// The answer.
        answer: String,
        /// The notes given with it.
        notes: Option<String>,
    },
    /// A human let the run go on at an escalation.
    Escalation {
        /// Why the run escalated.
        reason: String,
        /// `continue` or `rework`.
        answer: String,
        /// The note given with `rework`.
        notes: Option<String>,
    },
    /// The branch the finished work goes to changed the same code.
    Conflict(Conflict),
}

impl Cause {
    /// A command of a stage's checks failed: building is not done.
    pub fn is_command(&self) -> bool {
        matches!(self, Cause::CheckFailed { check, .. } if check.starts_with("run: "))
    }

    /// A review sent the work back.
    pub fn is_rejection(&self) -> bool {
        matches!(self, Cause::CheckFailed { .. }) && !self.is_command()
    }
}

/// Why building does not go on without a person.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Stuck {
    /// Repairing the commands took longer than one worker may.
    Time,
    /// The commands go on failing on one commit, in which nobody found anything to repair.
    Machine,
}

impl RunState {
    /// A stage's state; a stage the run hasn't touched is idle in round 0.
    pub fn stage(&self, name: &str) -> &StageState {
        self.stages.get(name).unwrap_or(&UNTOUCHED)
    }

    /// A stage's state, or the start's for `None`.
    pub fn node(&self, origin: &Option<String>) -> &StageState {
        match origin {
            Some(name) => self.stage(name),
            None => &self.start,
        }
    }

    fn node_mut(&mut self, origin: &Option<String>) -> &mut StageState {
        match origin {
            Some(name) => self.stages.entry(name.clone()).or_default(),
            None => &mut self.start,
        }
    }

    /// Items without an answer.
    pub fn open_items(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|item| item.answer.is_none())
    }

    /// The answer a gate of this stage got in the stage's current round.
    pub fn gate_answer(&self, stage: &str, gate: &str) -> Option<&Answer> {
        let round = self.stage(stage).round;
        self.items
            .iter()
            .filter(|item| item.kind == ItemKind::Gate && item.round == round)
            .filter(|item| item.stage.as_deref() == Some(stage))
            .find(|item| item.gate.as_deref() == Some(gate))
            .and_then(|item| item.answer.as_ref())
    }

    /// A worker or the foreman was stopped, or was running when its driver died.
    pub fn in_flight(&self) -> bool {
        self.held.is_some()
            || self
                .stages
                .values()
                .chain([&self.start])
                .any(|node| match &node.phase {
                    Phase::Running | Phase::Stopped => true,
                    Phase::Choosing { stopped, .. } => *stopped,
                    _ => false,
                })
    }

    /// A worker or the foreman was stopped and nothing has started it again: only `resume`
    /// goes on, though the status still says `running`.
    pub fn interrupted(&self) -> bool {
        self.held.is_some()
            || self
                .stages
                .values()
                .chain([&self.start])
                .any(|node| match &node.phase {
                    Phase::Stopped => true,
                    Phase::Choosing { stopped, .. } => *stopped,
                    _ => false,
                })
    }

    fn has_open(&self, stage: &str, kind: ItemKind) -> bool {
        self.open_items()
            .any(|item| item.kind == kind && item.stage.as_deref() == Some(stage))
    }

    fn leave_queue(&mut self, origin: &Option<String>) {
        self.queue.retain(|queued| queued != origin);
    }

    /// Apply one event. Needs no factory: every fact that came from the factory is in the event.
    pub fn apply(&mut self, event: &Event) {
        track_route(&mut self.routes, event, true);
        match event {
            Event::RunCreated { .. }
            | Event::Interrupted { .. }
            | Event::Resumed { .. }
            | Event::WorkerProgram { .. } => {}
            Event::DriveStarted { options, .. } => self.options = Some(options.clone()),
            Event::Again(again) => self.again = Some(again.clone()),
            Event::Conflicted(conflict) => {
                self.status = Status::Running;
                self.reached_end = false;
                self.published = false;
                self.unpublished.clear();
                self.base = Some(conflict.commit.clone());
                self.head = Some(conflict.head.clone());
                // The rounds the run had were for its own mistakes.
                self.granted += 1;
                self.conflicted = true;
                self.conflicts.push(conflict.clone());
                let cause = Cause::Conflict(conflict.clone());
                // A start after a failed one must know it too.
                self.failing.push(cause.clone());
                self.request(&conflict.stage, &[cause]);
            }
            Event::ThreadClosed(closed) => self.closed.push(closed.clone()),
            Event::ChoiceStarted { stage, .. } => self.node_mut(stage).choices += 1,
            Event::RunStarted { base, head } => {
                self.base = Some(base.clone());
                self.head = Some(head.clone());
                self.status = Status::Running;
                self.start.phase = Phase::Passed;
                self.queue.push(None);
            }
            Event::StageStarted {
                stage,
                round,
                launch,
                session,
                mode,
                ..
            } => {
                let node = self.stages.entry(stage.clone()).or_default();
                if *mode == StartMode::Start {
                    node.causes = node.pending.take().unwrap_or_default();
                    node.answers = None;
                    node.choices = 0;
                }
                node.round = *round;
                node.launches = *launch;
                node.session = Some(session.clone());
                node.phase = Phase::Running;
                node.start_is_past();
            }
            Event::FindingsCounted { stage, head, .. } => {
                self.node_mut(&Some(stage.clone())).counted = Some(head.clone());
            }
            Event::StageSkipped { stage, round } => {
                let origin = Some(stage.clone());
                let node = self.node_mut(&origin);
                node.without_worker(*round);
                node.phase = Phase::Passed;
                self.queue.push(origin);
            }
            Event::WorkerExited {
                stage,
                session,
                outcome,
                message,
                denials,
                timed_out,
                millis,
                ..
            } => {
                for node in self.stages.values_mut() {
                    if node.repairing.is_some() {
                        node.repair += millis.unwrap_or(0);
                    }
                }
                let node = self.stages.entry(stage.clone()).or_default();
                node.timed_out = *timed_out;
                node.session = Some(session.clone());
                node.message = message.clone();
                node.denials = denials.clone();
                if *outcome == Outcome::Interrupted {
                    node.phase = Phase::Stopped;
                } else {
                    node.phase = Phase::Ended(outcome.clone());
                    self.queue.push(Some(stage.clone()));
                    self.uncommitted = true;
                }
            }
            Event::Committed { head, .. } => {
                self.head = Some(head.clone());
                self.uncommitted = false;
                // Only now: a summary of work that was never committed describes nothing.
                for name in self.queue.clone().into_iter().flatten() {
                    let node = self.stage(&name);
                    if let Phase::Ended(Outcome::Done { summary }) = &node.phase {
                        let summary = Summary {
                            stage: name.clone(),
                            round: node.round,
                            summary: summary.clone(),
                        };
                        self.summaries.retain(|earlier| earlier.stage != name);
                        self.summaries.push(summary);
                        if self.solving(&name).is_some() {
                            self.conflicted = false;
                            self.failing.retain(|c| !matches!(c, Cause::Conflict(_)));
                        }
                    }
                }
            }
            Event::ChecksEvaluated {
                stage,
                round,
                purpose,
                results,
            } => {
                let passed = results.iter().all(|result| result.passed);
                if *purpose != CheckPurpose::Edges {
                    for result in results {
                        self.check_ran(stage, *round, *purpose, result);
                    }
                }
                if let (Some(stage), CheckPurpose::Require, true) = (stage, purpose, passed) {
                    let head = self.head.clone();
                    self.node_mut(&Some(stage.clone())).required = head;
                }
                if let (Some(stage), CheckPurpose::Checks) = (stage, purpose) {
                    self.judged(stage, results);
                }
                // The check ran again: its old output is no longer what the run is sent back for.
                if *purpose == CheckPurpose::Checks {
                    self.failing.retain(|cause| {
                        !matches!(cause, Cause::CheckFailed { stage: failed, .. }
                            if Some(failed) == stage.as_ref())
                    });
                }
                if let (Some(stage), CheckPurpose::Checks, true) = (stage, purpose, passed) {
                    self.node_mut(&Some(stage.clone())).phase = Phase::Checked;
                }
            }
            Event::AnalysersRan {
                stage,
                round,
                head,
                analysers,
            } => {
                let origin = Some(stage.clone());
                for ran in analysers {
                    self.check_ran(&origin, *round, CheckPurpose::Require, &ran.as_check());
                }
                // The facts are read again: what failed on the old ones is no longer what the
                // run is sent back for.
                self.failing.retain(|cause| {
                    !matches!(cause, Cause::RequireFailed { stage: failed, .. } if failed == stage)
                });
                if analysers.iter().all(|ran| ran.passed) {
                    self.node_mut(&origin).analysed = Some(head.clone());
                }
            }
            Event::ChecksHeld { reason, .. } => {
                self.held = Some(reason.clone());
                self.unserved = Some(reason.clone());
            }
            Event::StageFailed {
                stage,
                round,
                to,
                causes,
            } => {
                self.failing.extend(
                    causes
                        .iter()
                        .filter(|cause| {
                            matches!(
                                cause,
                                Cause::CheckFailed { .. } | Cause::RequireFailed { .. }
                            )
                        })
                        .cloned(),
                );
                let rejected = causes.iter().filter(|cause| cause.is_rejection());
                self.rejected.extend(rejected.cloned());
                let origin = Some(stage.clone());
                let node = self.node_mut(&origin);
                node.without_worker(*round);
                node.phase = Phase::Idle;
                self.leave_queue(&origin);
                self.request(to, causes);
            }
            Event::ItemOpened(item) => {
                self.items.push(item.clone());
                let node = self.node_mut(&item.stage);
                match item.kind {
                    ItemKind::Gate => node.phase = Phase::Gates,
                    ItemKind::Question => node.phase = Phase::Questions,
                    ItemKind::Escalation => {
                        node.phase = Phase::Idle;
                        node.escalation = Some(item.id.clone());
                    }
                }
                self.leave_queue(&item.stage);
            }
            Event::ItemAnswered {
                id,
                answer,
                notes,
                source,
            } => {
                let taken = *source == Some(AnswerSource::Queue);
                self.answered(id, answer, notes, taken);
            }
            Event::StartAllowed {
                stage,
                granted,
                causes,
            } => {
                self.granted = *granted;
                if self.stuck.take().is_some() {
                    // Repairing has its whole time again.
                    for node in self.stages.values_mut() {
                        node.repairing = node.repairing.map(|_| 0);
                        node.repair = 0;
                        node.rechecks = 0;
                    }
                }
                match stage {
                    Some(stage) => self.request(stage, causes),
                    None => {
                        self.start.causes.extend(causes.iter().cloned());
                        self.start.phase = Phase::Passed;
                        self.queue.push(None);
                    }
                }
            }
            Event::ChoiceNeeded { stage, eligible } => {
                self.node_mut(stage).phase = Phase::Choosing {
                    eligible: eligible.clone(),
                    attempts: 0,
                    refused: Vec::new(),
                    stopped: false,
                };
            }
            Event::ChoiceExited {
                stage,
                accepted,
                interrupted,
                reason,
                ..
            } => {
                if let Phase::Choosing {
                    attempts,
                    refused,
                    stopped,
                    ..
                } = &mut self.node_mut(stage).phase
                {
                    if *interrupted {
                        *stopped = true;
                        self.unserved = reason.clone();
                    } else if !accepted {
                        *attempts += 1;
                        refused.extend(reason.clone());
                    }
                }
            }
            Event::EdgesFollowed {
                stage, to, causes, ..
            } => {
                let node = self.node_mut(stage);
                node.phase = Phase::Idle;
                node.finished += 1;
                self.leave_queue(stage);
                for target in to {
                    if target == END {
                        self.reached_end = true;
                    } else {
                        self.request(target, causes);
                    }
                }
            }
            Event::RunDone => self.status = Status::Done,
            Event::Published { publication } => {
                self.published = true;
                self.unpublished = publication.missing.clone();
            }
            Event::WorkRejected { .. } => self.uncommitted = false,
            Event::RunFailed {
                reason,
                outgrown,
                rethink,
            } => {
                self.outgrown = outgrown.clone();
                self.rethink = rethink.clone();
                self.status = Status::Failed;
                self.failure = Some(reason.clone());
            }
        }
        if let Event::Interrupted { stages, .. } | Event::Resumed { stages, .. } = event {
            let phase = match event {
                Event::Interrupted { .. } => Phase::Stopped,
                _ => Phase::Restart,
            };
            for stage in stages {
                self.node_mut(&Some(stage.clone())).phase = phase.clone();
            }
            self.queue
                .retain(|queued| !queued.as_ref().is_some_and(|name| stages.contains(name)));
            self.uncommitted = false;
        }
        if let Event::Interrupted { reason, .. } = event {
            self.unserved = reason.clone();
        }
        if let Event::Resumed { .. } = event {
            self.unserved = None;
            self.held = None;
            for node in self.stages.values_mut().chain([&mut self.start]) {
                if let Phase::Choosing { stopped, .. } = &mut node.phase {
                    *stopped = false;
                }
            }
        }
        self.refresh();
    }

    /// The conflict this stage is to solve now.
    pub fn solving(&self, stage: &str) -> Option<&Conflict> {
        let last = self.conflicts.last().filter(|_| self.conflicted)?;
        (last.stage == stage).then_some(last)
    }

    /// Keeps the last result of a check of a stage.
    fn check_ran(
        &mut self,
        stage: &Option<String>,
        round: u64,
        purpose: CheckPurpose,
        result: &CheckResult,
    ) {
        let ran = CheckRan {
            stage: stage.clone(),
            round,
            purpose,
            check: result.check.clone(),
            passed: result.passed,
        };
        let same =
            |c: &CheckRan| c.stage == ran.stage && c.purpose == ran.purpose && c.check == ran.check;
        match self.checks.iter_mut().find(|c| same(c)) {
            Some(earlier) => *earlier = ran,
            None => self.checks.push(ran),
        }
    }

    /// Building goes on until its commands pass, so a round in which only they failed is given
    /// back, and once repairing them takes longer than one worker may, a person is asked. So is one after which they
    /// are judged again on the same commit: nobody changed it, so the work did not fail them.
    fn judged(&mut self, stage: &str, results: &[CheckResult]) {
        let head = self.head.clone();
        let limit = self.repair_limit();
        let failed: Vec<&CheckResult> = results.iter().filter(|r| !r.passed).collect();
        let broken = failed.iter().any(|r| r.is_command());
        let took: u64 = results.iter().filter_map(|r| r.millis).sum();
        let node = self.node_mut(&Some(stage.to_string()));
        let (mut give, mut stuck) = (false, None);
        if head.is_some() && node.failed_at == head {
            node.rechecks += 1;
            give = node.rechecks == 1 && !node.given_back;
            node.given_back |= give;
            if broken && node.rechecks > RECHECKS {
                stuck = Some(Stuck::Machine);
            }
        } else if broken {
            node.failed_at = head;
            node.rechecks = 0;
            let spent = node
                .repairing
                .map_or(0, |spent| spent + (node.repair + took).max(LEAST_REPAIR));
            node.repairing = Some(spent);
            give = failed.iter().all(|r| r.is_command());
            node.given_back = give;
            if spent >= limit {
                stuck = Some(Stuck::Time);
            }
        }
        node.repair = 0;
        if !broken {
            node.repairing = None;
        }
        if give {
            self.granted += 1;
        }
        self.stuck = stuck;
    }

    /// How long repairing a stage's commands may take before a person is asked, in milliseconds.
    fn repair_limit(&self) -> u64 {
        let options = self.options.as_ref();
        let limit = options.and_then(|options| options.worker_timeout);
        limit.map_or(REPAIR_LIMIT, |seconds| (seconds * 1000.0) as u64)
    }

    /// Several requests for one stage before it starts give one start with every cause.
    fn request(&mut self, stage: &str, causes: &[Cause]) {
        self.node_mut(&Some(stage.to_string()))
            .pending
            .get_or_insert_default()
            .extend(causes.iter().cloned());
    }

    fn answered(&mut self, id: &str, answer: &str, notes: &Option<String>, taken: bool) {
        let Some(item) = self.items.iter_mut().find(|item| item.id == id) else {
            return;
        };
        item.answer = Some(Answer {
            answer: answer.to_string(),
            notes: notes.clone(),
            taken,
        });
        let item = item.clone();
        match (item.kind, &item.stage) {
            (ItemKind::Escalation, origin) => self.node_mut(origin).escalation = None,
            (ItemKind::Gate, Some(stage)) if !self.has_open(stage, ItemKind::Gate) => {
                self.node_mut(&item.stage).phase = Phase::Passed;
                self.queue.push(item.stage.clone());
            }
            (ItemKind::Question, Some(stage)) if !self.has_open(stage, ItemKind::Question) => {
                // Only the questions of the launch that just asked: a session may ask twice.
                let answers = self
                    .items
                    .iter()
                    .filter(|other| other.kind == ItemKind::Question && other.stage == item.stage)
                    .filter(|other| other.round == item.round && other.launch == item.launch)
                    .filter_map(|other| {
                        let answer = other.answer.as_ref()?;
                        Some(Answered {
                            question: other.prompt.clone(),
                            answer: answer.answer.clone(),
                            notes: answer.notes.clone(),
                        })
                    })
                    .collect();
                let node = self.node_mut(&item.stage);
                node.answers = Some(answers);
                node.phase = Phase::Resume;
            }
            _ => {}
        }
    }

    fn refresh(&mut self) {
        self.current = self
            .stages
            .iter()
            .filter(|(_, node)| node.active())
            .map(|(name, _)| name.clone())
            .collect();
        if let Some(again) = &self.again {
            // What else was due or waited in the other run is not this one's.
            self.current.retain(|name| *name == again.stage);
            if !self.status.finished() {
                self.status = Status::Running;
            }
            return;
        }
        if matches!(self.status, Status::Created) || self.status.finished() {
            return;
        }
        let escalated = self
            .open_items()
            .any(|item| item.kind == ItemKind::Escalation);
        self.status = if escalated {
            Status::Escalated
        } else if self.open_items().next().is_some() {
            Status::Waiting
        } else {
            Status::Running
        };
    }
}

/// The state a list of events leaves behind. `None` unless the first one is `run-created`.
pub fn rebuild<'a>(events: impl IntoIterator<Item = &'a Event>) -> Option<RunState> {
    let mut events = events.into_iter();
    let Event::RunCreated {
        id,
        factory,
        ticket,
        branch,
        started_from,
        input,
        input_file,
        entry,
        isolation,
    } = events.next()?
    else {
        return None;
    };
    let mut state = RunState {
        id: id.clone(),
        factory: factory.clone(),
        ticket: ticket.clone(),
        branch: branch.clone(),
        started_from: started_from.clone(),
        input: input.clone(),
        input_file: input_file.clone(),
        entry: entry.clone(),
        status: Status::Created,
        failure: None,
        outgrown: None,
        rethink: None,
        stuck: None,
        rejected: Vec::new(),
        unserved: None,
        base: None,
        head: None,
        current: Vec::new(),
        start: StageState::default(),
        stages: BTreeMap::new(),
        queue: Vec::new(),
        uncommitted: false,
        reached_end: false,
        published: false,
        unpublished: Vec::new(),
        items: Vec::new(),
        granted: 0,
        held: None,
        summaries: Vec::new(),
        closed: Vec::new(),
        checks: Vec::new(),
        failing: Vec::new(),
        conflicts: Vec::new(),
        conflicted: false,
        routes: Vec::new(),
        options: None,
        isolation: isolation.clone(),
        again: None,
    };
    for event in events {
        state.apply(event);
    }
    Some(state)
}
