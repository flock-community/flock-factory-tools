//! `run again` (DESIGN §3): one stage start of an earlier run, done again with the factory as it
//! is now. What that start had before it, the events, the commit and the review, is found in the
//! old run's files; the new run begins with it, so everything after goes the way of any run.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::ops::Range;
use std::path::Path;

use profile::Factory;
use serde_json::Value;

use crate::error::Error;
use crate::event::{Event, Record};
use crate::git::RefReview;
use crate::machine::failure;
use crate::publish::{stage_checks, starts, usd};
use crate::run::start_commit;
use crate::seam::Review;
use crate::state::{Again, Outcome, Phase, RunState, rebuild};
use crate::store::Store;

/// Characters of an outcome in the comparison; the result holds the rest.
const OUTCOME_CHARS: usize = 160;

/// A start of an earlier run, with all it had before it.
#[derive(Debug, Clone)]
pub struct Rerun {
    /// Which one, and the commit it started at.
    pub again: Again,
    /// The commit the old run started from.
    pub base: String,
    /// The old run's events after `run-created`, up to the start.
    pub(crate) carried: Vec<Record>,
    /// The review log as the start found it.
    pub(crate) log: String,
    /// The old run.
    pub run: RunState,
}

/// The events that are the run's own: all of them, but in a rerun only `run-created` and what
/// follows the other run's events.
pub fn own(records: &[Record]) -> Vec<Record> {
    let again = |record: &Record| matches!(record.event, Event::Again(_));
    match records.iter().rposition(again) {
        Some(at) => records[..1].iter().chain(&records[at..]).cloned().collect(),
        None => records.to_vec(),
    }
}

/// The start of `stage` in `round`, else in its last round, of the run in `store`, to be done
/// again with `factory`. Reads only; refused when the run or the repository no longer has what
/// the start began with, or `factory` has no such stage.
pub fn rerun(
    store: &Store,
    repo: &Path,
    factory: &Factory,
    stage: &str,
    round: Option<u64>,
) -> Result<Rerun, Error> {
    let records = store.whole_events()?;
    let state = rebuild(records.iter().map(|record| &record.event))
        .ok_or_else(|| Error::Refused("the run is just being created".into()))?;
    let run = &state.id;
    let begun: Vec<(&str, u64)> = records.iter().filter_map(|r| r.event.begins()).collect();
    let rounds: BTreeSet<u64> = begun
        .iter()
        .filter(|(name, _)| *name == stage)
        .map(|(_, round)| *round)
        .collect();
    let Some(&last) = rounds.last() else {
        let stages: BTreeSet<&str> = begun.iter().map(|(name, _)| *name).collect();
        let stages: Vec<&str> = stages.into_iter().collect();
        return Err(Error::Refused(format!(
            "no stage `{stage}` started in run {run}; it started: {}",
            stages.join(", ")
        )));
    };
    let round = round.unwrap_or(last);
    if !rounds.contains(&round) {
        let rounds: Vec<String> = rounds.iter().map(u64::to_string).collect();
        return Err(Error::Refused(format!(
            "`{stage}` never started in round {round} of run {run}; its rounds: {}",
            rounds.join(", ")
        )));
    }
    if !ended(&state, stage, round) {
        return Err(Error::Refused(format!(
            "`{stage}` has not ended round {round} of run {run} yet"
        )));
    }
    if factory.blueprint.stage(stage).is_none() {
        return Err(Error::Refused(format!(
            "{} {} has no stage `{stage}`",
            factory.name, factory.version
        )));
    }
    let at = begin(&records, stage, round);
    let before = rebuild(records[..at].iter().map(|record| &record.event));
    let (Some(base), Some(head)) = before.map_or((None, None), |before| (before.base, before.head))
    else {
        return Err(Error::Refused(format!("run {run} records no commit")));
    };
    for commit in [&base, &head] {
        if start_commit(repo, Some(commit)).ok().as_ref() != Some(commit) {
            return Err(Error::Refused(format!(
                "commit {commit}, which `{stage}` round {round} of run {run} needs, is gone from the repository"
            )));
        }
    }
    let log = review(repo, run)?;
    let gone = || {
        Error::Refused(format!(
            "the review of run {run} as `{stage}` round {round} found it is gone: refs/orf/{run} does not hold it"
        ))
    };
    let lines = lines_at(&records, at, &log).ok_or_else(gone)?;
    Ok(Rerun {
        again: Again {
            run: run.clone(),
            stage: stage.to_string(),
            round,
            head,
        },
        base,
        // A rerun of a rerun is a rerun of what that one began with too.
        carried: records[1..at]
            .iter()
            .filter(|record| !matches!(record.event, Event::Again(_)))
            .cloned()
            .collect(),
        log: log.split_inclusive('\n').take(lines).collect(),
        run: state,
    })
}

fn review(repo: &Path, run: &str) -> Result<String, Error> {
    let seam = |source| Error::Seam {
        seam: "review",
        source,
    };
    RefReview::new(repo, run)
        .and_then(|review| review.read())
        .map_err(seam)
}

/// Whether the stage is past this round, or has only its gates and edges left in it.
fn ended(state: &RunState, stage: &str, round: u64) -> bool {
    let node = state.stage(stage);
    let past = matches!(
        node.phase,
        Phase::Idle | Phase::Gates | Phase::Passed | Phase::Choosing { .. }
    );
    state.status.finished() || node.round > round || (node.round == round && past)
}

/// Where the start begins in the events. A batch's starts are recorded together, before any of
/// their workers runs, so none of them had the others before it.
fn begin(records: &[Record], stage: &str, round: u64) -> usize {
    let started = |at: usize| matches!(records[at].event, Event::StageStarted { .. });
    let mut at = records
        .iter()
        .position(|record| record.event.begins() == Some((stage, round)))
        .unwrap_or(records.len());
    while at > 0 && at < records.len() && started(at) && started(at - 1) {
        at -= 1;
    }
    at
}

/// How many lines the review log had when the start at `records[at]` began. `None` when the log
/// does not hold what the run left in it.
fn lines_at(records: &[Record], at: usize, log: &str) -> Option<usize> {
    let have = log.lines().count();
    if let Some(lines) = records[at].review_lines {
        return (lines > 0 && lines <= have).then_some(lines);
    }
    lines_by_time(records, at, log)
}

/// [`lines_at`] for a run from before the events said it. Times are in whole seconds, so what
/// only this start can have written counts as its own whatever the second.
fn lines_by_time(records: &[Record], at: usize, log: &str) -> Option<usize> {
    let head = records[..at].iter().rev().find_map(|r| match &r.event {
        Event::Committed { head, .. } | Event::RunStarted { head, .. } => Some(head),
        _ => None,
    })?;
    let began = orf::instant(&records[at].at)?;
    let started = records[at..]
        .iter()
        .take_while(|record| matches!(record.event, Event::StageStarted { .. }));
    let marks: Vec<String> = records[at..=at]
        .iter()
        .chain(started)
        .filter_map(|record| record.event.begins())
        .map(|(stage, round)| format!(":{stage}-{round}:"))
        .collect();
    // An analyser that wrote for this head wrote it here, or it would not have run.
    let analysed: Vec<&str> = match &records[at].event {
        Event::AnalysersRan { analysers, .. } => analysers
            .iter()
            .filter(|ran| !ran.already)
            .map(|ran| ran.analyser.as_str())
            .collect(),
        _ => Vec::new(),
    };
    let events: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_default())
        .collect();
    let of_head = |event: &Value| event["type"] == "diff" && event["diff"]["head"] == *head;
    let from = events.iter().rposition(of_head)? + 1;
    let after = |event: &Value| {
        let eid = event["eid"].as_str().unwrap_or_default();
        let who = event["actor"]["name"].as_str().unwrap_or_default();
        event["at"]
            .as_str()
            .and_then(orf::instant)
            .is_some_and(|at| at > began)
            || marks.iter().any(|mark| eid.contains(mark))
            || analysed.contains(&who)
    };
    let found = events[from..].iter().position(after);
    Some(found.map_or(events.len(), |found| from + found))
}

/// What one start came to, from its run's events and review.
struct Side {
    outcome: String,
    minutes: Option<f64>,
    cost: Option<f64>,
    turns: Option<u64>,
    denied: usize,
    passed: usize,
    failed: Vec<String>,
    /// Threads its worker raised, and how many of them blocking.
    raised: (usize, usize),
    /// Whether a worker started at all.
    worked: bool,
}

fn side(records: &[Record], log: &str, stage: &str, round: u64) -> Side {
    let own: Vec<_> = starts(records)
        .into_iter()
        .filter(|start| {
            let of = start.of.as_ref();
            of.is_some_and(|(name, n)| name == stage && *n == round)
        })
        .collect();
    let checks: Vec<_> = stage_checks(records)
        .filter(|ran| ran.stage == stage && ran.round == round)
        .flat_map(|ran| ran.results)
        .collect();
    let mut outcome = outcome(records, stage, round);
    if outcome.chars().count() > OUTCOME_CHARS {
        outcome = outcome.chars().take(OUTCOME_CHARS - 1).collect::<String>() + "…";
    }
    if own.len() > 1 {
        let _ = write!(outcome, ", in {} starts", own.len());
    }
    Side {
        outcome,
        minutes: own
            .iter()
            .map(|s| s.seconds)
            .sum::<Option<f64>>()
            .map(|s| s / 60.0),
        cost: own.iter().map(|start| start.cost_usd).sum(),
        turns: own.iter().map(|start| start.turns).sum(),
        denied: own.iter().map(|start| start.denials.len()).sum(),
        passed: checks.iter().filter(|check| check.passed).count(),
        failed: checks
            .into_iter()
            .filter(|check| !check.passed)
            .map(|check| check.check)
            .collect(),
        raised: raised(records, log, stage, round),
        worked: worker(records, stage, round).is_some(),
    }
}

fn worker<'a>(records: &'a [Record], stage: &str, round: u64) -> Option<&'a str> {
    records.iter().find_map(|record| match &record.event {
        Event::StageStarted { worker, .. } if record.event.begins() == Some((stage, round)) => {
            Some(worker.as_str())
        }
        _ => None,
    })
}

fn outcome(records: &[Record], stage: &str, round: u64) -> String {
    let of = |name: &str, n: u64| name == stage && n == round;
    // Any other run fails for the sake of its last stage, not of this one.
    let rerun = records.iter().rev().find_map(|record| match &record.event {
        Event::Again(again) => Some(of(&again.stage, again.round)),
        _ => None,
    });
    let mut outcome = "not ended".to_string();
    for record in records {
        match &record.event {
            Event::StageSkipped { stage, round } if of(stage, *round) => {
                outcome = "passed, with nothing to classify".into();
            }
            Event::WorkerExited {
                stage,
                round,
                outcome: ended,
                ..
            } if of(stage, *round) => {
                outcome = match ended {
                    Outcome::Done { .. } => "passed".into(),
                    Outcome::Questions { questions } => {
                        format!("asked {} questions", questions.len())
                    }
                    Outcome::Interrupted => "interrupted".into(),
                    Outcome::Failed { reason } => format!("failed: {reason}"),
                };
            }
            Event::StageFailed {
                stage,
                round,
                causes,
                ..
            } if of(stage, *round) => outcome = format!("failed: {}", failure(causes)),
            Event::RunFailed { reason, .. }
                if rerun == Some(true) && (outcome == "not ended" || outcome == "passed") =>
            {
                outcome = format!("failed: {reason}");
            }
            _ => {}
        }
    }
    outcome
}

/// The threads the stage's worker started between its start and the next one, and how many of
/// them blocking.
fn raised(records: &[Record], log: &str, stage: &str, round: u64) -> (usize, usize) {
    let Some(worker) = worker(records, stage, round) else {
        return (0, 0);
    };
    let window = || -> Option<Range<usize>> {
        let from = begin(records, stage, round);
        let of = |record: &Record| {
            matches!(&record.event, Event::WorkerExited { stage: name, round: n, .. }
                if name == stage && *n == round)
        };
        let exit = records.iter().rposition(of)?;
        let next = records[exit..]
            .iter()
            .position(|record| record.event.begins().is_some());
        let to = match next {
            Some(next) => lines_at(records, exit + next, log)?,
            None => log.lines().count(),
        };
        let from = lines_at(records, from, log)?;
        (from <= to).then_some(from..to)
    };
    let Some(window) = window() else {
        return (0, 0);
    };
    let roots: Vec<Value> = log
        .lines()
        .skip(window.start)
        .take(window.len())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["type"] == "comment" && event["actor"]["name"] == worker)
        .map(|mut event| event["comment"].take())
        .filter(|root| root["reply_to"].is_null() && !orf::is_annotation(root))
        .collect();
    let blocking = roots.iter().filter(|root| root["blocking"] == true);
    (roots.len(), blocking.count())
}

/// The old start next to the new one, for the terminal and for the rerun's `result.md`.
/// `None` when `new` is no rerun.
pub fn comparison(old: &Store, new: &Store, repo: &Path) -> Result<Option<String>, Error> {
    let state = new.state()?;
    let Some(again) = &state.again else {
        return Ok(None);
    };
    let before = old.state()?;
    let (stage, round) = (again.stage.as_str(), again.round);
    let was = side(
        &old.whole_events()?,
        &review(repo, &before.id)?,
        stage,
        round,
    );
    let is = side(
        &own(&new.events()?),
        &review(repo, &state.id)?,
        stage,
        round,
    );
    let version = |run: &RunState| format!("{} {}", run.factory.name, run.factory.version);
    let number = |value: Option<String>| value.unwrap_or_else(|| "unknown".into());
    let checks = |side: &Side| {
        let failed: Vec<String> = side
            .failed
            .iter()
            .map(|check| format!("`{check}`"))
            .collect();
        let names = match failed.is_empty() {
            true => String::new(),
            false => format!(": {}", failed.join(", ")),
        };
        format!(
            "{} passed, {} failed{names}",
            side.passed,
            side.failed.len()
        )
    };
    let input = |store: &Store, side: &Side| match side.worked {
        true => store
            .worker_dir(stage, round)
            .join("input.md")
            .display()
            .to_string(),
        false => "none: no worker started".into(),
    };
    let rows = [
        ("Run", before.id.clone(), state.id.clone()),
        ("Factory", version(&before), version(&state)),
        ("Outcome", was.outcome.clone(), is.outcome.clone()),
        (
            "Minutes",
            number(was.minutes.map(|m| format!("{m:.1}"))),
            number(is.minutes.map(|m| format!("{m:.1}"))),
        ),
        (
            "Cost (USD)",
            number(was.cost.map(usd)),
            number(is.cost.map(usd)),
        ),
        (
            "Turns",
            number(was.turns.map(|turns| turns.to_string())),
            number(is.turns.map(|turns| turns.to_string())),
        ),
        (
            "Denied tool calls",
            was.denied.to_string(),
            is.denied.to_string(),
        ),
        ("Checks", checks(&was), checks(&is)),
        (
            "Findings raised",
            format!("{}, {} blocking", was.raised.0, was.raised.1),
            format!("{}, {} blocking", is.raised.0, is.raised.1),
        ),
        ("Input", input(old, &was), input(new, &is)),
    ];
    let mut text = format!(
        "# `{stage}`, round {round} of run {}, again\n\n| | Old | New |\n|---|---|---|\n",
        before.id
    );
    for (what, old, new) in rows {
        let _ = writeln!(text, "| {what} | {} | {} |", cell(&old), cell(&new));
    }
    Ok(Some(text))
}

/// Writes the comparison on top of the rerun's `result.md`; a rerun that was stopped has no
/// other text there.
pub fn write_comparison(store: &Store, text: &str) -> Result<(), Error> {
    let file = store.dir().join("result.md");
    let rest = match std::fs::read_to_string(&file) {
        Ok(rest) => format!("\n{rest}"),
        Err(_) => String::new(),
    };
    store.write(&file, &format!("{text}{rest}"))
}

/// One cell of a table: a worker's words may hold lines and bars.
fn cell(text: &str) -> String {
    text.trim().replace('\n', " / ").replace('|', "\\|")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn record(value: Value) -> Record {
        serde_json::from_value(value).unwrap()
    }

    /// The end of a run from before the events held the log's length, all within two seconds:
    /// a worker's note, then an analyser and the next worker.
    #[test]
    fn a_run_without_line_counts_is_read_by_time_and_by_who_wrote() {
        let started = |at: &str, stage: &str| {
            record(
                json!({ "at": at, "type": "stage-started", "stage": stage, "worker": stage,
                "round": 1, "launch": 1, "session": "s", "mode": "start" }),
            )
        };
        let records = [
            record(
                json!({ "at": "2026-12-22T10:00:00Z", "type": "run-started", "base": "b", "head": "h" }),
            ),
            started("2026-12-22T10:00:05Z", "qa"),
            started("2026-12-22T10:00:05Z", "lint"),
            record(
                json!({ "at": "2026-12-22T10:00:09Z", "type": "analysers-ran", "stage": "risk",
                "round": 1, "head": "h",
                "analysers": [{ "analyser": "coverage", "passed": true, "hunks": 1 }] }),
            ),
            started("2026-12-22T10:00:09Z", "risk"),
        ];
        let line = |at: &str, eid: &str, who: &str| {
            json!({ "at": at, "eid": eid, "type": "tag", "actor": { "name": who } }).to_string()
        };
        let log = [
            json!({ "at": "2026-12-22T10:00:00Z", "eid": "r:diff:1", "type": "diff",
                "actor": { "name": "factory" }, "diff": { "base": "b", "head": "h" } })
            .to_string(),
            line("2026-12-22T10:00:05Z", "r:tag:risk", "factory"),
            line("2026-12-22T10:00:05Z", "lint:lint-1:x-1", "lint"),
            line("2026-12-22T10:00:08Z", "own-id", "qa"),
            line("2026-12-22T10:00:09Z", "qa:qa-1:x-2", "qa"),
            line("2026-12-22T10:00:09Z", "coverage-1", "coverage"),
            line("2026-12-22T10:00:09Z", "risk:risk-1:x-1", "risk"),
        ]
        .join("\n");
        assert_eq!(begin(&records, "lint", 1), 1, "a batch starts at once");
        assert_eq!(lines_at(&records, 1, &log), Some(2));
        assert_eq!(lines_at(&records, 3, &log), Some(5));
        assert_eq!(lines_at(&records, 4, &log), Some(6));
        // The review of another run, or of none.
        assert_eq!(lines_at(&records, 1, ""), None);

        let mut exact = records.to_vec();
        exact[1].review_lines = Some(4);
        assert_eq!(lines_at(&exact, 1, &log), Some(4));
        exact[1].review_lines = Some(8);
        assert_eq!(lines_at(&exact, 1, &log), None, "the log lost lines");
    }
}
