//! A blueprint as a list, one row per stage, and where a run is in it. Read from the run's events
//! and state only, so it says what the driver did and never decides anything.

use std::collections::{BTreeMap, BTreeSet};

use profile::{Blueprint, Edges, Stage, Target};

use crate::event::{CheckPurpose, Event, Record};
use crate::run::Look;
use crate::state::{Cause, Item, ItemKind, Phase, RunState, StageState, Status};
use crate::times::millis;

/// Where a stage is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// Not started, or due and held back.
    Waiting,
    /// Its worker, its checks or the choice after it are going on.
    Running,
    /// Its worker ended beside one that still runs; the driver reads its result after both.
    Ended,
    /// Interrupted, or its driver is gone.
    Stopped,
    /// A gate, a question or an escalation is open.
    NeedsYou,
    /// It was left through its edges.
    Passed,
    /// Its last round failed.
    Failed,
    /// It had nothing to do.
    Skipped,
}

/// A row's place among stages that run beside each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beside {
    /// It runs alone.
    Alone,
    /// One of several.
    Among,
    /// The last of them.
    Last,
}

/// What a stretch of a stage's time went to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Its worker.
    Work,
    /// Its analysers and checks.
    Check,
    /// An open gate, question or escalation.
    Person,
}

/// A stretch of a stage's time, in milliseconds since the epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// When it began.
    pub from: u64,
    /// When it ended, or the moment of the look.
    pub to: u64,
    /// What it went to.
    pub kind: Kind,
}

/// One stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Its name.
    pub stage: String,
    /// Its worker.
    pub worker: String,
    /// Whether it runs beside others.
    pub beside: Beside,
    /// Where it is.
    pub mark: Mark,
    /// Its round; 0 before the first.
    pub round: u64,
    /// Milliseconds of its worker, analysers and checks over all rounds, up to the look. Time a
    /// person took is not in it.
    pub spent: u64,
    /// What a person should know besides the mark; may be empty.
    pub note: String,
    /// Where its time went, in order.
    pub spans: Vec<Span>,
}

/// What the events do not say about the moment of a look.
#[derive(Debug, Clone, Default)]
pub struct Moment {
    /// Milliseconds since the epoch.
    pub now: u64,
    /// Whether somebody drives the run.
    pub driven: bool,
    /// Running stages whose worker is seen to have ended, and when: exits of stages that run
    /// beside each other are recorded together, when the last one ends.
    pub ended: BTreeMap<String, u64>,
}

/// The stages of a blueprint in the order written, with what each may lead to.
pub fn outline(blueprint: &Blueprint) -> Vec<Row> {
    let all = blueprint.stages.iter().map(|s| s.name.as_str()).collect();
    ordered(blueprint, &all)
        .into_iter()
        .map(|(stage, beside)| Row {
            note: about(stage),
            ..untouched(stage, beside)
        })
        .collect()
}

/// The stages a run has been in and can still come to. A route it did not take is left out.
pub fn flow(blueprint: &Blueprint, look: &Look, moment: &Moment) -> Vec<Row> {
    let past = Past::of(&look.events);
    let shown = reachable(blueprint, &look.run, &past);
    ordered(blueprint, &shown)
        .into_iter()
        .map(|(stage, beside)| row(stage, beside, look, &past, moment))
        .collect()
}

fn untouched(stage: &Stage, beside: Beside) -> Row {
    Row {
        stage: stage.name.clone(),
        worker: stage.worker.clone(),
        beside,
        mark: Mark::Waiting,
        round: 0,
        spent: 0,
        note: String::new(),
        spans: Vec::new(),
    }
}

// ---- which stages, in which order

fn stages_of(edges: &Edges) -> impl Iterator<Item = &str> {
    edges
        .targets()
        .into_iter()
        .filter_map(|target| match target {
            Target::Stage(name) => Some(name.as_str()),
            Target::End => None,
        })
}

/// Stages that run beside each other stand together, whatever is written between them.
fn ordered<'a>(blueprint: &'a Blueprint, shown: &BTreeSet<&str>) -> Vec<(&'a Stage, Beside)> {
    let groups: Vec<Vec<&Stage>> = blueprint
        .stages
        .iter()
        .filter(|stage| stage.parallel)
        .map(|stage| {
            stages_of(&stage.to)
                .filter(|name| shown.contains(name))
                .filter_map(|name| blueprint.stage(name))
                .collect()
        })
        .collect();
    let mut placed = BTreeSet::new();
    let mut rows = Vec::new();
    for stage in &blueprint.stages {
        if !shown.contains(stage.name.as_str()) || placed.contains(stage.name.as_str()) {
            continue;
        }
        let group: Vec<&Stage> = groups
            .iter()
            .find(|group| group.iter().any(|other| other.name == stage.name))
            .into_iter()
            .flatten()
            .copied()
            .filter(|other| !placed.contains(other.name.as_str()))
            .collect();
        if group.len() < 2 {
            placed.insert(stage.name.as_str());
            rows.push((stage, Beside::Alone));
            continue;
        }
        for (at, other) in group.iter().enumerate() {
            placed.insert(other.name.as_str());
            let last = at + 1 == group.len();
            rows.push((*other, if last { Beside::Last } else { Beside::Among }));
        }
    }
    rows
}

fn reachable<'a>(blueprint: &'a Blueprint, run: &'a RunState, past: &'a Past) -> BTreeSet<&'a str> {
    let touched = run
        .stages
        .iter()
        .filter(|(_, state)| state.round > 0 || (state.active() && !run.status.finished()))
        .map(|(name, _)| name.as_str());
    let mut open: Vec<&str> = touched.collect();
    if run.status.finished() {
        return open.into_iter().collect();
    }
    match (&run.entry, past.followed.get(&None)) {
        (Some(entry), _) => open.push(entry),
        (None, Some(to)) => open.extend(to.iter().map(String::as_str)),
        (None, None) => open.extend(stages_of(&blueprint.start)),
    }
    let mut found = BTreeSet::new();
    while let Some(name) = open.pop() {
        let Some(stage) = blueprint.stage(name) else {
            continue;
        };
        if !found.insert(stage.name.as_str()) {
            continue;
        }
        // A stage that is in a round again can still take any of its edges.
        let went = past.followed.get(&Some(name.to_string()));
        match went.filter(|_| !run.stage(name).active()) {
            Some(to) => open.extend(to.iter().map(String::as_str)),
            None => open.extend(stages_of(&stage.to)),
        }
    }
    found
}

/// What the blueprint says of a stage that its name and worker don't.
fn about(stage: &Stage) -> String {
    let mut parts = Vec::new();
    if !stage.join.is_empty() {
        parts.push(format!("waits for {}", stage.join.join(" and ")));
    }
    if stage.questions {
        parts.push("may ask you questions".to_string());
    }
    for gate in &stage.gates {
        parts.push(format!("asks you: {}", gate.name));
    }
    let on: Vec<&str> = stages_of(&stage.to).filter(|n| *n != stage.name).collect();
    if on.len() > 1 && !stage.parallel {
        parts.push(format!("then {}", on.join(" or ")));
    }
    let mut back: Vec<&str> = Vec::new();
    let required = stage.analyse.iter().map(|a| a.on_fail.as_str());
    for to in required.chain(stage.check.iter().map(|c| c.on_fail.as_str())) {
        if to != stage.name && !back.contains(&to) {
            back.push(to);
        }
    }
    if !back.is_empty() {
        parts.push(format!("or back to {}", back.join(" or ")));
    }
    parts.join("; ")
}

// ---- what happened

#[derive(Default)]
struct Past {
    stages: BTreeMap<String, StagePast>,
    /// Where the run last went from a stage's edges; None is its start.
    followed: BTreeMap<Option<String>, Vec<String>>,
}

#[derive(Default)]
struct StagePast {
    spans: Vec<Span>,
    /// When the worker that runs now started.
    started: Option<u64>,
    /// When the stage's last event was.
    last: u64,
    /// How its last round ended.
    end: Option<(Mark, String)>,
}

impl StagePast {
    /// Times are recorded when something ends, with how long it took.
    fn took(&mut self, kind: Kind, to: u64, took: u64) {
        if took > 0 {
            let from = to.saturating_sub(took);
            self.spans.push(Span { from, to, kind });
        }
    }
}

impl Past {
    fn of(events: &[Record]) -> Past {
        let mut past = Past::default();
        let mut waits: BTreeMap<&str, (&str, u64)> = BTreeMap::new();
        for record in events {
            // A line whose time can't be read still counts for where the run is.
            let at = millis(&record.at).unwrap_or_default();
            match &record.event {
                Event::ItemOpened(Item {
                    id,
                    stage: Some(stage),
                    ..
                }) => {
                    waits.insert(id, (stage, at));
                }
                Event::ItemAnswered { id, .. } => {
                    if let Some((stage, since)) = waits.remove(id.as_str()) {
                        let took = at.saturating_sub(since);
                        past.stage(stage, at).took(Kind::Person, at, took);
                    }
                }
                Event::EdgesFollowed { stage, to, .. } => {
                    past.followed.insert(stage.clone(), to.clone());
                    if let Some(stage) = stage {
                        let stage = past.stage(stage, at);
                        if !matches!(stage.end, Some((Mark::Skipped, _))) {
                            stage.end = Some((Mark::Passed, String::new()));
                        }
                    }
                }
                Event::StageSkipped { stage, .. } => {
                    past.stage(stage, at).end = Some((Mark::Skipped, "nothing to do".to_string()));
                }
                Event::StageStarted { stage, .. } => {
                    let stage = past.stage(stage, at);
                    stage.started = Some(at);
                    stage.end = None;
                }
                Event::WorkerExited { stage, millis, .. } => {
                    let stage = past.stage(stage, at);
                    if let Some(from) = stage.started.take() {
                        // Not up to at: beside another worker that is when the other ended.
                        let took = millis.unwrap_or_else(|| at.saturating_sub(from));
                        stage.took(Kind::Work, from + took, took);
                    }
                }
                Event::AnalysersRan {
                    stage, analysers, ..
                } => {
                    let took = analysers.iter().filter_map(|a| a.millis).sum();
                    past.stage(stage, at).took(Kind::Check, at, took);
                }
                Event::ChecksEvaluated {
                    stage: Some(stage),
                    purpose,
                    results,
                    ..
                } if *purpose != CheckPurpose::Edges => {
                    let took = results.iter().filter_map(|r| r.millis).sum();
                    past.stage(stage, at).took(Kind::Check, at, took);
                }
                Event::StageFailed {
                    stage, to, causes, ..
                } => {
                    let note = failed(stage, to, causes);
                    past.stage(stage, at).end = Some((Mark::Failed, note));
                }
                _ => {}
            }
        }
        past
    }

    fn stage(&mut self, name: &str, at: u64) -> &mut StagePast {
        let stage = self.stages.entry(name.to_string()).or_default();
        stage.last = at;
        stage
    }
}

fn failed(stage: &str, to: &str, causes: &[Cause]) -> String {
    let what = causes.first().map_or("failed", |cause| match cause {
        Cause::CheckFailed { check, .. } | Cause::RequireFailed { check, .. } => {
            check.strip_prefix("run: ").unwrap_or(check)
        }
        _ => "its worker",
    });
    let what = what.lines().next().unwrap_or_default();
    if to == stage {
        format!("{what} failed, tried again")
    } else {
        format!("{what} failed, back to {to}")
    }
}

// ---- where it is

fn row(stage: &Stage, beside: Beside, look: &Look, past: &Past, moment: &Moment) -> Row {
    let run = &look.run;
    let state = run.stage(&stage.name);
    let nothing = StagePast::default();
    let past = past.stages.get(&stage.name).unwrap_or(&nothing);
    let (mark, note) = now(stage, look, state, past, moment);

    let mut spans = past.spans.clone();
    let going = match mark {
        Mark::Running if past.started.is_some() => past.started.map(|at| (Kind::Work, at)),
        Mark::Running if !matches!(state.phase, Phase::Idle) => Some((Kind::Check, past.last)),
        Mark::Ended => past.started.map(|at| (Kind::Work, at)),
        _ => None,
    };
    if let Some((kind, from)) = going {
        let to = match mark {
            Mark::Ended => moment.ended.get(&stage.name).copied(),
            _ => None,
        };
        let to = to.unwrap_or(moment.now).max(from);
        spans.push(Span { from, to, kind });
    }
    let spent = spans
        .iter()
        .filter(|span| span.kind != Kind::Person)
        .map(|span| span.to - span.from)
        .sum();
    let waits = look
        .open
        .iter()
        .filter(|item| item.stage.as_deref() == Some(stage.name.as_str()));
    if let (Some(since), Mark::NeedsYou) = (waits.filter_map(|i| opened(look, i)).min(), mark) {
        spans.push(Span {
            from: since,
            to: moment.now.max(since),
            kind: Kind::Person,
        });
    }

    // A start that is due counts as the round it will be.
    let due = mark == Mark::Running && state.phase == Phase::Idle;
    Row {
        mark,
        round: state.round + u64::from(due),
        spent,
        note,
        spans,
        ..untouched(stage, beside)
    }
}

fn opened(look: &Look, item: &Item) -> Option<u64> {
    look.events.iter().find_map(|record| match &record.event {
        Event::ItemOpened(other) if other.id == item.id => millis(&record.at),
        _ => None,
    })
}

fn now(
    stage: &Stage,
    look: &Look,
    state: &StageState,
    past: &StagePast,
    moment: &Moment,
) -> (Mark, String) {
    let run = &look.run;
    let before = || past.end.clone().unwrap_or((Mark::Waiting, String::new()));
    let going = |note: &str| {
        if moment.driven {
            (Mark::Running, note.to_string())
        } else {
            (Mark::Stopped, "nobody drives the run".to_string())
        }
    };
    if run.status.finished() {
        return match state.phase {
            Phase::Idle => before(),
            _ => (Mark::Stopped, "the run ended here".to_string()),
        };
    }
    if state.escalation.is_some() || matches!(state.phase, Phase::Gates | Phase::Questions) {
        return (Mark::NeedsYou, asks(stage, look));
    }
    match &state.phase {
        Phase::Running if moment.ended.contains_key(&stage.name) => {
            let beside = run.stages.iter().filter(|(name, other)| {
                other.phase == Phase::Running && !moment.ended.contains_key(*name)
            });
            let names: Vec<&str> = beside.map(|(name, _)| name.as_str()).collect();
            let note = match names.is_empty() {
                true => "ended".to_string(),
                false => format!("ended, waits for {}", names.join(" and ")),
            };
            (Mark::Ended, note)
        }
        Phase::Running => going("running"),
        Phase::Stopped | Phase::Choosing { stopped: true, .. } => {
            (Mark::Stopped, "interrupted".to_string())
        }
        Phase::Choosing { .. } => going("choosing what is next"),
        Phase::Restart | Phase::Resume => going("starting"),
        Phase::Ended(_) | Phase::Checked | Phase::Passed => going("checking"),
        Phase::Idle | Phase::Questions | Phase::Gates if state.pending.is_some() => {
            let join = stage.join.iter().filter(|name| run.stage(name).active());
            let names: Vec<&str> = join.map(String::as_str).collect();
            if !names.is_empty() {
                (Mark::Waiting, format!("waits for {}", names.join(" and ")))
            } else if matches!(run.status, Status::Waiting | Status::Escalated) {
                (Mark::Waiting, "is next".to_string())
            } else {
                going("starting")
            }
        }
        Phase::Idle | Phase::Questions | Phase::Gates => before(),
    }
}

fn asks(stage: &Stage, look: &Look) -> String {
    let mine: Vec<&Item> = look
        .open
        .iter()
        .filter(|item| item.stage.as_deref() == Some(stage.name.as_str()))
        .collect();
    let gate = mine.iter().find_map(|item| match item.kind {
        ItemKind::Gate => item.gate.as_deref(),
        _ => None,
    });
    let questions = mine.iter().filter(|i| i.kind == ItemKind::Question).count();
    match (gate, questions) {
        (Some(gate), _) => format!("needs you: {gate}"),
        (None, 1) => "needs you: a question".to_string(),
        (None, n) if n > 1 => format!("needs you: {n} questions"),
        // Answered, and the driver has not read it yet.
        _ if mine.is_empty() => "answered".to_string(),
        _ => "needs you: it is stuck".to_string(),
    }
}

#[cfg(test)]
#[path = "flow_tests.rs"]
mod tests;
