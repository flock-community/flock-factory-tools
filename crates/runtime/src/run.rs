//! What the command line calls besides driving: create a run, list what waits, answer, status.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use profile::Factory;

use crate::addons::accepted_addons;
use crate::again::{Rerun, own};
use crate::confine::Isolation;
use crate::documents::{Handout, documents_at};
use crate::error::Error;
use crate::event::{Event, Record};
use crate::findings::Findings;
use crate::git::{GitWorkspace, RefReview, files_at, git, head_commit};
use crate::machine::check_answer;
use crate::publish::{pull_request, result, stage_checks, title};
use crate::seam::{
    Clock, Processes, Publication, PublishRequest, Publisher, Review, SeamError, Workspace,
};
use crate::state::{AnswerSource, ClosedThread, FactoryRef, Item, RunState, Status, rebuild};
use crate::store::{AnswerFile, CloseFile, Store, exclusive};
use crate::tickets::unfit;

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
    /// The branch the product repository had checked out when the run started; `None` on a
    /// detached HEAD. The pull request goes there when the remote has it.
    pub started_from: Option<&'a str>,
    /// What the run keeps of its factory; `None` keeps nothing and loads from `factory_ref`.
    pub keep: Option<&'a Keep>,
    /// A stage of the blueprint the run enters at, as if a start edge had chosen it; `None`
    /// starts at `blueprint.start`. For the eval: no `run start` flag sets it.
    pub entry: Option<&'a str>,
    /// How its workers and checks are confined (DESIGN §8); `None` is `none`.
    pub isolation: Option<&'a Isolation>,
}

/// What a run copies into its own directory at creation, so that nothing it reads afterwards
/// can change under it (DESIGN §3): the operator may edit or re-sync the factory meanwhile.
#[derive(Debug, Clone, Default)]
pub struct Keep {
    /// The factory directory, copied whole but for `.git` into `factory/`.
    pub factory: PathBuf,
    /// A directory and paths relative to it, copied to the same paths under `synced/`.
    pub synced: Option<(PathBuf, Vec<String>)>,
    /// The accepted add-ons of the commit the run starts from, by path from the product
    /// repository's root, written to the same paths under `addons/`.
    pub addons: Vec<(String, Vec<u8>)>,
    /// What each worker is given of the product's documents at that commit, written to
    /// `documents.json`; empty without `x-documents`.
    pub documents: BTreeMap<String, Handout>,
}

/// Copies each of `paths`, relative to `from`, to the same path under `to`.
fn keep_files(from: &Path, paths: &[String], to: &Path) -> Result<(), Error> {
    for relative in paths {
        let target = to.join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(io_at(parent))?;
        }
        let source = from.join(relative);
        fs::copy(&source, &target).map_err(io_at(&source))?;
    }
    Ok(())
}

fn io_at(path: &Path) -> impl FnOnce(io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Io { path, source }
}

/// Copies the tree at `from` to `to`, following links, without git's own directory.
fn copy_tree(from: &Path, to: &Path) -> Result<(), Error> {
    fs::create_dir_all(to).map_err(io_at(to))?;
    for entry in fs::read_dir(from).map_err(io_at(from))? {
        let entry = entry.map_err(io_at(from))?;
        if entry.file_name() == ".git" {
            continue;
        }
        let source = entry.path();
        let target = to.join(entry.file_name());
        if fs::metadata(&source).map_err(io_at(&source))?.is_dir() {
            // A factory kept in the product repository's root holds the run's own directory.
            let inside = fs::canonicalize(&source)
                .and_then(|source| Ok(fs::canonicalize(to)?.starts_with(source)))
                .map_err(io_at(&source))?;
            if inside {
                continue;
            }
            copy_tree(&source, &target)?;
        } else {
            fs::copy(&source, &target).map_err(io_at(&source))?;
        }
    }
    Ok(())
}

fn keep(store: &Store, keep: &Keep) -> Result<(), Error> {
    copy_tree(&keep.factory, &store.factory_copy())?;
    if let Some((root, paths)) = &keep.synced {
        keep_files(root, paths, &store.synced_copy())?;
    }
    for (relative, bytes) in &keep.addons {
        let target = store.addons_copy().join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(io_at(parent))?;
        }
        fs::write(&target, bytes).map_err(io_at(&target))?;
    }
    if !keep.documents.is_empty() {
        store.write_documents(&keep.documents)?;
    }
    Ok(())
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
    /// `events.jsonl`; of a rerun only its [`own`].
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
/// with the same ticket key is unfinished, and for a ticket whose size is not that of the
/// factory's `x-tickets`. The branch, the worktree and the ORF ref are the caller's to make.
pub fn create(runs: &Path, new: &NewRun<'_>, clock: &dyn Clock) -> Result<Store, Error> {
    if let Some(entry) = new.entry
        && new.factory.blueprint.stage(entry).is_none()
    {
        return Err(Error::Refused(format!(
            "the run can't enter at `{entry}`: the blueprint has no such stage"
        )));
    }
    if let (Some(ticket), Some(tickets)) = (new.ticket, &new.factory.tickets)
        && let Some(why) = unfit(new.input, tickets)
    {
        return Err(Error::Refused(format!(
            "ticket {ticket}: {why}, then start again (x-tickets, profile §16)"
        )));
    }
    fs::create_dir_all(runs).map_err(io_at(runs))?;
    // Two `run start` for one ticket at the same moment must not both pass the check below.
    let _guard = exclusive(runs)?;
    if let Some(ticket) = new.ticket {
        for entry in fs::read_dir(runs).map_err(io_at(runs))? {
            let other = Store::open(entry.map_err(io_at(runs))?.path());
            // What isn't a run directory can't hold the ticket.
            let Ok(state) = other.state() else { continue };
            // A rerun delivers nothing, so it keeps no ticket either.
            if state.ticket.as_deref() == Some(ticket)
                && !state.status.finished()
                && state.again.is_none()
            {
                return Err(Error::TicketBusy {
                    ticket: ticket.to_string(),
                    run: state.id,
                });
            }
        }
    }
    lay_down(runs, new, Vec::new(), clock)
}

/// The run's directory with what it keeps, `run-created` and the events `after` it.
fn lay_down(
    runs: &Path,
    new: &NewRun<'_>,
    after: Vec<Record>,
    clock: &dyn Clock,
) -> Result<Store, Error> {
    // The id is a directory name, part of a git ref and of ORF event ids.
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if !new.id.starts_with(|c: char| c.is_ascii_alphanumeric()) || !new.id.chars().all(plain) {
        return Err(Error::InvalidId {
            id: new.id.to_string(),
        });
    }
    fs::create_dir_all(runs).map_err(io_at(runs))?;
    let dir = runs.join(new.id);
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(Error::RunExists {
                id: new.id.to_string(),
            });
        }
        Err(error) => return Err(io_at(&dir)(error)),
    }
    for sub in ["checks", "workers", "answers"] {
        fs::create_dir(dir.join(sub)).map_err(io_at(&dir))?;
    }
    let store = Store::open(dir);
    if let Some(wanted) = new.keep
        && let Err(error) = keep(&store, wanted)
    {
        // A run without its copy would load from the source as an old run does.
        let _ = fs::remove_dir_all(store.dir());
        return Err(error);
    }
    let mut records = vec![Record {
        at: clock.now(),
        review_lines: None,
        event: Event::RunCreated {
            id: new.id.to_string(),
            factory: FactoryRef {
                reference: new.factory_ref.to_string(),
                name: new.factory.name.clone(),
                version: new.factory.version.clone(),
                kept: new.keep.is_some(),
            },
            ticket: new.ticket.map(str::to_string),
            branch: new.branch.to_string(),
            started_from: new.started_from.map(str::to_string),
            input: new.input.to_string(),
            input_file: new.input_file.map(str::to_string),
            entry: new.entry.map(str::to_string),
            isolation: new.isolation.cloned().unwrap_or_default(),
        },
    }];
    records.extend(after);
    store.append(&records)?;
    store.write_state(&store.state()?)?;
    Ok(store)
}

/// The commit a run starts from: `at`, any name git resolves to a commit of `repo`, as its
/// full name; without `at`, the repository's HEAD.
pub fn start_commit(repo: &Path, at: Option<&str>) -> Result<String, Error> {
    let seam = |source| Error::Seam {
        seam: "workspace",
        source,
    };
    let Some(at) = at else {
        return head_commit(repo).map_err(seam);
    };
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{at}^{{commit}}"),
        ],
    )
    .map(|commit| commit.trim().to_string())
    .map_err(|_| Error::Refused(format!("`{at}` is not a commit of the product repository")))
}

/// Profile §9: the accepted add-ons of `factory`'s folder in `repo` at `commit`, or a refusal
/// that lists every break. None without `x-addons` or without the folder.
pub fn addons_at(
    repo: &Path,
    commit: &str,
    factory: &Factory,
) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let Some(root) = factory.addons.as_deref() else {
        return Ok(Vec::new());
    };
    let mut paths = vec![root];
    paths.extend(profile::CODEOWNERS);
    let files = files_at(repo, commit, &paths).map_err(|source| Error::Seam {
        seam: "workspace",
        source,
    })?;
    accepted_addons(factory, &files).map_err(|breaks| {
        let list: Vec<String> = breaks.iter().map(|b| format!("- {b}")).collect();
        Error::Refused(format!(
            "the add-on folder `{root}/` at {} breaks the rules of profile §9; fix and commit it, then start again (`factory doctor` lists the same):\n{}",
            &commit[..commit.len().min(12)],
            list.join("\n")
        ))
    })
}

/// [`create`], with the run's branch and worktree cut at `commit` of `repo` and, when the run
/// keeps its factory, the add-ons accepted and the documents at that commit kept with it:
/// whatever the working tree or HEAD hold, the run starts from that commit. A run without its
/// worktree can't be driven, so a failure leaves no run directory.
pub fn start(
    runs: &Path,
    new: &NewRun<'_>,
    repo: &Path,
    commit: &str,
    clock: &dyn Clock,
) -> Result<Store, Error> {
    let kept = kept_at(new, repo, commit, commit)?;
    let store = create(
        runs,
        &NewRun {
            keep: kept.as_ref(),
            ..*new
        },
        clock,
    )?;
    if let Err(source) = GitWorkspace::create_at(repo, new.branch, &store.worktree(), commit) {
        let _ = fs::remove_dir_all(store.dir());
        return Err(Error::Seam {
            seam: "workspace",
            source,
        });
    }
    Ok(store)
}

/// What the run keeps, with what the product gives its workers: the documents at `commit`, the
/// add-ons at `told`.
fn kept_at(new: &NewRun<'_>, repo: &Path, commit: &str, told: &str) -> Result<Option<Keep>, Error> {
    let Some(keep) = new.keep else {
        return Ok(None);
    };
    Ok(Some(Keep {
        addons: addons_at(repo, told, new.factory)?,
        documents: documents_at(repo, commit, new.factory, new.input)?,
        ..keep.clone()
    }))
}

/// [`start`] for a rerun: at the commit, with the events and the review that start of the other
/// run had. `prepare` gets the new worktree before the run is there to drive. Whatever fails
/// leaves nothing behind.
pub fn start_again(
    runs: &Path,
    new: &NewRun<'_>,
    repo: &Path,
    rerun: &Rerun,
    prepare: &dyn Fn(&Path) -> Result<(), SeamError>,
    clock: &dyn Clock,
) -> Result<Store, Error> {
    // The product's documents are its code's, so of then. Its add-ons are part of what a worker is
    // told, as the factory's own text is, so of now: a lesson can be tried before a run has it.
    let kept = kept_at(new, repo, &rerun.base, &start_commit(repo, None)?)?;
    let mut after = rerun.carried.clone();
    after.push(Record {
        at: clock.now(),
        review_lines: None,
        event: Event::Again(rerun.again.clone()),
    });
    let new = NewRun {
        keep: kept.as_ref(),
        ..*new
    };
    let store = lay_down(runs, &new, after, clock)?;
    let worktree = store.worktree();
    let made = GitWorkspace::create_at(repo, new.branch, &worktree, &rerun.again.head)
        .and_then(|_| prepare(&worktree))
        .and_then(|()| RefReview::new(repo, new.id)?.begin(&rerun.log));
    if let Err(source) = made {
        let _ = GitWorkspace::open(&worktree, new.branch).finish(true);
        let _ = fs::remove_dir_all(store.dir());
        return Err(Error::Seam {
            seam: "workspace",
            source,
        });
    }
    Ok(store)
}

/// A run as its files show it at one moment, for a reader beside the driver that writes them.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// `events.jsonl`, up to its last whole line; of a rerun only its [`own`].
    pub events: Vec<Record>,
    /// The state those events leave.
    pub run: RunState,
    /// What waits for a human.
    pub open: Vec<Item>,
}

/// Looks at a run. `None` for one that is just being created.
pub fn look(store: &Store) -> Result<Option<Look>, Error> {
    let events = store.whole_events()?;
    Ok(
        rebuild(events.iter().map(|record| &record.event)).map(|run| Look {
            open: waiting(store, &run),
            run,
            events: own(&events),
        }),
    )
}

/// `run questions`: the gates, questions and escalations that wait for an answer.
pub fn questions(store: &Store) -> Result<Vec<Item>, Error> {
    Ok(look(store)?.map_or_else(Vec::new, |look| look.open))
}

fn waiting(store: &Store, state: &RunState) -> Vec<Item> {
    // An escalation answered `stop` ends the run with a parallel stage's gate still open, and
    // what waited in the other run does not wait in its rerun.
    if state.status.finished() || state.again.is_some() {
        return Vec::new();
    }
    state
        .open_items()
        // Answered, though the driver hasn't seen the answer yet.
        .filter(|item| !store.has_answer(&item.id))
        .cloned()
        .collect()
}

/// `run answer`: writes `answers/<id>.json`, once. Refuses an id that isn't open, an item
/// that has its answer, an answer that is not one of a gate's `x-answers`, and any answer to a
/// run that is over; a question takes any text. The driver reads the file at its next quiet point. The source goes into the
/// record as given: nothing here can check it.
pub fn answer(
    store: &Store,
    id: &str,
    answer: &str,
    notes: Option<&str>,
    source: &AnswerSource,
) -> Result<(), Error> {
    let unknown = || Error::UnknownItem { id: id.to_string() };
    let state = look(store)?.ok_or_else(unknown)?.run;
    check_answer(&state, id, answer)?;
    if state.status.finished() {
        return Err(Error::Refused(format!(
            "run {} is over; nothing waits for {id}",
            state.id
        )));
    }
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

/// `run publish` (DESIGN §3 rule 11): calls the publisher again for a run that is done, with
/// its result as the pull request's body. The publisher does what the remote lacks; an event
/// is added only when that changed something or what is missing is no longer what was
/// recorded, and then `result.md` is written again to say so. `factory` is the run's; without it
/// the findings are not counted, which is no reason to publish nothing. Refused for a run that is not
/// done, and while its driver still has it.
pub fn publish(
    store: &Store,
    factory: Option<&Factory>,
    publisher: &dyn Publisher,
    review: &dyn Review,
    processes: &dyn Processes,
    clock: &dyn Clock,
) -> Result<Publication, Error> {
    // Before the lock: taking over the stale lock of a run that is not done would let a later
    // `drive` go on where only `resume` may.
    let state = store.state()?;
    if let Some(again) = &state.again {
        return Err(Error::Refused(again.not_continued(&state.id)));
    }
    if state.status != Status::Done {
        return Err(Error::Refused(format!(
            "run {} is not done; only a done run is published",
            state.id
        )));
    }
    let _lock = store.lock(processes, true)?;
    let mut state = store.state()?;
    if !state.published {
        return Err(Error::Refused(format!(
            "run {0} is done but its driver did not get to publishing it; `factory run drive {0}` does",
            state.id
        )));
    }
    let head = state.head.clone().unwrap_or_default();
    let base = state.base.clone().unwrap_or_else(|| head.clone());
    let body_file = store.dir().join("result.md");
    if head == base {
        return Ok(Publication {
            note: format!(
                "run {} changed nothing; there is nothing to publish",
                state.id
            ),
            result: Some(body_file),
            ..Publication::default()
        });
    }
    // The pull request's text is the result without what an earlier publication recorded.
    let review = review.read().map_err(|source| Error::Seam {
        seam: "review",
        source,
    })?;
    let found = factory.map(|factory| Findings::of(factory, &review));
    let (_, body) = pull_request(&state, &store.events()?, &review, found.as_ref());
    let request = PublishRequest {
        run: state.id.clone(),
        branch: state.branch.clone(),
        started_from: state.started_from.clone(),
        base,
        head,
        ticket: state.ticket.clone(),
        title: title(&state),
        body,
        body_file: body_file.clone(),
    };
    let mut publication = publisher.publish(&request).map_err(|source| Error::Seam {
        seam: "publisher",
        source,
    })?;
    publication.result = Some(body_file.clone());
    if publication.changed || publication.missing != state.unpublished {
        let record = Record {
            at: clock.now(),
            review_lines: None,
            event: Event::Published {
                publication: publication.clone(),
            },
        };
        let _guard = store.guard()?;
        store.append(std::slice::from_ref(&record))?;
        state.apply(&record.event);
        store.write_state(&state)?;
        store.write(
            &body_file,
            &result(&state, &store.events()?, &review, found.as_ref()),
        )?;
    }
    Ok(publication)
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
    let history = own(&store.events()?);
    let run = store.state()?;
    let failed_checks = stage_checks(&history)
        .flat_map(|ran| {
            let failed = ran.results.into_iter().filter(|result| !result.passed);
            failed.map(move |result| FailedCheck {
                stage: Some(ran.stage.to_string()),
                round: ran.round,
                check: result.check,
                detail: result.detail,
            })
        })
        .collect();
    Ok(StatusReport {
        open: waiting(store, &run),
        run,
        failed_checks,
        history,
    })
}
