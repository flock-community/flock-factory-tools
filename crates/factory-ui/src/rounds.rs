//! What each stage did in a run, round by round, from the run's events.

use std::collections::{BTreeMap, BTreeSet};

use profile::{Blueprint, Stage};
use runtime::{Cause, CheckPurpose, CheckResult, Event, Look, Outcome, Record};
use serde::Serialize;

use crate::words;

/// Characters of a worker's text and of a failed check's output that are shown.
const TEXT: usize = 8_000;
const OUTPUT: usize = 4_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Round {
    pub round: u64,
    /// When it began and ended, in milliseconds since the epoch.
    pub began: Option<u64>,
    pub ended: Option<u64>,
    /// The time of its worker.
    pub millis: Option<u64>,
    pub cost_usd: Option<f64>,
    pub turns: Option<u64>,
    /// How its worker ended: `done`, `failed`, `questions`, `interrupted` or `skipped`; none yet
    /// while it works.
    pub outcome: Option<&'static str>,
    /// What the worker said it did, or why it failed.
    pub summary: Option<String>,
    pub checks: Vec<Checked>,
    /// What sent the run here.
    pub because: Vec<Because>,
    /// Where it was sent when it failed; the stage itself when it is tried again.
    pub sent_to: Option<String>,
    /// Why it was sent there.
    pub sent_why: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Checked {
    /// What must hold.
    pub says: String,
    /// The check as the run names it.
    pub name: String,
    pub passed: bool,
    /// For a failure: the end of its output.
    pub detail: String,
    pub millis: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Because {
    pub stage: String,
    pub round: u64,
    pub what: String,
    /// It sent the run to this stage itself, and not to the one before it.
    #[serde(skip)]
    direct: bool,
}

/// The rounds of every stage the run has been in.
pub(crate) fn rounds(blueprint: Option<&Blueprint>, look: &Look) -> BTreeMap<String, Vec<Round>> {
    let mut all = Rounds::default();
    for record in &look.events {
        all.read(blueprint, record);
    }
    all.stages
}

/// The edges the run has followed.
pub(crate) fn followed(look: &Look) -> BTreeSet<(String, String)> {
    let mut edges = BTreeSet::new();
    for record in &look.events {
        if let Event::EdgesFollowed { stage, to, .. } = &record.event {
            let from = stage.as_deref().unwrap_or("(start)");
            for to in to {
                let to = if to == runtime::END { "(end)" } else { to };
                edges.insert((from.to_string(), to.to_string()));
            }
        }
    }
    edges
}

/// Where the run began, once it has.
pub(crate) fn began_at(look: &Look) -> Option<Vec<String>> {
    if let Some(entry) = &look.run.entry {
        return Some(vec![entry.clone()]);
    }
    if let Some(again) = &look.run.again {
        return Some(vec![again.stage.clone()]);
    }
    look.events.iter().find_map(|record| match &record.event {
        Event::EdgesFollowed {
            stage: None, to, ..
        } => Some(to.clone()),
        _ => None,
    })
}

#[derive(Default)]
struct Rounds {
    stages: BTreeMap<String, Vec<Round>>,
    /// What will send the run to a stage at its next start.
    due: BTreeMap<String, Vec<Because>>,
}

impl Rounds {
    fn round(&mut self, stage: &str, round: u64) -> &mut Round {
        let rounds = self.stages.entry(stage.to_string()).or_default();
        let at = rounds
            .iter()
            .position(|r| r.round == round)
            .unwrap_or_else(|| {
                rounds.push(Round {
                    round,
                    because: self.due.remove(stage).unwrap_or_default(),
                    ..Round::default()
                });
                rounds.len() - 1
            });
        &mut rounds[at]
    }

    fn read(&mut self, blueprint: Option<&Blueprint>, record: &Record) {
        let at = record.at_millis();
        match &record.event {
            Event::StageSkipped { stage, round } => {
                let round = self.round(stage, *round);
                round.outcome = Some("skipped");
                round.ended = at;
            }
            Event::StageStarted { stage, round, .. } => {
                let round = self.round(stage, *round);
                round.began = round.began.or(at);
                round.ended = None;
                round.outcome = None;
            }
            Event::WorkerExited {
                stage,
                round,
                cost_usd,
                turns,
                millis,
                message,
                outcome,
                ..
            } => {
                let round = self.round(stage, *round);
                round.ended = at;
                // A round can have more than one start: with answers, or after an interruption.
                round.millis = sum(round.millis, *millis, |a, b| a + b);
                round.cost_usd = sum(round.cost_usd, *cost_usd, |a, b| a + b);
                round.turns = sum(round.turns, *turns, |a, b| a + b);
                let (how, said) = match outcome {
                    Outcome::Done { summary } => ("done", Some(summary.as_str())),
                    Outcome::Questions { .. } => ("questions", None),
                    Outcome::Failed { reason } => ("failed", Some(reason.as_str())),
                    Outcome::Interrupted => ("interrupted", message.as_deref()),
                };
                round.outcome = Some(how);
                round.summary = said.map(|text| words::clean(text, TEXT));
            }
            Event::AnalysersRan {
                stage,
                round,
                analysers,
                ..
            } => {
                let ran = analysers.iter().map(|analyser| {
                    let says = format!("The analyser {} has marked the change", analyser.analyser);
                    checked(says, &analyser.as_check())
                });
                let round = self.round(stage, *round);
                round.began = round.began.or(at);
                round.checks = ran.collect();
            }
            Event::ChecksEvaluated {
                stage: Some(stage),
                round,
                purpose,
                results,
            } if *purpose != CheckPurpose::Edges => {
                let spec = blueprint.and_then(|blueprint| blueprint.stage(stage));
                let ran: Vec<Checked> = results
                    .iter()
                    .enumerate()
                    .map(|(at, result)| checked(says(spec, *purpose, at, results), result))
                    .collect();
                let round = self.round(stage, *round);
                round.ended = at.or(round.ended);
                round.checks.extend(ran);
            }
            Event::StageFailed {
                stage,
                round,
                to,
                causes,
            } => {
                let why: Vec<String> = causes.iter().map(why).collect();
                let because = why.iter().map(|what| Because {
                    stage: stage.clone(),
                    round: *round,
                    what: what.clone(),
                    direct: true,
                });
                self.due.entry(to.clone()).or_default().extend(because);
                let round = self.round(stage, *round);
                round.ended = at;
                round.sent_to = Some(to.clone());
                round.sent_why = why;
            }
            Event::Conflicted(conflict) => {
                let rounds = self.stages.get(&conflict.stage).map_or(0, Vec::len);
                let because = Because {
                    stage: conflict.stage.clone(),
                    round: rounds as u64,
                    what: why(&Cause::Conflict(conflict.clone())),
                    direct: true,
                };
                let due = self.due.entry(conflict.stage.clone()).or_default();
                due.push(because);
            }
            // What sent the run to a stage is also why the ones right after it start again.
            Event::EdgesFollowed {
                stage: Some(stage),
                round,
                to,
                ..
            } => {
                let from = self.round(stage, *round).because.iter();
                let passed: Vec<Because> = from
                    .filter(|because| because.direct)
                    .map(|because| Because {
                        direct: false,
                        ..because.clone()
                    })
                    .collect();
                for to in to.iter().filter(|_| !passed.is_empty()) {
                    self.due.insert(to.clone(), passed.clone());
                }
            }
            _ => {}
        }
    }
}

fn sum<T>(before: Option<T>, more: Option<T>, add: fn(T, T) -> T) -> Option<T> {
    match (before, more) {
        (Some(before), Some(more)) => Some(add(before, more)),
        (before, more) => before.or(more),
    }
}

/// The spec's own words for the result at `at`, as long as the spec still has the same checks.
fn says(spec: Option<&Stage>, purpose: CheckPurpose, at: usize, results: &[CheckResult]) -> String {
    let checks = spec.and_then(|stage| match purpose {
        CheckPurpose::Checks => stage.check.as_ref().map(|check| &check.checks),
        _ => stage.analyse.as_ref().map(|analyse| &analyse.require),
    });
    checks
        .filter(|checks| checks.len() == results.len())
        .map_or_else(
            || words::recorded(&results[at].check),
            |checks| words::check(&checks[at]),
        )
}

fn checked(says: String, result: &CheckResult) -> Checked {
    Checked {
        says,
        name: words::clean(&result.check, 1_000),
        passed: result.passed,
        detail: match result.passed {
            true => String::new(),
            false => words::tail(&result.detail, OUTPUT),
        },
        millis: result.millis,
    }
}

fn why(cause: &Cause) -> String {
    let text = match cause {
        Cause::CheckFailed { check, .. } | Cause::RequireFailed { check, .. } => {
            format!("Did not hold: {}", words::recorded(check))
        }
        Cause::WorkerFailed { reason, .. } => {
            format!("Its worker failed: {}", words::first_line(reason))
        }
        Cause::Gate { gate, answer, .. } => format!("You answered `{answer}` at {gate}"),
        Cause::Escalation { answer, .. } => format!("You let it go on: `{answer}`"),
        Cause::Conflict(conflict) => format!(
            "`{}` changed the same code: {}",
            conflict.branch,
            conflict.paths.join(", ")
        ),
    };
    words::clean(&text, 500)
}
