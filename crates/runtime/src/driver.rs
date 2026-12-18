//! The driver: performs what the machine decides, through the seams, and writes every step to
//! the run directory before the next one.

use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;

use profile::{Check, Factory};
use serde_json::{Value, json};

use crate::error::Error;
use crate::event::{CheckResult, Record};
use crate::machine::{self, Choice, Decision, Exit, Fact, Launch, Started};
use crate::review;
use crate::seam::{
    Clock, CommandRequest, Commands, Ids, LaunchRequest, LaunchResult, Launcher, Processes,
    PublishRequest, Publisher, Purpose, Review, SeamError, Workspace,
};
use crate::state::{RunState, Status};
use crate::store::Store;

/// What a failed `run` check passes on (Open Factory Profile §2).
const TAIL_LINES: usize = 200;

/// Everything the driver does outside the run directory.
#[derive(Clone, Copy)]
pub struct Seams<'a> {
    /// Runs workers.
    pub launcher: &'a dyn Launcher,
    /// The run's worktree and branch.
    pub workspace: &'a dyn Workspace,
    /// The run's ORF log.
    pub review: &'a dyn Review,
    /// Runs `run` checks.
    pub commands: &'a dyn Commands,
    /// Called once when the run is done.
    pub publisher: &'a dyn Publisher,
    /// Time for events.
    pub clock: &'a dyn Clock,
    /// Session ids.
    pub ids: &'a dyn Ids,
    /// The process table, for the lock.
    pub processes: &'a dyn Processes,
}

/// Why the driver returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// The run is done and published.
    Done,
    /// The run failed.
    Failed,
    /// Gates or questions are open and no answer is there yet. Call again later.
    Waiting,
    /// A worker was interrupted. Nothing was committed; `resume` starts its stage again.
    Interrupted,
}

/// Called with every event once it is written.
type Observer<'a> = Box<dyn FnMut(&Record) + 'a>;

/// Drives one run.
pub struct Driver<'a> {
    factory: &'a Factory,
    store: Store,
    seams: Seams<'a>,
    state: RunState,
    observer: Option<Observer<'a>>,
}

fn seam(seam: &'static str) -> impl FnOnce(SeamError) -> Error {
    move |source| Error::Seam { seam, source }
}

impl<'a> Driver<'a> {
    /// A driver for the run in `store`, with what is on disk. Refused for another factory or
    /// factory version than the run was created with: its stages may not be the same.
    pub fn open(factory: &'a Factory, store: Store, seams: Seams<'a>) -> Result<Self, Error> {
        let state = store.state()?;
        let created = &state.factory;
        if created.name != factory.name || created.version != factory.version {
            return Err(Error::FactoryMismatch {
                run: format!("{} {}", created.name, created.version),
                given: format!("{} {}", factory.name, factory.version),
            });
        }
        Ok(Driver {
            factory,
            store,
            seams,
            state,
            observer: None,
        })
    }

    /// Calls `observer` with every event once it is in `events.jsonl`.
    pub fn observe(&mut self, observer: impl FnMut(&Record) + 'a) {
        self.observer = Some(Box::new(observer));
    }

    /// The run's state as this driver last wrote or read it.
    pub fn state(&self) -> &RunState {
        &self.state
    }

    /// Takes the lock, goes on until the run can't go on by itself, releases the lock.
    pub fn drive(&mut self) -> Result<Progress, Error> {
        self.run(false, &mut |_| false)
    }

    /// `drive` for a run whose driver is gone: takes over a stale lock, puts the worktree back
    /// at the last commit and starts the stages that were running again, in the same round.
    pub fn resume(&mut self) -> Result<Progress, Error> {
        self.run(true, &mut |_| false)
    }

    /// `drive` that keeps the lock while it waits: at every [`Progress::Waiting`] it calls
    /// `again`, which sleeps as long as it likes and says whether to look for answers again.
    pub fn drive_while(
        &mut self,
        again: &mut dyn FnMut(&RunState) -> bool,
    ) -> Result<Progress, Error> {
        self.run(false, again)
    }

    /// `resume` that keeps the lock while it waits, like [`Driver::drive_while`].
    pub fn resume_while(
        &mut self,
        again: &mut dyn FnMut(&RunState) -> bool,
    ) -> Result<Progress, Error> {
        self.run(true, again)
    }

    fn run(
        &mut self,
        resume: bool,
        again: &mut dyn FnMut(&RunState) -> bool,
    ) -> Result<Progress, Error> {
        let _lock = self.store.lock(self.seams.processes, resume)?;
        // Another driver may have moved the run since `open`.
        self.state = self.store.state()?;
        if self.store.snapshot().as_ref() != Some(&self.state) {
            self.store.write_state(&self.state)?;
        }
        if resume {
            self.stop_leftover_workers()?;
        }
        if resume && !self.state.status.finished() {
            // First the worktree, then the state: a failed restore leaves the run interrupted.
            self.seams.workspace.restore().map_err(seam("workspace"))?;
            self.fact(Fact::Resumed)?;
        }
        loop {
            match self.advance()? {
                Progress::Waiting if again(&self.state) => {}
                progress => return Ok(progress),
            }
        }
    }

    /// Ends the process group of every worker whose `pid` file is still there: its driver
    /// died before it. Only a process with the recorded start time is that worker.
    fn stop_leftover_workers(&self) -> Result<(), Error> {
        let processes = self.seams.processes;
        for (file, held) in self.store.worker_pids()? {
            if let Some(held) = held
                && processes
                    .start_time(held.pid)
                    .map_err(seam("process table"))?
                    == Some(held.started)
            {
                processes
                    .end_group(held.pid)
                    .map_err(seam("process table"))?;
            }
            std::fs::remove_file(&file).map_err(|source| Error::Io { path: file, source })?;
        }
        Ok(())
    }

    fn advance(&mut self) -> Result<Progress, Error> {
        let seams = self.seams;
        loop {
            self.ingest()?;
            match machine::decide(self.factory, &self.state) {
                Decision::Begin => {
                    let head = seams.workspace.head().map_err(seam("workspace"))?;
                    self.diff(&head, &head)?;
                    self.fact(Fact::Began { head })?;
                }
                Decision::Settle => {
                    // A machine that asks to go on and then does nothing would loop forever.
                    if self.fact(Fact::Settled)? == 0 {
                        return Err(Error::Refused(
                            "the run can't go on: the machine has no next step".into(),
                        ));
                    }
                }
                Decision::Launch(batch) => self.launch(&batch)?,
                Decision::Commit { message } => {
                    let head = seams.workspace.commit(&message);
                    let head = head.map_err(seam("workspace"))?;
                    if self.state.head.as_ref() != Some(&head) {
                        let base = self.state.base.clone().unwrap_or_else(|| head.clone());
                        self.diff(&base, &head)?;
                    }
                    self.fact(Fact::Committed { head })?;
                }
                Decision::Evaluate {
                    stage,
                    round,
                    checks,
                    ..
                } => {
                    let results = self.evaluate(&stage, round, &checks)?;
                    self.fact(Fact::Evaluated(results))?;
                }
                Decision::Choose(choice) => self.choose(choice)?,
                Decision::Wait => return Ok(Progress::Waiting),
                Decision::Interrupted => return Ok(Progress::Interrupted),
                Decision::Publish => {
                    let request = PublishRequest {
                        run: self.state.id.clone(),
                        branch: self.state.branch.clone(),
                        head: self.state.head.clone().unwrap_or_default(),
                        ticket: self.state.ticket.clone(),
                    };
                    seams
                        .publisher
                        .publish(&request)
                        .map_err(seam("publisher"))?;
                    self.fact(Fact::Published)?;
                }
                Decision::Finished(Status::Done) => return Ok(Progress::Done),
                Decision::Finished(_) => return Ok(Progress::Failed),
            }
        }
    }

    /// Hands a fact to the machine and writes what follows from it: first the events, then
    /// the snapshot. Returns how many events that were.
    fn fact(&mut self, fact: Fact) -> Result<usize, Error> {
        let events = machine::handle(self.factory, &self.state, fact)?;
        if events.is_empty() {
            return Ok(0);
        }
        let records: Vec<Record> = events
            .into_iter()
            .map(|event| Record {
                at: self.seams.clock.now(),
                event,
            })
            .collect();
        self.store.append(&records)?;
        for record in &records {
            self.state.apply(&record.event);
        }
        if let Some(observer) = self.observer.as_mut() {
            records.iter().for_each(observer);
        }
        self.store.write_state(&self.state)?;
        Ok(records.len())
    }

    /// Answers that `run answer` wrote since the last look, in the order their items opened.
    fn ingest(&mut self) -> Result<(), Error> {
        if self.state.status.finished() {
            return Ok(());
        }
        let open: Vec<String> = self.state.open_items().map(|i| i.id.clone()).collect();
        for id in open {
            if let Some(file) = self.store.read_answer(&id)? {
                self.fact(Fact::Answered {
                    id,
                    answer: file.answer,
                    notes: file.notes,
                })?;
            }
        }
        Ok(())
    }

    /// The review's `diff` event for this head, unless the log is already there: a driver
    /// that died after writing it must not write it twice.
    fn diff(&self, base: &str, head: &str) -> Result<(), Error> {
        let text = self.seams.review.read().map_err(seam("review"))?;
        let (events, _) = orf::parse_log(&text);
        let current = events.iter().rfind(|event| event["type"] == "diff");
        if current.is_some_and(|event| event["diff"]["head"] == head) {
            return Ok(());
        }
        let mut number = events.iter().filter(|e| e["type"] == "diff").count() + 1;
        let eid = loop {
            let eid = format!("{}:diff:{number}", self.state.id);
            if !events.iter().any(|event| event["eid"] == eid.as_str()) {
                break eid;
            }
            number += 1;
        };
        let mut diff = json!({ "base": base, "head": head, "run": self.state.id });
        if let Some(ticket) = &self.state.ticket {
            diff["ticket"] = json!(ticket);
        }
        let event = json!({
            "eid": eid,
            "type": "diff",
            "at": self.seams.clock.now(),
            "actor": {
                "name": "factory",
                "type": "agent",
                "role": "runtime",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "diff": diff,
        });
        self.seams.review.append(&event).map_err(seam("review"))
    }

    fn launch(&mut self, batch: &[Launch]) -> Result<(), Error> {
        let requests: Vec<LaunchRequest> = batch
            .iter()
            .map(|launch| LaunchRequest {
                purpose: Purpose::Stage,
                stage: Some(launch.stage.clone()),
                worker: launch.worker.clone(),
                round: launch.round,
                input: launch.input.clone(),
                dir: self.store.worker_dir(&launch.stage, launch.round),
                worktree: self.store.worktree(),
                session: match &launch.resume {
                    Some(resume) => resume.session.clone(),
                    None => self.seams.ids.session_id(),
                },
                resume: launch.resume.clone(),
            })
            .collect();
        for (launch, request) in batch.iter().zip(&requests) {
            let file = request.dir.join(numbered("input", launch.launch, "md"));
            self.store.write(&file, &request.input)?;
        }
        let started = batch
            .iter()
            .zip(&requests)
            .map(|(launch, request)| Started {
                stage: launch.stage.clone(),
                session: request.session.clone(),
            });
        self.fact(Fact::Launched(started.collect()))?;

        let mut exits = Vec::new();
        for (index, result) in run_all(self.seams.launcher, &requests) {
            let file = requests[index]
                .dir
                .join(numbered("result", batch[index].launch, "json"));
            self.store.write(&file, &pretty(&result))?;
            exits.push(Exit {
                stage: batch[index].stage.clone(),
                result,
            });
        }
        self.fact(Fact::Ended(exits))?;
        Ok(())
    }

    fn choose(&mut self, choice: Choice) -> Result<(), Error> {
        let dir = match &choice.stage {
            Some(stage) => self.store.worker_dir(stage, choice.round),
            None => self.store.dir().join("workers").join("start"),
        };
        let request = LaunchRequest {
            purpose: Purpose::Choice {
                eligible: choice.eligible,
                attempt: choice.attempt,
            },
            stage: choice.stage,
            worker: choice.worker,
            round: choice.round,
            input: choice.input,
            dir: dir.join(format!("choice-{}", choice.number)),
            worktree: self.store.worktree(),
            session: self.seams.ids.session_id(),
            resume: None,
        };
        self.store
            .write(&request.dir.join("input.md"), &request.input)?;
        self.fact(Fact::ChoiceStarted {
            session: request.session.clone(),
        })?;
        let result = self.seams.launcher.launch(&request);
        self.store
            .write(&request.dir.join("result.json"), &pretty(&result))?;
        self.fact(Fact::Chosen {
            session: request.session,
            result,
        })?;
        Ok(())
    }

    fn evaluate(
        &self,
        stage: &Option<String>,
        round: u64,
        checks: &[Check],
    ) -> Result<Vec<CheckResult>, Error> {
        // One reading of the review for all checks of a step: they judge the same commit.
        let mut view: Option<Result<Value, String>> = None;
        let mut results = Vec::new();
        for check in checks {
            let label = review::label(check);
            let (passed, detail) = match check {
                Check::Run { command, timeout } => {
                    let request = CommandRequest {
                        command: command.clone(),
                        timeout: *timeout,
                        worktree: self.store.worktree(),
                    };
                    let result = self.seams.commands.run(&request);
                    let result = result.map_err(seam("commands"))?;
                    self.store.log_check(stage, round, command, &result)?;
                    let tail = if result.passed {
                        String::new()
                    } else {
                        tail(&result.output)
                    };
                    (result.passed, tail)
                }
                orf_check => {
                    if view.is_none() {
                        let text = self.seams.review.read().map_err(seam("review"))?;
                        view = Some(review::view(&text));
                    }
                    match view.as_ref() {
                        Some(Ok(view)) => review::judge(orf_check, view),
                        Some(Err(invalid)) => (false, invalid.clone()),
                        None => (false, String::new()),
                    }
                }
            };
            results.push(CheckResult {
                check: label,
                passed,
                detail,
            });
        }
        Ok(results)
    }
}

/// `input.md`, then `input-2.md` for the round's second launch: nothing is overwritten.
fn numbered(name: &str, launch: u64, extension: &str) -> PathBuf {
    if launch <= 1 {
        PathBuf::from(format!("{name}.{extension}"))
    } else {
        PathBuf::from(format!("{name}-{launch}.{extension}"))
    }
}

fn pretty(result: &LaunchResult) -> String {
    format!("{:#}\n", json!(result))
}

fn tail(output: &str) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let from = lines.len().saturating_sub(TAIL_LINES);
    lines[from..]
        .iter()
        .map(|line| format!("{line}\n"))
        .collect()
}

/// Runs the batch's workers at the same time and returns their results in the order they
/// ended.
fn run_all(launcher: &dyn Launcher, requests: &[LaunchRequest]) -> Vec<(usize, LaunchResult)> {
    if let [only] = requests {
        return vec![(0, launcher.launch(only))];
    }
    let (sender, receiver) = mpsc::channel();
    thread::scope(|scope| {
        for (index, request) in requests.iter().enumerate() {
            let sender = sender.clone();
            scope.spawn(move || {
                let result = launcher.launch(request);
                let _ = sender.send((index, result));
            });
        }
    });
    drop(sender);
    receiver.into_iter().collect()
}
