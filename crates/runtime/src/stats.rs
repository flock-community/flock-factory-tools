//! What runs took and cost, per agent and per stage, from their events. An agent can have several
//! stages, and both ways of counting come to the same sum.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::event::{Event, Record};
use crate::seam::Tokens;
use crate::state::{Cause, Outcome};
use crate::times::{millis, waited};

/// The stage under which the foreman's choices are counted.
pub const CHOOSING: &str = "(choosing)";

/// What the starts of one agent, or in one stage, came to. Only starts that have ended count.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Share {
    /// The agent or the stage.
    pub name: String,
    /// How many starts.
    pub starts: u64,
    /// How many of them failed by themselves: not those a check sent back.
    pub failed: u64,
    /// Their time together.
    pub millis: u64,
    /// The costs that were recorded; `None` when none was.
    pub cost_usd: Option<f64>,
    /// Starts without a recorded cost: the sum is a lower bound.
    pub without_cost: u64,
    /// The turns that were recorded.
    pub turns: Option<u64>,
    /// The tokens that were recorded.
    pub tokens: Option<Tokens>,
    /// Starts without recorded tokens.
    pub without_tokens: u64,
}

/// A stage's share, with what only a stage has.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StageShare {
    /// Its worker's starts.
    #[serde(flatten)]
    pub share: Share,
    /// Its rounds, over all runs.
    pub rounds: u64,
    /// The time of its analysers and checks.
    pub check_millis: u64,
    /// What sent work back from it, and how often.
    pub sent_back: BTreeMap<String, u64>,
}

/// The numbers of one run, or of several together.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stats {
    /// How many runs.
    pub runs: u64,
    /// From each run's creation to its end, or to the look.
    pub millis: u64,
    /// How much of that waited for a person. It is in no agent's or stage's time.
    pub waited_millis: u64,
    /// Per agent, in the order they first started.
    pub agents: Vec<Share>,
    /// Per stage, in the order they first started.
    pub stages: Vec<StageShare>,
}

impl Share {
    fn add(&mut self, other: &Share) {
        self.starts += other.starts;
        self.failed += other.failed;
        self.millis += other.millis;
        self.without_cost += other.without_cost;
        self.without_tokens += other.without_tokens;
        self.cost_usd = both(self.cost_usd, other.cost_usd, |a, b| a + b);
        self.turns = both(self.turns, other.turns, |a, b| a + b);
        self.tokens = both(self.tokens, other.tokens, |a, b| a + b);
    }

    /// The sum of several, under `name`.
    pub fn sum<'a>(name: &str, shares: impl Iterator<Item = &'a Share>) -> Share {
        let mut sum = Share {
            name: name.to_string(),
            ..Share::default()
        };
        shares.for_each(|share| sum.add(share));
        sum
    }
}

fn both<T>(a: Option<T>, b: Option<T>, add: fn(T, T) -> T) -> Option<T> {
    match (a, b) {
        (Some(a), Some(b)) => Some(add(a, b)),
        (a, b) => a.or(b),
    }
}

impl Stats {
    /// Of one run; `now`, in milliseconds since the epoch, ends one that goes on.
    pub fn of(records: &[Record], now: u64) -> Stats {
        let at = |record: &Record| millis(&record.at);
        let end = |r: &&Record| matches!(r.event, Event::RunDone | Event::RunFailed { .. });
        let until = records.iter().find(end).and_then(at).unwrap_or(now);
        let began = records.first().and_then(at).unwrap_or(until);
        let mut stats = Stats {
            runs: 1,
            millis: until.saturating_sub(began),
            waited_millis: waited(records, until),
            ..Stats::default()
        };
        // Who works in a stage, and since when; the foreman's choices by their session.
        let mut started: BTreeMap<&str, (&str, Option<u64>)> = BTreeMap::new();
        for record in records {
            match &record.event {
                Event::StageStarted {
                    stage,
                    worker,
                    round,
                    ..
                } => {
                    started.insert(stage, (worker, at(record)));
                    let stage = stats.stage(stage);
                    stage.rounds = stage.rounds.max(*round);
                }
                Event::ChoiceStarted {
                    worker, session, ..
                } => {
                    started.insert(session, (worker, at(record)));
                }
                Event::WorkerExited {
                    stage,
                    cost_usd,
                    turns,
                    tokens,
                    millis,
                    outcome,
                    ..
                } => {
                    let start = started.get(stage.as_str()).copied();
                    let failed = matches!(outcome, Outcome::Failed { .. });
                    let took = millis.or_else(|| since(start, at(record)));
                    let share = one(failed, took, *cost_usd, *turns, *tokens);
                    stats.count(start.map(|(worker, _)| worker), stage, &share);
                }
                Event::ChoiceExited {
                    session,
                    cost_usd,
                    turns,
                    tokens,
                    millis,
                    accepted,
                    interrupted,
                    ..
                } => {
                    let start = started.get(session.as_str()).copied();
                    let failed = !accepted && !interrupted;
                    let took = millis.or_else(|| since(start, at(record)));
                    let share = one(failed, took, *cost_usd, *turns, *tokens);
                    stats.count(start.map(|(worker, _)| worker), CHOOSING, &share);
                }
                Event::AnalysersRan {
                    stage, analysers, ..
                } => {
                    let took: u64 = analysers.iter().filter_map(|a| a.millis).sum();
                    stats.stage(stage).check_millis += took;
                }
                Event::ChecksEvaluated {
                    stage: Some(stage),
                    results,
                    ..
                } => {
                    let took: u64 = results.iter().filter_map(|r| r.millis).sum();
                    stats.stage(stage).check_millis += took;
                }
                Event::StageFailed { stage, causes, .. } => {
                    let why = causes.first().map_or("", |cause| match cause {
                        Cause::CheckFailed { check, .. } | Cause::RequireFailed { check, .. } => {
                            check
                        }
                        _ => "its worker failed",
                    });
                    let back = &mut stats.stage(stage).sent_back;
                    *back.entry(why.to_string()).or_default() += 1;
                }
                _ => {}
            }
        }
        stats
    }

    /// With another run's.
    pub fn add(&mut self, other: &Stats) {
        self.runs += other.runs;
        self.millis += other.millis;
        self.waited_millis += other.waited_millis;
        for share in &other.agents {
            self.agent(&share.name).add(share);
        }
        for theirs in &other.stages {
            let stage = self.stage(&theirs.share.name);
            stage.share.add(&theirs.share);
            stage.rounds += theirs.rounds;
            stage.check_millis += theirs.check_millis;
            for (why, times) in &theirs.sent_back {
                *stage.sent_back.entry(why.clone()).or_default() += times;
            }
        }
    }

    fn count(&mut self, worker: Option<&str>, stage: &str, share: &Share) {
        self.agent(worker.unwrap_or("unknown")).add(share);
        self.stage(stage).share.add(share);
    }

    fn agent(&mut self, name: &str) -> &mut Share {
        let at = self.agents.iter().position(|share| share.name == name);
        let at = at.unwrap_or_else(|| {
            self.agents.push(Share::sum(name, std::iter::empty()));
            self.agents.len() - 1
        });
        &mut self.agents[at]
    }

    fn stage(&mut self, name: &str) -> &mut StageShare {
        let at = self.stages.iter().position(|s| s.share.name == name);
        let at = at.unwrap_or_else(|| {
            self.stages.push(StageShare {
                share: Share::sum(name, std::iter::empty()),
                ..StageShare::default()
            });
            self.stages.len() - 1
        });
        &mut self.stages[at]
    }
}

fn since(start: Option<(&str, Option<u64>)>, at: Option<u64>) -> Option<u64> {
    Some(at?.saturating_sub(start?.1?))
}

fn one(
    failed: bool,
    millis: Option<u64>,
    cost_usd: Option<f64>,
    turns: Option<u64>,
    tokens: Option<Tokens>,
) -> Share {
    Share {
        name: String::new(),
        starts: 1,
        failed: failed.into(),
        millis: millis.unwrap_or(0),
        cost_usd,
        without_cost: cost_usd.is_none().into(),
        turns,
        tokens,
        without_tokens: tokens.is_none().into(),
    }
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

    fn started(stage: &str, worker: &str, round: u64) -> Value {
        json!({
            "type": "stage-started", "stage": stage, "worker": worker, "round": round,
            "launch": 1, "session": format!("{stage}-{round}"), "mode": "start",
        })
    }

    fn exited(stage: &str, round: u64, millis: Option<u64>, more: Value) -> Value {
        let mut event = json!({
            "type": "worker-exited", "stage": stage, "round": round, "launch": 1,
            "session": format!("{stage}-{round}"), "exit_code": 0, "is_error": false,
            "timed_out": false, "cost_usd": 0.5, "turns": 4, "millis": millis,
            "command_line": null, "outcome": { "status": "done", "summary": "" },
        });
        for (name, value) in more.as_object().unwrap() {
            event[name] = value.clone();
        }
        event
    }

    fn run() -> Vec<Record> {
        let tokens = json!({ "input": 10, "cache_write": 20, "cache_read": 300, "output": 5 });
        records(&[
            ("10:00:00", started("tests", "qa", 1)),
            ("10:00:00", started("build", "builder", 1)),
            (
                "10:10:00",
                exited("tests", 1, Some(120_000), json!({ "tokens": tokens })),
            ),
            ("10:10:00", exited("build", 1, None, json!({}))),
            ("10:10:00", started("check", "qa", 1)),
            (
                "10:11:00",
                exited("check", 1, Some(60_000), json!({ "tokens": tokens })),
            ),
            (
                "10:12:00",
                json!({
                    "type": "checks-evaluated", "stage": "check", "round": 1, "purpose": "checks",
                    "results": [{ "check": "run: t", "passed": false, "detail": "", "millis": 60_000 }],
                }),
            ),
            (
                "10:12:00",
                json!({
                    "type": "stage-failed", "stage": "check", "round": 1, "to": "build",
                    "causes": [{
                        "kind": "check-failed", "stage": "check", "round": 1, "check": "run: t",
                        "detail": "",
                    }],
                }),
            ),
            ("10:12:00", started("build", "builder", 2)),
            (
                "10:13:00",
                exited(
                    "build",
                    2,
                    Some(60_000),
                    json!({
                        "cost_usd": null,
                        "outcome": { "status": "failed", "reason": "no result" },
                    }),
                ),
            ),
        ])
    }

    fn at(time: &str) -> u64 {
        millis(&format!("2026-12-24T{time}Z")).unwrap()
    }

    #[test]
    fn agents_and_stages_come_to_the_same_sum() {
        let stats = Stats::of(&run(), at("10:20:00"));
        assert_eq!(stats.millis, 20 * 60_000);
        let names = |shares: &[Share]| -> Vec<String> {
            shares.iter().map(|share| share.name.clone()).collect()
        };
        assert_eq!(names(&stats.agents), ["qa", "builder"]);
        let stages: Vec<Share> = stats.stages.iter().map(|s| s.share.clone()).collect();
        assert_eq!(names(&stages), ["tests", "build", "check"]);
        assert_eq!(
            Share::sum("all", stats.agents.iter()),
            Share::sum("all", stages.iter())
        );

        let qa = &stats.agents[0];
        assert_eq!((qa.starts, qa.failed, qa.millis), (2, 0, 180_000));
        assert_eq!(qa.tokens.unwrap().cache_read, 600);
        let builder = &stats.agents[1];
        assert_eq!((builder.starts, builder.failed), (2, 1));
        assert_eq!(
            builder.millis, 660_000,
            "from its start where it named none"
        );
        assert_eq!((builder.cost_usd, builder.without_cost), (Some(0.5), 1));
        assert_eq!((builder.tokens, builder.without_tokens), (None, 2));

        let check = &stats.stages[2];
        assert_eq!(check.check_millis, 60_000);
        assert_eq!(check.sent_back["run: t"], 1);
        assert_eq!(stats.stages[1].rounds, 2);
    }

    #[test]
    fn runs_add_up() {
        let one = Stats::of(&run(), at("10:20:00"));
        let mut two = Stats::default();
        two.add(&one);
        two.add(&one);
        assert_eq!((two.runs, two.millis), (2, 2 * one.millis));
        assert_eq!(two.agents[0].starts, 4);
        assert_eq!(two.agents[0].tokens.unwrap().input, 40);
        assert_eq!(two.stages[2].sent_back["run: t"], 2);
        assert_eq!(two.stages[1].rounds, 4);
    }
}
