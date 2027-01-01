//! Where the time of finished runs went, step by step, from their events: to find what holds
//! tickets up.

use std::collections::BTreeMap;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::event::{Event, Record};
use crate::state::Cause;

/// Where one finished run's time went. Steps may run beside each other, so they need not add up
/// to `total`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Times {
    /// From the run's creation to its end, in milliseconds.
    pub total: u64,
    /// How much of that a gate, question or escalation was open.
    pub waited: u64,
    /// Milliseconds per step: a stage's worker, its worker in later rounds, its analysers, its
    /// checks, the foreman's choices.
    pub steps: BTreeMap<String, u64>,
    /// Every time a stage failed: the stage and the check that failed it.
    pub sent_back: Vec<String>,
}

impl Times {
    /// From a run's events; `None` for one that has not ended, or whose times can't be read.
    pub fn of(records: &[Record]) -> Option<Times> {
        let mut times = Times::default();
        let began = millis(&records.first()?.at)?;
        let ended = millis(&ended(records)?.at)?;
        times.total = ended.saturating_sub(began);
        times.waited = waited(records, ended);
        for record in records {
            match &record.event {
                Event::WorkerExited {
                    stage,
                    round,
                    millis,
                    ..
                } => {
                    let again = if *round > 1 { ", again" } else { "" };
                    times.add(format!("{stage}{again}"), *millis);
                }
                Event::ChoiceExited { millis, .. } => {
                    times.add("choosing what is next".to_string(), *millis);
                }
                Event::AnalysersRan {
                    stage, analysers, ..
                } => {
                    let took = analysers.iter().filter_map(|a| a.millis).sum();
                    times.add(format!("{stage}, analysers"), Some(took));
                }
                Event::ChecksEvaluated { stage, results, .. } => {
                    let took = results.iter().filter_map(|r| r.millis).sum();
                    let stage = stage.as_deref().unwrap_or("start");
                    times.add(format!("{stage}, checks"), Some(took));
                }
                Event::StageFailed { stage, causes, .. } => {
                    let why = causes.first().map_or("", |cause| match cause {
                        Cause::CheckFailed { check, .. } | Cause::RequireFailed { check, .. } => {
                            check
                        }
                        _ => "its worker failed",
                    });
                    times.sent_back.push(format!("{stage}: {why}"));
                }
                _ => {}
            }
        }
        Some(times)
    }

    fn add(&mut self, step: String, took: Option<u64>) {
        // A step too short to be measured can't hold a ticket up.
        if let Some(took) = took.filter(|t| *t > 0) {
            *self.steps.entry(step).or_default() += took;
        }
    }
}

/// The event that ended the run; `None` for one that goes on, also after a conflict sent it back.
pub fn ended(records: &[Record]) -> Option<&Record> {
    let ends = |r: &&Record| {
        matches!(
            r.event,
            Event::RunDone | Event::RunFailed { .. } | Event::Conflicted(_)
        )
    };
    let last = records.iter().rev().find(ends)?;
    (!matches!(last.event, Event::Conflicted(_))).then_some(last)
}

/// Stands for no item: the run is done.
const DONE: &str = "";

/// How long a gate, question or escalation was open, up to `until`: items open together are waited
/// for once. So is the time between a run's end and the conflict that sent it back.
pub(crate) fn waited(records: &[Record], until: u64) -> u64 {
    let mut open: Vec<&str> = Vec::new();
    let (mut since, mut waited) = (0, 0);
    for record in records {
        let at = millis(&record.at).unwrap_or(since);
        match &record.event {
            Event::ItemOpened(item) => {
                if open.is_empty() {
                    since = at;
                }
                open.push(&item.id);
            }
            Event::RunDone => {
                since = at;
                open = vec![DONE];
            }
            Event::Conflicted(_) => {
                waited += at.saturating_sub(since);
                open.clear();
            }
            Event::ItemAnswered { id, .. } if !open.is_empty() => {
                open.retain(|o| o != id);
                if open.is_empty() {
                    waited += at.saturating_sub(since);
                }
            }
            _ => {}
        }
    }
    if !open.is_empty() {
        waited += until.saturating_sub(since);
    }
    waited
}

pub(crate) fn millis(at: &str) -> Option<u64> {
    let at = OffsetDateTime::parse(at, &Rfc3339).ok()?;
    u64::try_from(at.unix_timestamp_nanos() / 1_000_000).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn records(events: &[(&str, Value)]) -> Vec<Record> {
        let read = |(at, event): &(&str, Value)| {
            let mut event = event.clone();
            event["at"] = json!(format!("2026-12-24T{at}Z"));
            serde_json::from_value(event).unwrap()
        };
        events.iter().map(read).collect()
    }

    fn started() -> Value {
        json!({ "type": "run-started", "base": "a", "head": "a" })
    }

    fn exited(stage: &str, round: u64, millis: u64) -> Value {
        json!({
            "type": "worker-exited", "stage": stage, "round": round, "launch": 1, "session": "s",
            "exit_code": 0, "is_error": false, "timed_out": false, "cost_usd": null, "turns": null,
            "millis": millis, "command_line": null,
            "outcome": { "status": "done", "summary": "" },
        })
    }

    fn opened(id: &str) -> Value {
        json!({
            "type": "item-opened", "id": id, "kind": "question", "stage": "build", "round": 1,
            "launch": 1, "gate": null, "prompt": "?", "answers": [], "evidence": "", "answer": null,
        })
    }

    fn answered(id: &str) -> Value {
        json!({ "type": "item-answered", "id": id, "answer": "x", "notes": null })
    }

    #[test]
    fn rounds_checks_and_rework_are_told_apart() {
        let checked = |millis: u64, passed: bool| {
            json!({
                "type": "checks-evaluated", "stage": "verify", "round": 1, "purpose": "checks",
                "results": [
                    { "check": "run: lint", "passed": true, "detail": "", "millis": 10 },
                    { "check": "run: test", "passed": passed, "detail": "", "millis": millis },
                ],
            })
        };
        let times = Times::of(&records(&[
            ("10:00:00", started()),
            ("10:05:00", exited("build", 1, 300_000)),
            ("10:06:00", checked(60_000, false)),
            (
                "10:06:00",
                json!({
                    "type": "stage-failed", "stage": "verify", "round": 1, "to": "build",
                    "causes": [{
                        "kind": "check-failed", "stage": "verify", "round": 1,
                        "check": "run: test", "detail": "",
                    }],
                }),
            ),
            ("10:08:00", exited("build", 2, 120_000)),
            ("10:09:00", checked(50_000, true)),
            ("10:09:30", json!({ "type": "run-done" })),
            ("11:00:00", started()),
        ]))
        .unwrap();
        assert_eq!(times.total, 570_000, "to its end, not to its last event");
        assert_eq!(times.waited, 0);
        assert_eq!(
            times.steps.into_iter().collect::<Vec<_>>(),
            [
                ("build".to_string(), 300_000),
                ("build, again".to_string(), 120_000),
                ("verify, checks".to_string(), 110_020),
            ]
        );
        assert_eq!(times.sent_back, ["verify: run: test"]);
    }

    #[test]
    fn items_open_together_are_waited_for_once() {
        let times = Times::of(&records(&[
            ("10:00:00", started()),
            ("10:01:00", opened("r.1")),
            ("10:02:00", opened("r.2")),
            ("10:03:00", answered("r.1")),
            ("10:05:00", answered("r.2")),
            ("10:10:00", opened("r.3")),
            (
                "10:11:00",
                json!({ "type": "run-failed", "reason": "stopped" }),
            ),
        ]))
        .unwrap();
        assert_eq!(times.waited, 5 * 60_000);
    }

    #[test]
    fn a_run_that_goes_on_has_no_times_yet() {
        assert_eq!(Times::of(&records(&[("10:00:00", started())])), None);
    }
}
