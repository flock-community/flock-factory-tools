//! What the command line calls besides driving: create a run, list what waits, answer, status.

use std::fs;
use std::io;
use std::path::Path;

use profile::Factory;

use crate::error::Error;
use crate::event::{CheckPurpose, Event, Record};
use crate::machine::check_answer;
use crate::seam::Clock;
use crate::state::{AnswerSource, ClosedThread, FactoryRef, Item, RunState};
use crate::store::{AnswerFile, CloseFile, Store, exclusive};

/// A run to create.
#[derive(Debug, Clone, Copy)]
pub struct NewRun<'a> {
    /// The run id: its directory name, `diff.run`, and the ORF ref's name.
    pub id: &'a str,
    /// The loaded factory.
    pub factory: &'a Factory,
    /// Where the factory came from, for the record.
    pub factory_ref: &'a str,
    /// The run's input: the idea, or the content of the input file.
    pub input: &'a str,
    /// The input file as given, when the input came from one.
    pub input_file: Option<&'a str>,
    /// The ticket key, for tracing.
    pub ticket: Option<&'a str>,
    /// The run's branch.
    pub branch: &'a str,
}

/// `run status`.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusReport {
    /// The run's state.
    pub run: RunState,
    /// What waits for a human.
    pub open: Vec<Item>,
    /// Every failed check of a stage so far, oldest first.
    pub failed_checks: Vec<FailedCheck>,
    /// `events.jsonl`.
    pub history: Vec<Record>,
}

/// A check that failed a stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedCheck {
    /// The stage.
    pub stage: Option<String>,
    /// Its round.
    pub round: u64,
    /// The check.
    pub check: String,
    /// The last 200 lines of output, or the failing threads or tags.
    pub detail: String,
}

/// Creates the run's directory under `runs` with its first event. Refused while another run
/// with the same ticket key is unfinished. The branch, the worktree and the ORF ref are the
/// caller's to make.
pub fn create(runs: &Path, new: &NewRun<'_>, clock: &dyn Clock) -> Result<Store, Error> {
    let io_error = |path: &Path| {
        let path = path.to_path_buf();
        move |source: io::Error| Error::Io { path, source }
    };
    // The id is a directory name, part of a git ref and of ORF event ids.
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if !new.id.starts_with(|c: char| c.is_ascii_alphanumeric()) || !new.id.chars().all(plain) {
        return Err(Error::InvalidId {
            id: new.id.to_string(),
        });
    }
    fs::create_dir_all(runs).map_err(io_error(runs))?;
    // Two `run start` for one ticket at the same moment must not both pass the check below.
    let _guard = exclusive(runs)?;
    if let Some(ticket) = new.ticket {
        for entry in fs::read_dir(runs).map_err(io_error(runs))? {
            let other = Store::open(entry.map_err(io_error(runs))?.path());
            // What isn't a run directory can't hold the ticket.
            let Ok(state) = other.state() else { continue };
            if state.ticket.as_deref() == Some(ticket) && !state.status.finished() {
                return Err(Error::TicketBusy {
                    ticket: ticket.to_string(),
                    run: state.id,
                });
            }
        }
    }
    let dir = runs.join(new.id);
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(Error::RunExists {
                id: new.id.to_string(),
            });
        }
        Err(error) => return Err(io_error(&dir)(error)),
    }
    for sub in ["checks", "workers", "answers"] {
        fs::create_dir(dir.join(sub)).map_err(io_error(&dir))?;
    }
    let store = Store::open(dir);
    store.append(&[Record {
        at: clock.now(),
        event: Event::RunCreated {
            id: new.id.to_string(),
            factory: FactoryRef {
                reference: new.factory_ref.to_string(),
                name: new.factory.name.clone(),
                version: new.factory.version.clone(),
            },
            ticket: new.ticket.map(str::to_string),
            branch: new.branch.to_string(),
            input: new.input.to_string(),
            input_file: new.input_file.map(str::to_string),
        },
    }])?;
    store.write_state(&store.state()?)?;
    Ok(store)
}

/// `run questions`: the gates, questions and escalations that wait for an answer.
pub fn questions(store: &Store) -> Result<Vec<Item>, Error> {
    Ok(waiting(store, &store.state()?))
}

fn waiting(store: &Store, state: &RunState) -> Vec<Item> {
    state
        .open_items()
        // Answered, though the driver hasn't seen the answer yet.
        .filter(|item| !store.has_answer(&item.id))
        .cloned()
        .collect()
}

/// `run answer`: writes `answers/<id>.json`, once. Refuses an id that isn't open, an item
/// that has its answer, and an answer that is not one of a gate's `x-answers`; a question
/// takes any text. The driver reads the file at its next quiet point. The source goes into the
/// record as given: nothing here can check it.
pub fn answer(
    store: &Store,
    id: &str,
    answer: &str,
    notes: Option<&str>,
    source: &AnswerSource,
) -> Result<(), Error> {
    let state = store.state()?;
    check_answer(&state, id, answer)?;
    store.write_answer(&AnswerFile {
        id: id.to_string(),
        answer: answer.to_string(),
        notes: notes.map(str::to_string),
        source: Some(source.clone()),
    })
}

/// `run close`, after its ORF `status` event was appended: records the close for the driver,
/// which turns it into a `thread-closed` event at its next look, before it publishes. Refused for a finished run,
/// whose review was published as it was. Returns the close's number.
pub fn close(
    store: &Store,
    thread: &str,
    status: &str,
    reason: &str,
    source: &AnswerSource,
) -> Result<String, Error> {
    let _guard = store.guard()?;
    let state = store.state()?;
    if state.status.finished() {
        return Err(Error::Refused(format!(
            "run {} is over; its review was published as it was",
            state.id
        )));
    }
    store.write_close(&CloseFile {
        thread: thread.to_string(),
        status: status.to_string(),
        reason: reason.to_string(),
        source: source.clone(),
    })
}

/// Closes `run close` recorded that no driver has seen yet.
pub fn pending_closes(store: &Store) -> Result<Vec<ClosedThread>, Error> {
    let state = store.state()?;
    Ok(store
        .closes()?
        .into_iter()
        .filter(|(id, _)| !state.closed.iter().any(|closed| &closed.id == id))
        .map(|(id, file)| ClosedThread {
            id,
            thread: file.thread,
            status: file.status,
            reason: file.reason,
            source: file.source,
        })
        .collect())
}

/// `run status`: the state, the history and the failed checks. The open review threads come
/// from [`crate::open_threads`], which needs the review.
pub fn status(store: &Store) -> Result<StatusReport, Error> {
    let history = store.events()?;
    let run = store.state()?;
    let failed_checks = history
        .iter()
        .filter_map(|record| match &record.event {
            Event::ChecksEvaluated {
                stage,
                round,
                purpose: CheckPurpose::Checks,
                results,
            } => Some(results.iter().filter(|r| !r.passed).map(|r| FailedCheck {
                stage: stage.clone(),
                round: *round,
                check: r.check.clone(),
                detail: r.detail.clone(),
            })),
            _ => None,
        })
        .flatten()
        .collect();
    Ok(StatusReport {
        open: waiting(store, &run),
        run,
        failed_checks,
        history,
    })
}
