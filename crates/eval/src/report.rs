//! The eval's report: per task and version the numbers, the trials that did not pass, and the
//! verdict by `x-learning.accept.rule` (profile §8).

use std::fmt::Write as _;

use profile::AcceptRule;
use serde::{Deserialize, Serialize};

use crate::trial::TrialResult;

/// Lines of a failed check's output the markdown shows; `report.json` and the trial's own file
/// have more.
const MARKDOWN_LINES: usize = 15;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// The factory directory.
    pub factory: String,
    pub suite: String,
    pub stage: String,
    pub runs: u64,
    pub base: Version,
    pub head: Version,
    pub tasks: Vec<TaskRow>,
    /// Every trial, in the order they ran or were found.
    pub trials: Vec<Trial>,
    pub verdict: Verdict,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Version {
    /// As given: a commit or `WORKTREE`.
    #[serde(rename = "ref")]
    pub given: String,
    /// The commit it names; none for `WORKTREE`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The factory's name and version at that ref.
    pub factory: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRow {
    pub task: String,
    pub base: Stats,
    pub head: Stats,
}

/// One task on one version: how many trials passed, and the means of the other numbers.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Stats {
    pub trials: u64,
    pub passed: u64,
    pub pass_rate: f64,
    pub restarts: f64,
    pub escalations: f64,
    pub cost_usd: f64,
    pub turns: f64,
    pub minutes: f64,
}

impl Stats {
    pub fn of<'a>(results: impl IntoIterator<Item = &'a TrialResult>) -> Stats {
        let mut stats = Stats::default();
        for result in results {
            stats.trials += 1;
            stats.passed += u64::from(result.passed);
            stats.restarts += result.restarts as f64;
            stats.escalations += result.escalations as f64;
            stats.cost_usd += result.cost_usd;
            stats.turns += result.turns as f64;
            stats.minutes += result.minutes;
        }
        if stats.trials > 0 {
            let n = stats.trials as f64;
            stats.pass_rate = stats.passed as f64 / n;
            stats.restarts /= n;
            stats.escalations /= n;
            stats.cost_usd /= n;
            stats.turns /= n;
            stats.minutes /= n;
        }
        stats
    }
}

/// One trial as the report lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trial {
    /// `base` or `head`.
    pub version: String,
    /// Kept from an earlier call, not run now.
    pub reused: bool,
    /// The other version's trial, listed again: base and head have the same tree.
    #[serde(default)]
    pub shared: bool,
    pub result: TrialResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    /// `no-regression` or `improves`.
    pub rule: String,
    pub holds: bool,
    /// The tasks whose pass rate dropped from base to head.
    pub worse: Vec<String>,
    /// The mean of the tasks' pass rates.
    pub mean_base: f64,
    pub mean_head: f64,
}

pub fn rule_name(rule: AcceptRule) -> &'static str {
    match rule {
        AcceptRule::NoRegression => "no-regression",
        AcceptRule::Improves => "improves",
    }
}

/// Profile §8: a task got worse when its pass rate on head is lower than on base;
/// `no-regression` holds when none did, `improves` when none did and the mean of the tasks'
/// pass rates is higher. Compared as fractions, so a tie is a tie.
pub fn verdict(rule: AcceptRule, tasks: &[TaskRow]) -> Verdict {
    let worse: Vec<String> = tasks
        .iter()
        .filter(|row| {
            u128::from(row.head.passed) * u128::from(row.base.trials)
                < u128::from(row.base.passed) * u128::from(row.head.trials)
        })
        .map(|row| row.task.clone())
        .collect();
    // Every pass rate over one common denominator: the trial counts' least common multiple.
    let common = tasks
        .iter()
        .flat_map(|row| [row.base.trials, row.head.trials])
        .filter(|n| *n > 0)
        .fold(1u128, |l, n| lcm(l, u128::from(n)));
    let total = |side: fn(&TaskRow) -> &Stats| -> u128 {
        tasks
            .iter()
            .map(side)
            .filter(|s| s.trials > 0)
            .map(|s| u128::from(s.passed) * (common / u128::from(s.trials)))
            .sum()
    };
    let (base, head) = (total(|r| &r.base), total(|r| &r.head));
    let holds = worse.is_empty()
        && match rule {
            AcceptRule::NoRegression => true,
            AcceptRule::Improves => head > base,
        };
    let mean = |side: fn(&TaskRow) -> &Stats| {
        if tasks.is_empty() {
            0.0
        } else {
            tasks.iter().map(|r| side(r).pass_rate).sum::<f64>() / tasks.len() as f64
        }
    };
    Verdict {
        rule: rule_name(rule).to_string(),
        holds,
        worse,
        mean_base: mean(|r| &r.base),
        mean_head: mean(|r| &r.head),
    }
}

fn lcm(a: u128, b: u128) -> u128 {
    fn gcd(a: u128, b: u128) -> u128 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    a / gcd(a, b) * b
}

impl Report {
    /// Short and plain: read in a terminal and in a pull request.
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        let version = |v: &Version| match &v.commit {
            Some(commit) => format!("{} ({})", &commit[..commit.len().min(12)], v.factory),
            None => format!("WORKTREE ({})", v.factory),
        };
        let _ = writeln!(out, "# Eval of {}\n", self.factory);
        let _ = writeln!(
            out,
            "Base {}, head {}. Suite `{}` from stage `{}`, {} trials per task and version.\n",
            version(&self.base),
            version(&self.head),
            self.suite,
            self.stage,
            self.runs
        );
        let v = &self.verdict;
        let rates = format!(
            "mean pass rate {} → {}",
            rate(v.mean_base),
            rate(v.mean_head)
        );
        let line = if v.holds {
            format!("**Verdict: `{}` holds** ({rates}).", v.rule)
        } else if !v.worse.is_empty() {
            let worse: Vec<String> = v
                .worse
                .iter()
                .filter_map(|task| self.tasks.iter().find(|row| &row.task == task))
                .map(|row| {
                    format!(
                        "`{}` ({} → {})",
                        row.task,
                        rate(row.base.pass_rate),
                        rate(row.head.pass_rate)
                    )
                })
                .collect();
            format!(
                "**Verdict: `{}` does not hold**: worse on {} ({rates}).",
                v.rule,
                worse.join(", ")
            )
        } else {
            format!(
                "**Verdict: `{}` does not hold**: no task got worse, but the mean pass rate did not rise ({rates}).",
                v.rule
            )
        };
        let _ = writeln!(out, "{line}\n");
        let _ = writeln!(
            out,
            "| Task | Version | Passed | Restarts | Escalations | Cost (USD) | Turns | Minutes |"
        );
        let _ = writeln!(out, "|---|---|---|---|---|---|---|---|");
        for row in &self.tasks {
            for (name, s) in [("base", &row.base), ("head", &row.head)] {
                let _ = writeln!(
                    out,
                    "| {} | {name} | {}/{} ({}) | {:.1} | {:.1} | {:.2} | {:.1} | {:.1} |",
                    row.task,
                    s.passed,
                    s.trials,
                    rate(s.pass_rate),
                    s.restarts,
                    s.escalations,
                    s.cost_usd,
                    s.turns,
                    s.minutes
                );
            }
        }
        let failed: Vec<&Trial> = self.trials.iter().filter(|t| !t.result.passed).collect();
        let _ = writeln!(out, "\n## Did not pass\n");
        if failed.is_empty() {
            let _ = writeln!(out, "None.");
        }
        for trial in failed {
            let r = &trial.result;
            let kept = if trial.shared {
                " (the same trial as the other version's)"
            } else if trial.reused {
                " (reused)"
            } else {
                ""
            };
            let why = match (r.ending.as_str(), r.failed_check()) {
                ("done", Some(check)) => format!("check `{}` failed", check.check),
                ("done", None) => "no check passed".to_string(),
                (ending, _) => match &r.reason {
                    Some(reason) => format!("run {ending}: {}", one_line(reason)),
                    None => format!("run {ending}"),
                },
            };
            let _ = writeln!(
                out,
                "- {} `{}` #{}{kept}: {why}. Run: `{}`",
                trial.version,
                r.task,
                r.trial,
                r.run.display()
            );
            if let Some(output) = r.failed_check().and_then(|c| c.output.as_deref()) {
                let _ = writeln!(out, "\n  ```");
                for line in crate::trial::tail(output, MARKDOWN_LINES).lines() {
                    let _ = writeln!(out, "  {line}");
                }
                let _ = writeln!(out, "  ```\n");
            }
        }
        // Runs, not rows: a trial shared by both versions ran (or was reused) once.
        let ran = self
            .trials
            .iter()
            .filter(|t| !t.reused && !t.shared)
            .count();
        let reused: Vec<String> = self
            .trials
            .iter()
            .filter(|t| t.reused && !t.shared)
            .map(|t| format!("{} `{}` #{}", t.version, t.result.task, t.result.trial))
            .collect();
        let shared = self.trials.iter().filter(|t| t.shared).count();
        let _ = writeln!(
            out,
            "\nTrials run now: {ran}. Reused from an earlier eval: {}{}. Shared by base and head (the same tree): {shared}.",
            reused.len(),
            if reused.is_empty() {
                String::new()
            } else {
                format!(" ({})", reused.join(", "))
            }
        );
        out
    }
}

fn rate(value: f64) -> String {
    format!("{value:.2}")
}

fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 200 {
        line.chars().take(199).collect::<String>() + "…"
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AcceptRule::{Improves, NoRegression};

    fn row(task: &str, base: (u64, u64), head: (u64, u64)) -> TaskRow {
        let stats = |(passed, trials): (u64, u64)| Stats {
            trials,
            passed,
            pass_rate: passed as f64 / trials as f64,
            ..Stats::default()
        };
        TaskRow {
            task: task.into(),
            base: stats(base),
            head: stats(head),
        }
    }

    /// (rule, rows, holds, worse)
    #[test]
    fn the_rules_as_profile_8_defines_them() {
        let cases: Vec<(AcceptRule, Vec<TaskRow>, bool, Vec<&str>)> = vec![
            // A tie everywhere.
            (NoRegression, vec![row("a", (3, 5), (3, 5))], true, vec![]),
            (Improves, vec![row("a", (3, 5), (3, 5))], false, vec![]),
            // One task worse, the other better, the mean higher: still worse.
            (
                NoRegression,
                vec![row("a", (5, 5), (4, 5)), row("b", (0, 5), (5, 5))],
                false,
                vec!["a"],
            ),
            (
                Improves,
                vec![row("a", (5, 5), (4, 5)), row("b", (0, 5), (5, 5))],
                false,
                vec!["a"],
            ),
            // Better on one, a tie on the other.
            (
                NoRegression,
                vec![row("a", (2, 5), (3, 5)), row("b", (5, 5), (5, 5))],
                true,
                vec![],
            ),
            (
                Improves,
                vec![row("a", (2, 5), (3, 5)), row("b", (5, 5), (5, 5))],
                true,
                vec![],
            ),
            // All worse.
            (
                NoRegression,
                vec![row("a", (1, 3), (0, 3)), row("b", (3, 3), (2, 3))],
                false,
                vec!["a", "b"],
            ),
            // Different trial counts: 2/3 against 4/6 is a tie, 2/3 against 3/6 is worse.
            (NoRegression, vec![row("a", (2, 3), (4, 6))], true, vec![]),
            (Improves, vec![row("a", (2, 3), (4, 6))], false, vec![]),
            (
                NoRegression,
                vec![row("a", (2, 3), (3, 6))],
                false,
                vec!["a"],
            ),
            // Thirds that sum to a whole are a tie, not a float that is a hair above.
            (
                Improves,
                vec![
                    row("a", (1, 3), (1, 3)),
                    row("b", (1, 3), (1, 3)),
                    row("c", (1, 3), (1, 3)),
                ],
                false,
                vec![],
            ),
        ];
        for (rule, rows, holds, worse) in cases {
            let verdict = verdict(rule, &rows);
            assert_eq!(verdict.holds, holds, "{rule:?} {rows:?}");
            assert_eq!(verdict.worse, worse, "{rule:?} {rows:?}");
            assert_eq!(verdict.rule, rule_name(rule));
        }
    }

    #[test]
    fn the_means_are_of_the_tasks_pass_rates() {
        let v = verdict(
            NoRegression,
            &[row("a", (1, 2), (2, 2)), row("b", (0, 2), (0, 2))],
        );
        assert_eq!(v.mean_base, 0.25);
        assert_eq!(v.mean_head, 0.5);
    }
}
