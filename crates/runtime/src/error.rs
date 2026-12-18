//! Why the runtime refuses or stops.

use std::fmt;
use std::io;
use std::path::PathBuf;

use crate::machine::Refusal;
use crate::seam::SeamError;

/// Why a library call did not do what was asked.
#[derive(Debug)]
pub enum Error {
    /// A file of the run directory could not be read or written.
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
    /// A file of the run directory doesn't hold what the runtime wrote.
    Corrupt {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// A seam failed. The run stays where it was.
    Seam {
        /// Which one.
        seam: &'static str,
        /// What it reported.
        source: SeamError,
    },
    /// Another process drives the run.
    Locked {
        /// That process.
        pid: u32,
    },
    /// The lock's process is gone; only `resume` takes the run over.
    StaleLock {
        /// The process that held it.
        pid: u32,
    },
    /// Another run with this ticket key is unfinished.
    TicketBusy {
        /// The ticket key.
        ticket: String,
        /// The unfinished run.
        run: String,
    },
    /// A run with this id exists.
    RunExists {
        /// The id.
        id: String,
    },
    /// A run id must be letters, digits, `.`, `_` and `-`, starting with a letter or digit.
    InvalidId {
        /// The id.
        id: String,
    },
    /// The run was created with another factory or factory version.
    FactoryMismatch {
        /// What the run was created with.
        run: String,
        /// What was given.
        given: String,
    },
    /// No gate or question has this id.
    UnknownItem {
        /// The id.
        id: String,
    },
    /// The gate or question has its answer.
    AlreadyAnswered {
        /// The id.
        id: String,
    },
    /// The answer is not one of the gate's `x-answers`.
    AnswerNotAllowed {
        /// The id.
        id: String,
        /// The answer given.
        answer: String,
        /// The answers accepted.
        allowed: Vec<String>,
    },
    /// The machine refused a step: the run directory was changed by something else.
    Refused(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Corrupt { path, message } => write!(f, "{}: {message}", path.display()),
            Error::Seam { seam, source } => write!(f, "{seam}: {source}"),
            Error::Locked { pid } => write!(f, "process {pid} is driving this run"),
            Error::StaleLock { pid } => write!(
                f,
                "the run's driver, process {pid}, is gone; use `resume` to take the run over"
            ),
            Error::TicketBusy { ticket, run } => {
                write!(f, "run {run} for ticket {ticket} is not finished")
            }
            Error::RunExists { id } => write!(f, "run {id} exists"),
            Error::InvalidId { id } => write!(
                f,
                "`{id}` can't be a run id: use letters, digits, `.`, `_` and `-`, starting with a letter or digit"
            ),
            Error::FactoryMismatch { run, given } => {
                write!(f, "the run was created with {run}, not {given}")
            }
            Error::UnknownItem { id } => write!(f, "no gate or question has id {id}"),
            Error::AlreadyAnswered { id } => write!(f, "{id} is already answered"),
            Error::AnswerNotAllowed {
                id,
                answer,
                allowed,
            } => write!(
                f,
                "{id} doesn't accept `{answer}`; its answers are: {}",
                allowed.join(", ")
            ),
            Error::Refused(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Seam { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::UnknownItem { id } => Error::UnknownItem { id },
            Refusal::AlreadyAnswered { id } => Error::AlreadyAnswered { id },
            Refusal::AnswerNotAllowed {
                id,
                answer,
                allowed,
            } => Error::AnswerNotAllowed {
                id,
                answer,
                allowed,
            },
            Refusal::Unexpected(message) => Error::Refused(message),
        }
    }
}
