//! The driver: performs what the machine decides, through the seams, and writes every step to
//! the run directory before the next one.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use profile::{Analyser, Catcher, Check, Factory};
use serde_json::{Value, json};

use crate::addons::{kept_addons, proposal_breaks};
use crate::analyse;
use crate::confine::IsolationKind;
use crate::conflict::has_markers;
use crate::egress::worker_networks;
use crate::error::Error;
use crate::event::{AnalyserRan, CheckResult, Event, Record};
use crate::findings::{self, Findings, findings};
use crate::input::{
    Change, findings_input, hunks_input, network_input, review_input, run_context,
    since_verdict_input, stage_ending,
};
use crate::machine::{self, Choice, Decision, Exit, Fact, Launch, Product, Started};
use crate::publish::{pull_request, result};
use crate::review;
use crate::seam::{
    Clock, CommandRequest, CommandResult, Commands, Ids, LaunchRequest, LaunchResult, Launcher,
    Processes, Publication, PublishRequest, Publisher, Purpose, Review, SeamError, Workspace,
    WriteRules,
};
use crate::state::{ClosedThread, DriveOptions, RunState, Status};
use crate::store::{LockFile, Store};
use crate::tickets::unfit;

/// An outbox request, written whole by `factory review append` in a confined worker.
pub const REQUEST: &str = ".request.json";
/// The driver's reply to one.
pub const REPLY: &str = ".reply.json";

/// How often the driver looks at its stop flag while workers run.
const STOP_POLL: Duration = Duration::from_millis(50);

/// What a failed `run` check passes on (Open Factory Profile §2).
const TAIL_LINES: usize = 200;
/// And at most this many characters, with no line longer than the second number: a worker pays
/// for every one, and a line can hold a whole minified file.
const TAIL_CHARS: usize = 16_000;
const LINE_CHARS: usize = 1_000;

/// Everything the driver does outside the run directory.
#[derive(Clone, Copy)]
pub struct Seams<'a> {
    /// Runs workers.
    pub launcher: &'a dyn Launcher,
    /// The run's worktree and branch.
    pub workspace: &'a dyn Workspace,
    /// The run's ORF log.
    pub review: &'a dyn Review,
    /// Runs `run` checks and analysers.
    pub commands: &'a dyn Commands,
    /// Called once when the run is done.
    pub publisher: &'a dyn Publisher,
    /// Time for events.
    pub clock: &'a dyn Clock,
    /// Session ids.
    pub ids: &'a dyn Ids,
    /// The process table, for the lock.
    pub processes: &'a dyn Processes,
    /// Which paths each worker may change, checked at every quiet point.
    pub write_rules: &'a dyn WriteRules,
}

/// Why the driver returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// The run is done and the publisher was called; the run's `published` event says what,
    /// if anything, is not on the remote.
    Done,
    /// The run failed.
    Failed,
    /// Gates or questions are open and no answer is there yet. Call again later.
    Waiting,
    /// A worker was interrupted, or the driver was asked to stop. Nothing of the interrupted
    /// batch was committed; `resume` starts its stages again.
    Interrupted,
}

/// Called with every event once it is written.
type Observer<'a> = Box<dyn FnMut(&Record) + 'a>;

/// Drives one run.
pub struct Driver<'a> {
    factory: &'a Factory,
    product: Product,
    store: Store,
    seams: Seams<'a>,
    state: RunState,
    observer: Option<Observer<'a>>,
    stop: Option<&'a AtomicBool>,
    options: Option<DriveOptions>,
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
        let addons = kept_addons(factory, &store.addons_copy())?;
        let documents = store.documents()?;
        // One path stands for every lesson the stage could propose: a write rule is a glob or
        // a prefix, so the stage's own place is the one a rule for lessons must cover.
        let proposers = match &factory.addons {
            Some(root) => factory
                .blueprint
                .stages
                .iter()
                .filter(|stage| !stage.classify)
                .filter(|stage| {
                    let lesson = format!("{root}/stages/{}/lesson-01-proposed.md", stage.name);
                    seams.write_rules.covers(&stage.worker, &lesson)
                })
                .map(|stage| stage.name.clone())
                .collect(),
            None => Default::default(),
        };
        Ok(Driver {
            factory,
            product: Product {
                addons,
                proposers,
                documents,
            },
            store,
            seams,
            state,
            observer: None,
            stop: None,
            options: None,
        })
    }

    /// Calls `observer` with every event once it is in `events.jsonl`.
    pub fn observe(&mut self, observer: impl FnMut(&Record) + 'a) {
        self.observer = Some(Box::new(observer));
    }

    /// Once `flag` is set, the driver ends its running workers' process trees, records their
    /// batch as interrupted and returns [`Progress::Interrupted`] at the next step. A signal
    /// handler sets it; tests set it themselves.
    pub fn stop_when(&mut self, flag: &'a AtomicBool) {
        self.stop = Some(flag);
    }

    /// Records what this drive was given in the run's events, once it has the lock.
    pub fn record_options(&mut self, options: DriveOptions) {
        self.options = Some(options);
    }

    fn stopped(&self) -> bool {
        self.stop.is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    /// The run's state as this driver last wrote or read it.
    pub fn state(&self) -> &RunState {
        &self.state
    }

    /// Takes the lock, goes on until the run can't go on by itself, releases the lock.
    pub fn drive(&mut self) -> Result<Progress, Error> {
        self.run(false, &mut |_| false)
    }

    /// `drive` for a run whose driver is gone: takes over a stale lock, puts the branch and the
    /// worktree back at the head the runtime recorded and starts the stages that were running
    /// again, in the same round.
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
        if resume && let Some(again) = &self.state.again {
            return Err(Error::Refused(again.not_continued(&self.state.id)));
        }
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
            // Back to the head the runtime recorded, not wherever a dead worker left HEAD.
            let workspace = self.seams.workspace;
            match &self.state.head {
                Some(head) => workspace.reset(head),
                None => workspace.restore(),
            }
            .map_err(seam("workspace"))?;
            self.fact(Fact::Resumed)?;
        }
        if self.state.conflicted
            && let (Some(base), Some(head)) = (&self.state.base, &self.state.head)
        {
            // The review goes on about the merge, also when no worker changes a file after it.
            self.diff(base, head)?;
        }
        if self.state.again.is_some() && !self.state.status.finished() {
            // The log begins with the other run's definitions; today's factory may have more.
            self.define_tags()?;
        }
        if let Some(options) = self.options.clone() {
            self.fact(Fact::Options { resume, options })?;
        }
        if let Some(program) = self.seams.launcher.program() {
            self.fact(Fact::Driving(program))?;
        }
        loop {
            match self.advance()? {
                Progress::Waiting if self.stopped() => return Ok(Progress::Interrupted),
                Progress::Waiting if again(&self.state) => {}
                progress => return Ok(progress),
            }
        }
    }

    /// Ends the process tree of every worker whose `pid` file is still there: its driver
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
                    .end_tree(held.pid)
                    .map_err(seam("process table"))?;
            }
            std::fs::remove_file(&file).map_err(|source| Error::Io { path: file, source })?;
        }
        Ok(())
    }

    fn advance(&mut self) -> Result<Progress, Error> {
        let seams = self.seams;
        loop {
            if self.stopped() {
                return Ok(Progress::Interrupted);
            }
            self.ingest()?;
            match machine::decide(self.factory, &self.state, &self.product) {
                Decision::Begin => {
                    let head = seams.workspace.head().map_err(seam("workspace"))?;
                    self.diff(&head, &head)?;
                    self.define_tags()?;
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
                Decision::Commit { message } => self.quiet_point(&message)?,
                Decision::CountFixed { .. } => {
                    let log = seams.review.read().map_err(seam("review"))?;
                    let found = findings(self.factory, &log);
                    let fixed = found.iter().filter(|finding| finding.fixed()).count();
                    self.fact(Fact::Counted(fixed as u64))?;
                }
                Decision::Analyse {
                    stage,
                    round,
                    analysers,
                } => {
                    // The start begins here: what the analysers write is part of it.
                    let lines = self.review_lines()?;
                    let Some(ran) = self.analyse(&stage, round, &analysers)? else {
                        return Ok(Progress::Interrupted);
                    };
                    self.fact_from(Fact::Analysed(ran), Some(lines))?;
                }
                Decision::Evaluate {
                    stage,
                    round,
                    checks,
                    ..
                } => {
                    let Some(results) = self.evaluate(&stage, round, &checks)? else {
                        return Ok(Progress::Interrupted);
                    };
                    self.fact(Fact::Evaluated(results))?;
                }
                Decision::Choose(choice) => self.choose(choice)?,
                Decision::Wait => return Ok(Progress::Waiting),
                Decision::Interrupted => return Ok(Progress::Interrupted),
                Decision::Publish if self.state.again.is_some() => self.leave()?,
                Decision::Publish => {
                    let review = seams.review.read().map_err(seam("review"))?;
                    let request = self.publish_request()?;
                    let mut publication = seams
                        .publisher
                        .publish(&request)
                        .map_err(seam("publisher"))?;
                    // DESIGN §3 rule 11: the branch holds the work, so the worktree goes; a
                    // branch with nothing beyond the base holds nothing and goes too, with the
                    // review of nothing. The work
                    // is published by now, so a failure here is told, not fatal.
                    let empty = request.head == request.base;
                    let finished = seams.workspace.finish(empty).and_then(|()| {
                        if empty {
                            seams.review.discard()
                        } else {
                            Ok(())
                        }
                    });
                    match finished {
                        Ok(()) if empty => publication.note.push_str(
                            "; the worktree, the empty branch and its review ref were removed",
                        ),
                        Ok(()) => publication.note.push_str("; the worktree was removed"),
                        Err(error) if empty => publication.note.push_str(&format!(
                            "; the worktree, the empty branch or its review ref could not be removed: {error}"
                        )),
                        Err(error) => publication
                            .note
                            .push_str(&format!("; the worktree could not be removed: {error}")),
                    }
                    publication.result = Some(request.body_file.clone());
                    self.fact(Fact::Published(publication))?;
                    self.write_result_with(&review)?;
                }
                Decision::Finished(Status::Done) => return Ok(Progress::Done),
                Decision::Finished(_) => {
                    // DESIGN §3 rule 11: a failed run has its result too; its worktree stays
                    // and nothing is pushed.
                    self.write_result()?;
                    return Ok(Progress::Failed);
                }
            }
        }
    }

    /// The end of a rerun whose step passed: nothing is published and its review stays, to be
    /// read next to the other run's.
    fn leave(&mut self) -> Result<(), Error> {
        let (_, _, body_file) = self.write_result()?;
        let started = self.state.again.as_ref().map(|again| &again.head);
        let empty = self.state.head.as_ref() == started;
        let mut note = match self.seams.workspace.finish(empty) {
            Ok(()) => "a rerun publishes nothing; its worktree was removed".to_string(),
            Err(error) => {
                format!("a rerun publishes nothing; its worktree could not be removed: {error}")
            }
        };
        if !empty {
            note.push_str(&format!("; its commits are on {}", self.state.branch));
        }
        self.fact(Fact::Published(Publication {
            note,
            result: Some(body_file),
            ..Publication::default()
        }))?;
        self.write_result()?;
        Ok(())
    }

    /// How many lines the review log has now.
    fn review_lines(&self) -> Result<usize, Error> {
        let log = self.seams.review.read().map_err(seam("review"))?;
        Ok(log.lines().count())
    }

    /// DESIGN §4: before the commit, the head must be where the runtime left it and every
    /// changed path covered by a write rule of a stage that ended here. Deny rules inside a
    /// shell are best effort; this check is not. A stage with `x-classify` changes no file,
    /// whatever its worker may write in another stage (profile §14).
    fn quiet_point(&mut self, message: &str) -> Result<(), Error> {
        let workspace = self.seams.workspace;
        let recorded = self.state.head.clone().unwrap_or_default();
        let found = workspace.head().map_err(seam("workspace"))?;
        if found != recorded {
            workspace.reset(&recorded).map_err(seam("workspace"))?;
            self.fact(Fact::Rejected {
                moved: Some(found),
                paths: Vec::new(),
                addons: Vec::new(),
            })?;
            return Ok(());
        }
        let workers = machine::ended_workers(self.factory, &self.state);
        let rules = self.seams.write_rules;
        let changes = workspace.changes().map_err(seam("workspace"))?;
        // Who solves a conflict may change what conflicts, whoever wrote it.
        let solves = |stage: &str, path: &String| {
            let conflict = self.state.solving(stage);
            conflict.is_some_and(|conflict| conflict.paths.contains(path))
        };
        let uncovered: Vec<String> = changes
            .iter()
            .filter(|path| {
                !workers.iter().any(|(stage, worker)| {
                    !self.classifies(stage) && (rules.covers(worker, path) || solves(stage, path))
                })
            })
            .cloned()
            .collect();
        let addons = proposal_breaks(self.factory, &self.state, &changes, workspace)
            .map_err(seam("workspace"))?;
        if !uncovered.is_empty() || !addons.is_empty() {
            workspace.restore().map_err(seam("workspace"))?;
            self.fact(Fact::Rejected {
                moved: None,
                paths: uncovered,
                addons,
            })?;
            return Ok(());
        }
        let head = workspace.commit(message).map_err(seam("workspace"))?;
        if self.state.head.as_ref() != Some(&head) {
            let base = self.state.base.clone().unwrap_or_else(|| head.clone());
            self.diff(&base, &head)?;
        }
        self.fact(Fact::Committed { head })?;
        Ok(())
    }

    /// The run's result, from its events and its review: `result.md`, written before the
    /// publisher sees it, which is also the pull request's body.
    fn publish_request(&self) -> Result<PublishRequest, Error> {
        let (title, body, body_file) = self.write_result()?;
        let head = self.state.head.clone().unwrap_or_default();
        Ok(PublishRequest {
            run: self.state.id.clone(),
            branch: self.state.branch.clone(),
            started_from: self.state.started_from.clone(),
            base: self.state.base.clone().unwrap_or_else(|| head.clone()),
            head,
            ticket: self.state.ticket.clone(),
            title,
            body,
            body_file,
        })
    }

    /// Writes `result.md` from the run's events and its review; returns the pull request's
    /// title, the body and the file. Before the run is published the two texts are the same;
    /// after, `result.md` also says what was published.
    fn write_result(&self) -> Result<(String, String, PathBuf), Error> {
        let review = self.seams.review.read().map_err(seam("review"))?;
        self.write_result_with(&review)
    }

    /// [`Driver::write_result`] with the review as it was read before: a run that changed
    /// nothing has lost its review ref by the time its publication is recorded.
    fn write_result_with(&self, review: &str) -> Result<(String, String, PathBuf), Error> {
        let records = self.store.events()?;
        let found = Findings::of(self.factory, review);
        let (title, body) = pull_request(&self.state, &records, review, Some(&found));
        let body_file = self.store.dir().join("result.md");
        self.store.write(
            &body_file,
            &result(&self.state, &records, review, Some(&found)),
        )?;
        Ok((title, body, body_file))
    }

    /// Hands a fact to the machine and writes what follows from it: first the events, then
    /// the snapshot. Returns how many events that were.
    fn fact(&mut self, fact: Fact) -> Result<usize, Error> {
        self.fact_from(fact, None)
    }

    /// [`Driver::fact`] for a start that began when the review log had `lines` lines; without
    /// them it begins with these events.
    fn fact_from(&mut self, fact: Fact, lines: Option<usize>) -> Result<usize, Error> {
        let events = machine::handle(self.factory, &self.state, &self.product, fact)?;
        if events.is_empty() {
            return Ok(0);
        }
        let lines = match lines {
            None if events.iter().any(|event| event.begins().is_some()) => {
                Some(self.review_lines()?)
            }
            lines => lines,
        };
        let records: Vec<Record> = events
            .into_iter()
            .map(|event| Record {
                at: self.seams.clock.now(),
                review_lines: event.begins().and(lines),
                event,
            })
            .collect();
        {
            let _guard = self.store.guard()?;
            self.store.append(&records)?;
            for record in &records {
                self.state.apply(&record.event);
            }
            self.store.write_state(&self.state)?;
        }
        if let Some(observer) = self.observer.as_mut() {
            records.iter().for_each(observer);
        }
        Ok(records.len())
    }

    /// Threads `run close` closed and answers `run answer` wrote since the last look; the
    /// answers in the order their items opened. A close recorded just before the step that
    /// ended the run is still taken, until the result is published.
    fn ingest(&mut self) -> Result<(), Error> {
        if self.state.published {
            return Ok(());
        }
        // Before the answers: a stage an answer starts must see the threads closed with it.
        for (id, file) in self.store.closes()? {
            if self.state.closed.iter().any(|closed| closed.id == id) {
                continue;
            }
            self.fact(Fact::Closed(ClosedThread {
                id,
                thread: file.thread,
                status: file.status,
                reason: file.reason,
                source: file.source,
            }))?;
        }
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
                    source: file.source,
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
            "actor": runtime_actor(),
            "diff": diff,
        });
        self.seams.review.append(&event).map_err(seam("review"))
    }

    /// Open Factory Profile §5: the factory's tag definitions, before any worker starts, those of
    /// the core tags only its analysers use, and the runtime's own `catcher/*` for a factory with a
    /// stage that uses them (§14). What
    /// the log defines stays as it is, so a driver that died halfway writes only the rest, and a
    /// rerun what is new in its factory: ORF lets no tag change its meaning.
    fn define_tags(&self) -> Result<(), Error> {
        let defined_by = format!("{}@{}", self.factory.name, self.factory.version);
        let mut definitions: Vec<Value> = self
            .factory
            .tags
            .iter()
            .map(|tag| {
                let mut definition = tag.raw.clone();
                definition["defined_by"] = json!(defined_by);
                definition
            })
            .collect();
        // An analyser may write a core tag the factory says nothing about: whoever first uses a tag
        // defines it, or a reader of the log warns.
        let mut core: Vec<&String> = self
            .factory
            .analysers
            .iter()
            .flat_map(|analyser| &analyser.tags)
            .filter(|id| {
                !self
                    .factory
                    .tags
                    .iter()
                    .any(|tag| tag.raw["id"] == id.as_str())
            })
            .collect();
        core.sort();
        core.dedup();
        definitions.extend(core.into_iter().filter_map(|id| {
            let meaning = orf::core_tag_meaning(id)?;
            Some(json!({ "id": id, "description": meaning }))
        }));
        if self.factory.blueprint.stages.iter().any(|s| s.classify) {
            definitions.extend(
                Catcher::ALL.map(|c| json!({ "id": c.tag(), "description": findings::meaning(c) })),
            );
        }
        if definitions.is_empty() {
            return Ok(());
        }
        let text = self.seams.review.read().map_err(seam("review"))?;
        let (events, _) = orf::parse_log(&text);
        for definition in definitions {
            let id = definition["id"].as_str().unwrap_or_default();
            let defines = |event: &Value| event["type"] == "define_tag" && event["tag"]["id"] == id;
            if events.iter().any(defines) {
                continue;
            }
            // An eid has no `/`, and a tag id no `:`.
            let eid = format!("{}:tag:{}", self.state.id, id.replace('/', ":"));
            let event = json!({
                "eid": eid,
                "type": "define_tag",
                "at": self.seams.clock.now(),
                "actor": runtime_actor(),
                "tag": definition,
            });
            self.seams.review.append(&event).map_err(seam("review"))?;
        }
        Ok(())
    }

    /// What every worker's input ends with: the review as it stands.
    fn review_input(&self) -> Result<String, Error> {
        let log = self.seams.review.read().map_err(seam("review"))?;
        Ok(review_input(&log))
    }

    fn launch(&mut self, batch: &[Launch]) -> Result<(), Error> {
        let log = self.seams.review.read().map_err(seam("review"))?;
        let review = review_input(&log);
        let view = review::view(&log).ok();
        let fixed = if batch.iter().any(|launch| self.classifies(&launch.stage)) {
            self.fixed_input(&log)?
        } else {
            String::new()
        };
        // The log only grows, so what a worker appends during this start comes after this line.
        let mark = log.lines().count();
        let launcher = self.seams.launcher;
        let confined = self.state.isolation.kind != IsolationKind::None;
        // Unconfined, the policy closes nothing, and a worker told otherwise would not look.
        let networks = if confined {
            worker_networks(self.factory)
        } else {
            BTreeMap::new()
        };
        let requests: Vec<LaunchRequest> = batch
            .iter()
            .map(|launch| {
                let stage = self.factory.blueprint.stage(&launch.stage);
                let shell = launcher.shell(&launch.worker);
                let ending = stage.map_or(String::new(), |stage| {
                    let tickets = self.factory.tickets.as_ref();
                    let mut ending =
                        stage_ending(stage, tickets, launch.round, launch.launch, shell);
                    if let Some(hosts) = networks.get(&launch.worker) {
                        ending.push_str(&network_input(hosts));
                    }
                    ending
                });
                // One batch runs in one worktree at once.
                let alongside: Vec<String> = batch
                    .iter()
                    .filter(|other| other.stage != launch.stage)
                    .map(|other| other.stage.clone())
                    .collect();
                let context = run_context(&self.state, shell, &alongside);
                let mut extras = stage.map_or(String::new(), |stage| {
                    self.stage_extras(stage, view.as_ref())
                });
                if self.classifies(&launch.stage) {
                    extras.push_str(&fixed);
                }
                LaunchRequest {
                    purpose: Purpose::Stage,
                    stage: Some(launch.stage.clone()),
                    worker: launch.worker.clone(),
                    round: launch.round,
                    input: format!("{}{context}{review}{extras}{ending}", launch.input),
                    dir: self.store.worker_dir(&launch.stage, launch.round),
                    worktree: self.store.worktree(),
                    session: match &launch.resume {
                        Some(resume) => resume.session.clone(),
                        None => self.seams.ids.session_id(),
                    },
                    resume: launch.resume.clone(),
                    questions: stage.is_some_and(|stage| stage.questions),
                    solves: self
                        .state
                        .solving(&launch.stage)
                        .map_or_else(Vec::new, |conflict| conflict.paths.clone()),
                    outbox: confined.then(|| {
                        self.store.dir().join("outbox").join(format!(
                            "{}-{}-{}",
                            launch.stage, launch.round, launch.launch
                        ))
                    }),
                }
            })
            .collect();
        for (launch, request) in batch.iter().zip(&requests) {
            let file = request.dir.join(numbered("input", launch.launch, "md"));
            self.store.write(&file, &request.input)?;
            if let Some(outbox) = &request.outbox {
                // What an earlier, interrupted start of the same name left is not this one's.
                let _ = fs::remove_dir_all(outbox);
                fs::create_dir_all(outbox).map_err(|source| Error::Io {
                    path: outbox.clone(),
                    source,
                })?;
            }
        }
        let started = batch
            .iter()
            .zip(&requests)
            .map(|(launch, request)| Started {
                stage: launch.stage.clone(),
                session: request.session.clone(),
            });
        self.fact_from(Fact::Launched(started.collect()), Some(mark))?;

        let mut exits = Vec::new();
        let (results, stopped) = self.run_all(&requests);
        let read_after = batch
            .iter()
            .any(|launch| self.reviews(&launch.stage) || self.classifies(&launch.stage));
        let after = if read_after && !stopped {
            Some(self.seams.review.read().map_err(seam("review"))?)
        } else {
            None
        };
        for (index, result) in results {
            let file = requests[index]
                .dir
                .join(numbered("result", batch[index].launch, "json"));
            self.store.write(&file, &pretty(&result))?;
            let launch = &batch[index];
            let review = after
                .as_deref()
                .filter(|_| self.reviews(&launch.stage))
                .map(|log| review::left_by(log, mark, &launch.worker));
            let unclassified = after
                .as_deref()
                .zip(self.factory.blueprint.stage(&launch.stage))
                .filter(|(_, stage)| stage.classify)
                .and_then(|(log, stage)| {
                    findings::unclassified(stage, &findings(self.factory, log))
                });
            let unsolved = self.unsolved(&launch.stage)?;
            exits.push(Exit {
                stage: launch.stage.clone(),
                result,
                review,
                unclassified,
                unsolved,
            });
        }
        self.fact(if stopped {
            Fact::Stopped(exits)
        } else {
            Fact::Ended(exits)
        })?;
        Ok(())
    }

    /// Where the stage that solves a conflict left both sides of it.
    fn unsolved(&self, stage: &str) -> Result<Option<String>, Error> {
        let Some(conflict) = self.state.solving(stage) else {
            return Ok(None);
        };
        let mut left = Vec::new();
        for path in &conflict.paths {
            let files = self.seams.workspace.files(path);
            let files = files.map_err(seam("workspace"))?;
            if files.iter().any(|(_, text)| has_markers(text)) {
                left.push(format!("`{path}`"));
            }
        }
        Ok((!left.is_empty()).then(|| {
            format!(
                "conflict markers (`<<<<<<<`, `>>>>>>>`) are still in {}",
                left.join(", ")
            )
        }))
    }

    /// The run's diff, base to the head the runtime recorded, parsed. Without a commit beyond
    /// the base it has no files.
    fn run_diff(&self) -> Result<orf::UnifiedDiff, String> {
        let (Some(base), Some(head)) = (&self.state.base, &self.state.head) else {
            return Ok(orf::UnifiedDiff::default());
        };
        if base == head {
            return Ok(orf::UnifiedDiff::default());
        }
        let text = self
            .seams
            .workspace
            .diff(base, head)
            .map_err(|error| error.to_string())?;
        orf::parse_unified_diff(&text)
    }

    /// What a stage's input gets besides the context every worker gets: the hunks of the
    /// change for a stage that must grade every one, and for a reviewing stage whose worker
    /// gave a verdict before what changed since.
    fn stage_extras(&self, stage: &profile::Stage, view: Option<&Value>) -> String {
        let mut text = String::new();
        let grades_hunks = stage
            .check
            .iter()
            .flat_map(|check| &check.checks)
            .any(|check| matches!(check, Check::EveryHunk { .. }));
        if grades_hunks {
            let base = self.state.base.as_deref().unwrap_or_default();
            text.push_str(&hunks_input(base, self.run_diff()));
        }
        if stage.review
            && let Some(view) = view
            && let Some(head) = &self.state.head
        {
            let last = view["reviews"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|review| review["author"]["name"] == stage.worker.as_str())
                .filter_map(|review| review["head"].as_str())
                .next_back();
            if let Some(old) = last {
                let changed = if old == head {
                    Ok(Vec::new())
                } else {
                    self.seams
                        .workspace
                        .changed_files(old, head)
                        .map_err(|error| error.to_string())
                };
                text.push_str(&since_verdict_input(old, head, changed));
            }
        }
        text
    }

    /// Profile §14: every fixed finding whole, and the change that fixed each.
    fn fixed_input(&self, log: &str) -> Result<String, Error> {
        let commits: Vec<_> = self
            .store
            .events()?
            .into_iter()
            .filter_map(|record| match record.event {
                Event::Committed { head, .. } => Some((orf::instant(&record.at)?, head)),
                _ => None,
            })
            .collect();
        let mut changes: Vec<Change> = Vec::new();
        let mut shown = Vec::new();
        for finding in findings(self.factory, log)
            .into_iter()
            .filter(|f| f.fixed())
        {
            let (from, to) = (
                finding.raised.clone(),
                finding.resolved_at(&commits).to_string(),
            );
            if !changes.iter().any(|c| c.from == from && c.to == to) {
                let diff = if from == to {
                    Ok(String::new())
                } else {
                    self.seams
                        .workspace
                        .diff(&from, &to)
                        .map_err(|error| error.to_string())
                };
                changes.push(Change {
                    from: from.clone(),
                    to: to.clone(),
                    diff,
                });
            }
            let change = changes
                .iter()
                .position(|c| c.from == from && c.to == to)
                .unwrap_or_default();
            shown.push((finding, change));
        }
        Ok(findings_input(&shown, &changes))
    }

    /// Whether the stage has `x-classify`.
    fn classifies(&self, stage: &str) -> bool {
        self.factory
            .blueprint
            .stage(stage)
            .is_some_and(|stage| stage.classify)
    }

    /// Whether the stage has `x-review`.
    fn reviews(&self, stage: &str) -> bool {
        self.factory
            .blueprint
            .stage(stage)
            .is_some_and(|stage| stage.review)
    }

    fn choose(&mut self, choice: Choice) -> Result<(), Error> {
        let dir = match &choice.stage {
            Some(stage) => self.store.worker_dir(stage, choice.round),
            None => self.store.dir().join("workers").join("start"),
        };
        let shell = self.seams.launcher.shell(&choice.worker);
        let request = LaunchRequest {
            purpose: Purpose::Choice {
                eligible: choice.eligible,
                attempt: choice.attempt,
            },
            stage: choice.stage,
            worker: choice.worker,
            round: choice.round,
            input: format!(
                "{}{}{}",
                choice.input,
                run_context(&self.state, shell, &[]),
                self.review_input()?
            ),
            dir: dir.join(format!("choice-{}", choice.number)),
            worktree: self.store.worktree(),
            session: self.seams.ids.session_id(),
            resume: None,
            questions: false,
            solves: Vec::new(),
            outbox: None,
        };
        self.store
            .write(&request.dir.join("input.md"), &request.input)?;
        self.fact(Fact::ChoiceStarted {
            session: request.session.clone(),
        })?;
        let (mut results, stopped) = self.run_all(std::slice::from_ref(&request));
        let Some((_, result)) = results.pop() else {
            return Err(Error::Refused(
                "the foreman's launch returned nothing".into(),
            ));
        };
        self.store
            .write(&request.dir.join("result.json"), &pretty(&result))?;
        let session = request.session;
        self.fact(if stopped {
            Fact::ChoiceStopped { session, result }
        } else {
            Fact::Chosen { session, result }
        })?;
        Ok(())
    }

    /// Runs a check's or an analyser's command and keeps its output. One that was ended, or that
    /// failed while the driver was asked to stop, is interrupted: it judged nothing, so nothing
    /// is recorded and the next drive runs it again.
    fn command(
        &self,
        stage: &Option<String>,
        round: u64,
        request: &CommandRequest,
    ) -> Result<CommandResult, Error> {
        let mut result = self.seams.commands.run(request).map_err(seam("commands"))?;
        result.interrupted |= !result.passed && self.stopped();
        self.store
            .log_check(stage, round, &request.command, &result)?;
        Ok(result)
    }

    /// The results of `checks`, or `None` when one was interrupted.
    fn evaluate(
        &self,
        stage: &Option<String>,
        round: u64,
        checks: &[Check],
    ) -> Result<Option<Vec<CheckResult>>, Error> {
        let worker = stage
            .as_deref()
            .and_then(|name| self.factory.blueprint.stage(name))
            .map(|stage| stage.worker.as_str());
        let writer = |tag: &str| self.factory.declared_by(tag).map(|a| a.id.as_str());
        // One reading of the review and of the diff for all checks of a step: they judge the
        // same commit.
        let mut view: Option<Result<Value, String>> = None;
        let mut diff: Option<Result<orf::UnifiedDiff, String>> = None;
        let mut results = Vec::new();
        for check in checks {
            let label = review::label(check);
            let began = Instant::now();
            let (passed, detail) = match check {
                Check::Run { command, timeout } => {
                    let request = CommandRequest {
                        command: command.clone(),
                        timeout: *timeout,
                        worktree: self.store.worktree(),
                        ..CommandRequest::default()
                    };
                    let result = self.command(stage, round, &request)?;
                    if result.interrupted {
                        return Ok(None);
                    }
                    let tail = if result.passed {
                        String::new()
                    } else {
                        tail(&result.output)
                    };
                    (result.passed, tail)
                }
                Check::TicketsSized => {
                    self.tickets_sized(diff.get_or_insert_with(|| self.run_diff()))?
                }
                orf_check => {
                    if view.is_none() {
                        let text = self.seams.review.read().map_err(seam("review"))?;
                        view = Some(review::view(&text));
                    }
                    if diff.is_none() && matches!(orf_check, Check::EveryHunk { .. }) {
                        diff = Some(self.run_diff());
                    }
                    match (orf_check, view.as_ref(), diff.as_ref()) {
                        (Check::EveryHunk { id }, Some(Ok(view)), Some(Ok(diff))) => {
                            review::every_hunk(id, view, diff, writer(id))
                        }
                        (Check::EveryHunk { .. }, Some(Ok(_)), Some(Err(why))) => {
                            (false, format!("the run's diff can't be read: {why}"))
                        }
                        (Check::HasTag { id }, Some(Ok(view)), _) => {
                            review::judge(orf_check, view, worker, writer(id))
                        }
                        (_, Some(Ok(view)), _) => review::judge(orf_check, view, worker, None),
                        (_, Some(Err(invalid)), _) => (false, invalid.clone()),
                        _ => (false, String::new()),
                    }
                }
            };
            results.push(CheckResult {
                check: label,
                passed,
                detail,
                millis: Some(millis_since(began)),
            });
        }
        Ok(Some(results))
    }

    /// Profile §16: every ticket file of the run's diff, with what is wrong with its size.
    fn tickets_sized(
        &self,
        diff: &Result<orf::UnifiedDiff, String>,
    ) -> Result<(bool, String), Error> {
        let Some(tickets) = &self.factory.tickets else {
            return Ok((false, "the factory has no x-tickets".into()));
        };
        let diff = match diff {
            Ok(diff) => diff,
            Err(why) => return Ok((false, format!("the run's diff can't be read: {why}"))),
        };
        // A deleted file has no new path.
        let paths: Vec<&str> = diff
            .files
            .iter()
            .filter_map(|file| file.new_path.as_deref())
            .filter(|path| profile::matches(&tickets.files, path))
            .collect();
        if paths.is_empty() {
            return Ok((
                false,
                format!(
                    "the run added or changed no file `{}`: write the ticket there",
                    tickets.files
                ),
            ));
        }
        let mut wrong = Vec::new();
        for path in paths {
            let files = self.seams.workspace.files(path);
            let mut files = files.map_err(seam("workspace"))?.into_iter();
            // One that can't be found, such as a link to nowhere, has no example: it must not pass.
            let ticket = files.find(|(found, _)| found == path);
            let text = ticket.map(|(_, bytes)| bytes).unwrap_or_default();
            if let Some(why) = unfit(&String::from_utf8_lossy(&text), tickets) {
                wrong.push(format!("{path}: {why}"));
            }
        }
        Ok((wrong.is_empty(), wrong.join("\n")))
    }

    /// Profile §13: runs the analysers on every hunk of the run's diff and writes what they
    /// find to the review as their own. Every one is run, also after one failed, so the stage
    /// that handles the failure gets all that is wrong at once. `None` when one was interrupted:
    /// what the others wrote is found in the log when they are due again.
    fn analyse(
        &self,
        stage: &str,
        round: u64,
        analysers: &[String],
    ) -> Result<Option<Vec<AnalyserRan>>, Error> {
        let head = self.state.head.clone().unwrap_or_default();
        let diff = self.run_diff();
        let mut results = Vec::new();
        for id in analysers {
            let mut ran = AnalyserRan {
                analyser: id.clone(),
                passed: false,
                already: false,
                hunks: 0,
                detail: String::new(),
                millis: None,
            };
            let log = self.seams.review.read().map_err(seam("review"))?;
            match (self.factory.analyser(id), &diff) {
                (None, _) => ran.detail = format!("`{id}` is not declared in x-analysers"),
                (Some(analyser), _) if analyse::wrote(&log, self.factory, analyser, &head) => {
                    ran.passed = true;
                    ran.already = true;
                }
                (_, Err(why)) => ran.detail = format!("the run's diff can't be read: {why}"),
                (Some(analyser), Ok(diff)) => {
                    let began = Instant::now();
                    let found = self.run_analyser(analyser, (stage, round), (&head, diff), &log);
                    let Some(found) = found? else {
                        return Ok(None);
                    };
                    match found {
                        Ok(hunks) => {
                            ran.passed = true;
                            ran.hunks = hunks;
                        }
                        Err(why) => ran.detail = why,
                    }
                    ran.millis = Some(millis_since(began));
                }
            }
            results.push(ran);
        }
        Ok(Some(results))
    }

    /// One analyser: how many hunks it tagged, or why it failed. `None` when it was interrupted.
    fn run_analyser(
        &self,
        analyser: &Analyser,
        (stage, round): (&str, u64),
        (head, diff): (&str, &orf::UnifiedDiff),
        log: &str,
    ) -> Result<Option<Result<usize, String>>, Error> {
        let base = self.state.base.as_deref().unwrap_or(head);
        let request = CommandRequest {
            command: analyser.run.clone(),
            timeout: analyser.timeout,
            worktree: self.store.worktree(),
            input: Some(analyse::input(base, head, diff).to_string()),
            ..CommandRequest::default()
        };
        let result = self.command(&Some(stage.to_string()), round, &request)?;
        if result.interrupted {
            return Ok(None);
        }
        let command = format!("Its command is `{}`.", analyser.run);
        if !result.passed {
            let printed = tail(&result.output);
            return Ok(Some(Err(if printed.is_empty() {
                format!("It did not end with exit code 0 and said nothing on stderr. {command}")
            } else {
                format!("It did not end with exit code 0. {command} On stderr:\n\n{printed}")
            })));
        }
        let at = self.seams.clock.now();
        let target = analyse::Target {
            factory: self.factory,
            analyser,
            run: &self.state.id,
            head,
            at: &at,
            log,
        };
        let found = match analyse::output(&result.stdout, diff, &target) {
            Ok(found) => found,
            Err(why) => {
                return Ok(Some(Err(format!(
                    "Its output can't be used: {why}. {command}"
                ))));
            }
        };
        if !found.events.is_empty() {
            let appended = self.seams.review.append_all(&found.events);
            if let Err(lines) = appended.map_err(seam("review"))? {
                return Ok(Some(Err(format!(
                    "The review log refuses what it found, so none of it was written:\n\n{}\n\n{command}",
                    lines.join("\n")
                ))));
            }
        }
        Ok(Some(Ok(found.hunks)))
    }
}

fn millis_since(began: Instant) -> u64 {
    u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// `input.md`, then `input-2.md` for the round's second launch: nothing is overwritten.
/// Who writes the events the runtime itself adds to the review.
fn runtime_actor() -> Value {
    json!({
        "name": "factory",
        "type": "agent",
        "role": "runtime",
        "version": env!("CARGO_PKG_VERSION"),
    })
}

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
    let mut lines: Vec<String> = Vec::new();
    let mut size = 0;
    for line in output.lines().rev().take(TAIL_LINES) {
        let long = line.chars().count().saturating_sub(LINE_CHARS);
        let line = match long {
            0 => format!("{line}\n"),
            _ => {
                let start: String = line.chars().take(LINE_CHARS).collect();
                format!("{start} [{long} more characters]\n")
            }
        };
        size += line.chars().count();
        if size > TAIL_CHARS {
            break;
        }
        lines.push(line);
    }
    lines.into_iter().rev().collect()
}

impl Driver<'_> {
    /// Runs the batch's workers at the same time and returns their results in the order they
    /// ended, and whether the driver was asked to stop meanwhile. Once it is, every worker
    /// still running has its process tree ended.
    fn run_all(&self, requests: &[LaunchRequest]) -> (Vec<(usize, LaunchResult)>, bool) {
        let launcher = self.seams.launcher;
        let serving = requests.iter().any(|request| request.outbox.is_some());
        if self.stop.is_none()
            && !serving
            && let [only] = requests
        {
            return (vec![(0, launcher.launch(only))], false);
        }
        let (sender, receiver) = mpsc::channel();
        let results = thread::scope(|scope| {
            for (index, request) in requests.iter().enumerate() {
                let sender = sender.clone();
                scope.spawn(move || {
                    let result = launcher.launch(request);
                    let _ = sender.send((index, result));
                });
            }
            drop(sender);
            let mut results = Vec::new();
            let mut ended = BTreeSet::new();
            while results.len() < requests.len() {
                match receiver.recv_timeout(STOP_POLL) {
                    Ok(result) => results.push(result),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                if serving {
                    self.serve(requests);
                }
                if self.stopped() {
                    for (index, request) in requests.iter().enumerate() {
                        if !results.iter().any(|(done, _)| *done == index) {
                            self.end_worker(&request.pid_file(), &mut ended);
                        }
                    }
                }
            }
            results
        });
        // Before any check reads the log: a request whose worker ended first is answered too.
        if serving {
            self.serve(requests);
        }
        (results, self.stopped())
    }

    /// Answers every request in the batch's outboxes that has no reply yet (DESIGN §8): the
    /// event is appended as the worker of the start whose outbox it came through, whatever
    /// the request says, and the reply tells the worker what `factory review append` would
    /// have.
    fn serve(&self, requests: &[LaunchRequest]) {
        for request in requests {
            let (Some(outbox), Some(stage)) = (&request.outbox, &request.stage) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(outbox) else {
                continue;
            };
            let mut ids: Vec<String> = entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    name.strip_suffix(REQUEST).map(str::to_string)
                })
                .collect();
            ids.sort();
            for id in ids {
                let reply = outbox.join(format!("{id}{REPLY}"));
                if reply.exists() {
                    continue;
                }
                let answer =
                    self.append_for(request, stage, &outbox.join(format!("{id}{REQUEST}")), &id);
                // A reply that can't be written leaves the worker to give up waiting.
                let temp = outbox.join(format!("{id}.reply.tmp"));
                let _ =
                    fs::write(&temp, answer.to_string()).and_then(|()| fs::rename(&temp, &reply));
            }
        }
    }

    /// One outbox request's reply: `{code, stdout, stderr}` as `factory review append` exits
    /// and prints.
    fn append_for(&self, request: &LaunchRequest, stage: &str, file: &Path, id: &str) -> Value {
        let other = |message: String| json!({ "code": 2, "stdout": "", "stderr": message });
        let event = match fs::read_to_string(file)
            .map_err(|e| e.to_string())
            .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|e| e.to_string()))
        {
            Ok(event) => event,
            Err(error) => return other(format!("the request is not one JSON value: {error}")),
        };
        let Some(version) = self
            .factory
            .workers
            .get(&request.worker)
            .map(|worker| worker.version.as_str())
        else {
            return other(format!("worker {} is not in the factory", request.worker));
        };
        let who = review::Appender {
            worker: &request.worker,
            version,
            stage,
            round: request.round,
            salt: id,
        };
        let now = self.seams.clock.now();
        match review::append_as(self.seams.review, self.factory, event, &who, &now) {
            Ok(eid) => json!({ "code": 0, "stdout": format!("{eid}\n"), "stderr": "" }),
            Err(review::NotAppended::Refused(lines)) => {
                json!({ "code": 1, "stdout": "", "stderr": lines })
            }
            Err(review::NotAppended::Other(message)) => other(message),
        }
    }

    /// Ends the process tree of the worker its launcher recorded in `pid_file`, once. A
    /// worker whose launcher hasn't written the file yet is ended at a later look.
    fn end_worker(&self, pid_file: &Path, ended: &mut BTreeSet<u32>) {
        let processes = self.seams.processes;
        let Some(held) = fs::read_to_string(pid_file)
            .ok()
            .and_then(|text| serde_json::from_str::<LockFile>(&text).ok())
        else {
            return;
        };
        if ended.contains(&held.pid) {
            return;
        }
        if processes.start_time(held.pid).ok().flatten() == Some(held.started) {
            // A tree that can't be ended now is tried again at the next look.
            if processes.end_tree(held.pid).is_ok() {
                ended.insert(held.pid);
            }
        }
    }
}

#[cfg(test)]
mod tail_tests {
    use super::*;

    #[test]
    fn the_end_of_a_long_output_is_what_a_worker_reads() {
        let many: String = (0..5000).map(|n| format!("line {n}\n")).collect();
        let cut = tail(&many);
        assert_eq!(cut.lines().count(), TAIL_LINES);
        assert!(cut.ends_with("line 4999\n"));

        let wide = format!("{}\n", "é".repeat(500)).repeat(200);
        let cut = tail(&format!("{wide}the cause\n"));
        assert!(cut.chars().count() <= TAIL_CHARS, "{}", cut.chars().count());
        assert!(cut.ends_with("the cause\n"));
    }

    #[test]
    fn one_giant_line_does_not_hide_the_lines_around_it() {
        let cut = tail(&format!("before\n{}\nafter\n", "x".repeat(3_000_000)));
        assert!(cut.starts_with("before\nxxx"));
        assert!(cut.contains(" [2999000 more characters]\nafter\n"), "{cut}");
    }
}
