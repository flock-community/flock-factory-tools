//! The lines of `events.jsonl`: every step of a run, with the facts it rests on.

use serde::{Deserialize, Serialize};

use crate::confine::Isolation;
use crate::documents::StartDocuments;
use crate::seam::{Denial, Publication, Tokens};
use crate::state::{
    Again, AnswerSource, Cause, ClosedThread, Conflict, DriveOptions, FactoryRef, Item, ItemKind,
    Outcome,
};

/// One line of `events.jsonl`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Record {
    /// When the driver wrote it, RFC 3339.
    pub at: String,
    /// Where a start of a stage begins ([`Event::begins`]): how many lines the review log had
    /// then, so that the log can be read as it was. Absent elsewhere and in older runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_lines: Option<usize>,
    /// What happened.
    #[serde(flatten)]
    pub event: Event,
}

impl Record {
    /// [`Record::at`] in milliseconds since the epoch; `None` when it can't be read.
    pub fn at_millis(&self) -> Option<u64> {
        crate::times::millis(&self.at)
    }
}

/// How a stage's worker is launched.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum StartMode {
    /// A new round.
    Start,
    /// The same session goes on with the answers to its questions; the same round.
    Resume,
    /// Again after an interruption; the same round.
    Restart,
}

/// What a list of checks was evaluated for.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum CheckPurpose {
    /// A stage's `x-check`.
    Checks,
    /// The `x-when` checks of a stage's edges, in edge order.
    Edges,
    /// A stage's `x-analyse.require`, before its worker starts.
    Require,
}

/// One analyser at a stage's start (Open Factory Profile §13).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct AnalyserRan {
    /// Its `id`, which is also its actor in the review log.
    pub analyser: String,
    /// Whether its result is in the log.
    pub passed: bool,
    /// Its result for this head was in the log already, so it was not run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already: bool,
    /// How many hunks it tagged in this run of it.
    #[serde(default)]
    pub hunks: usize,
    /// For a failure: why.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// How long it took, in milliseconds; absent when it was not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub millis: Option<u64>,
}

impl AnalyserRan {
    /// The analyser as a check of its stage: `require` fails on one as it does on a check.
    pub fn as_check(&self) -> CheckResult {
        CheckResult {
            check: format!("analyser: {}", self.analyser),
            passed: self.passed,
            detail: self.detail.clone(),
            millis: self.millis,
        }
    }
}

/// One evaluated check.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    /// `run: <command>`, `orf: no-open-blocking`, `orf: no-own-open-blocking`,
    /// `orf: tag-below <id> <value>`, `orf: has-tag <id>` or `orf: every-hunk <id>`.
    pub check: String,
    /// Whether it passed.
    pub passed: bool,
    /// For a failure: the last 200 lines of output, the open blocking threads, or the tags.
    pub detail: String,
    /// How long it took, in milliseconds; absent in runs from before it was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub millis: Option<u64>,
}

impl CheckResult {
    /// Whether it is a command, which judges the commit alone and not the review too.
    pub fn is_command(&self) -> bool {
        self.check.starts_with("run: ")
    }
}

/// An open gate, question or escalation, as a resume found it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct WaitingAt {
    /// The item's id.
    pub item: String,
    /// What it is.
    pub kind: ItemKind,
    /// Its stage; `None` at the run's start.
    pub stage: Option<String>,
    /// The gate's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<String>,
}

/// What happened. `stage: null` is the run's start (`blueprint.start`).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    /// The run exists.
    RunCreated {
        /// The run id.
        id: String,
        /// The factory.
        factory: FactoryRef,
        /// The ticket key.
        ticket: Option<String>,
        /// The run's branch.
        branch: String,
        /// The branch checked out when the run started; absent on a detached HEAD and in runs
        /// from before it was recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_from: Option<String>,
        /// The run's input.
        input: String,
        /// The file the input was read from; `None` for an idea.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_file: Option<String>,
        /// The stage the run enters at instead of `blueprint.start`; absent for a run from the
        /// start and in runs from before it was recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry: Option<String>,
        /// How its workers and checks are confined (DESIGN §8); a run from before it was
        /// recorded reads as `none`.
        #[serde(default)]
        isolation: Isolation,
    },
    /// The first drive: the review got its first `diff` event.
    RunStarted {
        /// `diff.base`.
        base: String,
        /// `diff.head`.
        head: String,
    },
    /// Before a start of a stage with `x-classify`: the run has fixed findings, so its worker
    /// has something to classify (profile §14).
    FindingsCounted {
        /// The stage.
        stage: String,
        /// The round that is about to start.
        round: u64,
        /// The head they were counted at.
        head: String,
        /// How many findings are fixed.
        fixed: u64,
    },
    /// A stage with `x-classify` was due and the run has no fixed finding: its worker is not
    /// started, nothing of the stage is evaluated, and the run goes on with its edges.
    StageSkipped {
        /// The stage.
        stage: String,
        /// The round this counts as.
        round: u64,
    },
    /// A stage's worker starts.
    StageStarted {
        /// The stage.
        stage: String,
        /// Its worker.
        worker: String,
        /// The round; one more than before only for `mode: start`.
        round: u64,
        /// The launch within the round.
        launch: u64,
        /// The session the worker runs under.
        session: String,
        /// Why it starts.
        mode: StartMode,
        /// The add-ons the start was given, by path; absent in older runs and when none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        addons: Vec<String>,
        /// The documents the start was given and those left out; absent in older runs and in a
        /// factory without `x-documents`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        documents: Option<StartDocuments>,
    },
    /// A stage's worker has exited.
    WorkerExited {
        /// The stage.
        stage: String,
        /// Its round.
        round: u64,
        /// The launch within the round.
        launch: u64,
        /// The session, as the worker reported it.
        session: String,
        /// The process's exit code.
        exit_code: i32,
        /// The result's `is_error`.
        is_error: bool,
        /// The launcher stopped it for running too long.
        timed_out: bool,
        /// The result's cost.
        cost_usd: Option<f64>,
        /// The result's turns.
        turns: Option<u64>,
        /// The result's tokens; absent in runs from before they were recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens: Option<Tokens>,
        /// The worker's own wall-clock run time; a batch's exits are recorded together, so the
        /// records' times cannot tell parallel starts apart.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        millis: Option<u64>,
        /// The command line, when the launcher reports it.
        command_line: Option<String>,
        /// Tool calls the harness denied.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        denials: Vec<Denial>,
        /// What the worker had to guess for want of a skill, in its words.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skills: Vec<String>,
        /// The worker's last message, cut short: its `result` text, else its summary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// What the runtime read from the result.
        outcome: Outcome,
    },
    /// A worker was interrupted: these stages wait for `resume`, and nothing was committed.
    Interrupted {
        /// The stages that were running together.
        stages: Vec<String>,
        /// The driver was asked to stop (SIGINT or SIGTERM) and ended them, whatever they
        /// returned; otherwise a worker died of SIGTERM or its model's provider ended it.
        #[serde(default)]
        requested: bool,
        /// What the provider said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// A drive or resume took the run, with these options.
    DriveStarted {
        /// `resume` rather than `drive`.
        resume: bool,
        /// What it was given, or took from the drive before.
        #[serde(flatten)]
        options: DriveOptions,
    },
    /// A drive or resume took the run, with workers run by this program.
    WorkerProgram {
        /// The program, as found on the `PATH`.
        program: String,
        /// The version it reported.
        version: String,
        /// The version the tools were checked against.
        checked_against: String,
    },
    /// `resume` took the run over; these stages start again in the same round.
    Resumed {
        /// The stages whose work was thrown away.
        stages: Vec<String>,
        /// What waits for a human, so a resume that starts nothing says why.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        waiting: Vec<WaitingAt>,
    },
    /// The quiet point's check failed: these stages fail, and nothing of their work is kept.
    WorkRejected {
        /// The stages that ended at this quiet point.
        stages: Vec<String>,
        /// The head a worker left the branch at; the branch is back at the recorded one.
        moved: Option<String>,
        /// Changed paths that no write rule of these stages covers.
        paths: Vec<String>,
        /// What the changes under the add-on folder break, as `path: rule`; absent in older
        /// runs.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        addons: Vec<String>,
    },
    /// The quiet point's commit.
    Committed {
        /// The head after it.
        head: String,
        /// Whether the head moved, and so the review got a new `diff` event.
        moved: bool,
    },
    /// The analysers of a stage's `x-analyse` ran, before its worker starts.
    AnalysersRan {
        /// The stage.
        stage: String,
        /// The round that is about to start.
        round: u64,
        /// The head whose hunks they read.
        head: String,
        /// One result per analyser, in order.
        analysers: Vec<AnalyserRan>,
    },
    /// Checks were evaluated.
    ChecksEvaluated {
        /// The stage whose checks or edges they belong to.
        stage: Option<String>,
        /// Its round.
        round: u64,
        /// A stage's checks, its edges' conditions, or what must hold before its worker starts.
        purpose: CheckPurpose,
        /// One result per check, in order.
        results: Vec<CheckResult>,
    },
    /// A command failed again on the commit it had failed on: who had to repair it changed nothing,
    /// so the cause is not in the work. Nobody starts again; `resume` runs the checks again.
    ChecksHeld {
        /// The stage whose checks they are.
        stage: String,
        /// Its round.
        round: u64,
        /// Which commands, in words for a person.
        reason: String,
    },
    /// A stage failed; `to` will start with the causes as input.
    StageFailed {
        /// The stage.
        stage: String,
        /// Its round.
        round: u64,
        /// The stage that starts next: the stage itself when its worker failed, its `onFail`
        /// when a check failed.
        to: String,
        /// The worker's failure, or every failed check or analyser.
        causes: Vec<Cause>,
    },
    /// A gate, question or escalation opened.
    ItemOpened(Item),
    /// A human answered.
    ItemAnswered {
        /// The item.
        id: String,
        /// The answer.
        answer: String,
        /// Notes given with it.
        notes: Option<String>,
        /// Where it was given; `None` in logs from before answers had a source.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<AnswerSource>,
    },
    /// A person closed a review thread with `run close`; its ORF `status` event is in the log.
    /// Nothing waiting starts again for it.
    ThreadClosed(ClosedThread),
    /// An escalation answer allows one more round: the stage starts again, or the start
    /// chooses again.
    StartAllowed {
        /// The stage.
        stage: Option<String>,
        /// Rounds past `x-max-rounds` allowed so far, for every stage of the run.
        granted: u64,
        /// The answer, as input.
        causes: Vec<Cause>,
    },
    /// No condition held and several edges have none.
    ChoiceNeeded {
        /// The stage whose edges they are.
        stage: Option<String>,
        /// Their targets.
        eligible: Vec<String>,
    },
    /// The foreman starts, to choose an edge.
    ChoiceStarted {
        /// The stage whose edges it chooses among.
        stage: Option<String>,
        /// The attempt, 1 to 3.
        attempt: u32,
        /// The session it runs under.
        session: String,
        /// The blueprint's worker.
        worker: String,
    },
    /// The foreman has exited.
    ChoiceExited {
        /// The stage whose edges it chose among.
        stage: Option<String>,
        /// The attempt.
        attempt: u32,
        /// The session.
        session: String,
        /// The process's exit code.
        exit_code: i32,
        /// The result's `is_error`.
        is_error: bool,
        /// The launcher stopped it for running too long.
        timed_out: bool,
        /// The result's cost.
        cost_usd: Option<f64>,
        /// The result's turns.
        turns: Option<u64>,
        /// The result's tokens; absent in runs from before they were recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens: Option<Tokens>,
        /// The worker's own wall-clock run time; a batch's exits are recorded together, so the
        /// records' times cannot tell parallel starts apart.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        millis: Option<u64>,
        /// The command line, when the launcher reports it.
        command_line: Option<String>,
        /// Tool calls the harness denied.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        denials: Vec<Denial>,
        /// What it chose, if it answered.
        choice: Option<String>,
        /// Whether the choice is an eligible target.
        accepted: bool,
        /// Exit code 143: not an attempt.
        interrupted: bool,
        /// Why the answer was refused.
        reason: Option<String>,
    },
    /// A stage was left through its edges.
    EdgesFollowed {
        /// The stage.
        stage: Option<String>,
        /// Its round.
        round: u64,
        /// The targets: stages, or `end`.
        to: Vec<String>,
        /// Gate answers and notes, as input for the targets.
        causes: Vec<Cause>,
    },
    /// An edge reached `end` and nothing was left.
    RunDone,
    /// The publisher was called.
    Published {
        /// What it did.
        #[serde(flatten)]
        publication: Publication,
    },
    /// The run ended without reaching `end`.
    RunFailed {
        /// Why.
        reason: String,
        /// The stage that ran past the time limit: the ticket is to be split.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outgrown: Option<String>,
        /// What the reviews found, or the build that never passed: the ticket's solution is to be
        /// thought through again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rethink: Option<String>,
    },
    /// The run does one stage start of another run again. The events before this one are that
    /// run's, up to that start; the run's own come after it.
    Again(Again),
    /// The run was done and its work conflicted with the branch it goes to. That branch is merged
    /// into the run's, and the run goes on at the stage that solves it.
    Conflicted(Conflict),
}

impl Event {
    /// The stage and round of the start this event belongs to, when it can be the first of one:
    /// what is counted or analysed for a start comes before its worker.
    pub fn begins(&self) -> Option<(&str, u64)> {
        match self {
            Event::FindingsCounted { stage, round, .. }
            | Event::StageSkipped { stage, round }
            | Event::AnalysersRan { stage, round, .. }
            | Event::StageStarted { stage, round, .. } => Some((stage, *round)),
            _ => None,
        }
    }
}
