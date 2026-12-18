//! The runtime of DESIGN §3: drives one run through a factory's blueprint.
//!
//! [`machine`] holds every rule and touches nothing. [`Driver`] performs what the machine
//! decides through the seams ([`Launcher`], [`Workspace`], [`Review`], [`Commands`],
//! [`Publisher`], [`Clock`], [`Ids`], [`Processes`]) and keeps the run directory ([`Store`]).
//! [`create`], [`questions`], [`answer`] and [`status`] are the rest of what `factory run`
//! needs.

mod driver;
mod error;
mod event;
mod git;
mod input;
pub mod machine;
mod process;
mod program;
mod review;
mod run;
mod seam;
mod state;
mod store;

pub use driver::{Driver, Progress, Seams};
pub use error::Error;
pub use event::{CheckPurpose, CheckResult, Event, Record, StartMode};
pub use git::{GitWorkspace, RefReview, check_identity, exclude_run_directory, product_repo};
pub use input::{answers_input, choice_input, render_causes, stage_input};
pub use program::{CHECK_TIMEOUT, LocalPublisher, ProgramLauncher, ShellCommands, WORKER_TIMEOUT};
pub use review::open_threads;
pub use run::{FailedCheck, NewRun, StatusReport, answer, create, questions, status};
pub use seam::{
    Answered, Clock, CommandRequest, CommandResult, Commands, Ids, LaunchRequest, LaunchResult,
    Launcher, Processes, PsProcesses, PublishRequest, Publisher, Purpose, RandomIds, Resume,
    Review, SeamError, SeamResult, SystemClock, Workspace,
};
pub use state::{
    Answer, Cause, END, FactoryRef, Item, ItemKind, Outcome, Phase, RunState, StageState, Status,
    Summary, rebuild,
};
pub use store::Store;
