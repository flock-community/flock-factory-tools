//! The runtime of DESIGN §3: drives one run through a factory's blueprint.
//!
//! [`machine`] holds every rule and touches nothing. [`Driver`] performs what the machine
//! decides through the seams ([`Launcher`], [`Workspace`], [`Review`], [`Commands`],
//! [`Publisher`], [`Clock`], [`Ids`], [`Processes`], [`WriteRules`]) and keeps the run
//! directory ([`Store`]).
//! [`create`], [`questions`], [`answer`] and [`status`] are the rest of what `factory run`
//! needs.

mod addons;
mod again;
mod analyse;
mod confine;
mod conflict;
mod documents;
mod driver;
pub mod egress;
mod error;
mod event;
mod findings;
mod flow;
mod gather;
mod git;
mod input;
mod logs;
pub mod machine;
mod markdown;
mod process;
mod program;
mod publish;
mod queue;
mod review;
mod run;
mod seam;
pub mod seatbelt;
mod state;
mod stats;
mod store;
mod tickets;
mod times;
mod turn;
mod upstream;
mod worker;

pub use addons::{accepted_addons, kept_addons};
pub use again::{Rerun, comparison, own, rerun, write_comparison};
pub use confine::{
    BASE_ENV, CONFINED, Confined, Confinement, HARNESS_SIGN_IN, HIDDEN, Host, Isolation,
    IsolationKind, LAYERS, Lent, NO_BWRAP, NO_LAYERS, NO_SEATBELT, OUTBOX, Outbox, Plan, Process,
    ROUND, RUN_DIR, STAGE, Worker, bwrap_works, cache_dir, find_bwrap, layers_supported, plan,
    remove_layers, spawn_confined,
};
pub use conflict::{CONFLICTS, Moved, send_back};
pub use documents::{
    DOCUMENT_CHARS, DOCUMENTS_CHARS, DocumentText, Handout, StartDocuments, always_left_out,
    documents_at, missing_documents, tracked_at,
};
pub use driver::{Driver, Progress, REPLY, REQUEST, Seams};
pub use error::Error;
pub use event::{AnalyserRan, CheckPurpose, CheckResult, Event, Record, StartMode, WaitingAt};
pub use findings::{FindingAt, Findings, ProposedCheck};
pub use flow::{Beside, Kind, Mark, Moment, Row, Span, flow, outline};
pub use gather::{GATHER, Gather, Gathered};
pub use git::{
    GitWorkspace, RefReview, check_identity, exclude_run_directory, files_at, head_commit,
    other_checkout, product_repo,
};
pub use input::{
    ADDONS, CHANGE_CHARS, DOCUMENTS, REVIEW_BODY_CHARS, REVIEW_THREADS, answers_input,
    choice_input, network_input, render_causes, review_input, run_context, stage_ending,
    stage_input, stage_input_with, tag_text,
};
pub use logs::{OUTPUT, OUTPUT_REMOVED, output_log, trim_logs};
pub use markdown::{code, harmless};
pub use process::{interrupt, spawn_group, this_program};
pub use program::{
    CHECK_TIMEOUT, ConfinedCommands, INTERRUPT_GRACE, NETWORK, ProgramLauncher, ShellCommands,
    WORKER_TIMEOUT, Watch, WorkerRun, not_started, run_check, run_worker,
};
pub use publish::{
    Ending, GitPublisher, NoPublisher, Pull, RunNumbers, Spent, StartAddons, numbers, pull_request,
    result,
};
pub use queue::{
    End, Onto, Queue, QueueFile, Stand, Step, Ticket, answered, needs_refining, stand, steps,
};
pub use review::{
    Appender, NotAppended, append_as, current_annotations, fill_head, open_threads, sign,
};
pub use run::{
    FailedCheck, Keep, Look, NewRun, StatusReport, addons_at, answer, close, create, look,
    pending_closes, publish, questions, start, start_again, start_commit, status,
};
pub use seam::{
    Answered, AnyPath, ChangedFile, Clock, CommandRequest, CommandResult, Commands, Denial, Ids,
    LaunchRequest, LaunchResult, Launcher, Missing, Processes, PsProcesses, Publication,
    PublishRequest, Publisher, Purpose, RandomIds, Resume, Review, SeamError, SeamResult,
    SystemClock, Tokens, WorkerProgram, Workspace, WriteRules,
};
pub use state::{
    Again, Answer, AnswerSource, Cause, CheckRan, ClosedThread, Conflict, DriveOptions, END,
    FactoryRef, Item, ItemKind, Outcome, Phase, Question, Route, RunState, StageState, Status,
    Stuck, Summary, Went, rebuild,
};
pub use stats::{CHOOSING, Share, StageShare, Stats};
pub use store::{DriverLock, Store};
pub use times::{Times, ended};
pub use turn::{InTurn, checks_at_once, turns_dir};
pub use upstream::{Upstream, changed, conflicts, default_branch, holds, same_as};
pub use worker::{WorkerProcess, find_worker, find_worker_patiently};
