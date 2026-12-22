//! One trial (DESIGN §7, profile §11): its identity, its result, and what the eval does in the
//! product's clone before and after the run.

use std::fs;
use std::path::{Path, PathBuf};

use profile::{Check, Factory, HiddenTests};
use runtime::{
    CommandRequest, Commands, Ending, Findings, Isolation, ItemKind, RefReview, Review,
    StartDocuments, Store,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::git::{git, holds};
use crate::version::{frame, hex};

/// Lines of a failed check's output a result keeps.
const OUTPUT_LINES: usize = 60;

/// Everything a trial's outcome depends on that the eval can name: what the run reads of the
/// factory, the task's file, its hidden tests, the stage it enters at, the starting commit and
/// the trial's number.
pub(crate) struct Identity<'a> {
    pub version: &'a str,
    pub task_file: &'a [u8],
    pub hidden_tests: Option<&'a str>,
    pub stage: &'a str,
    pub commit: &'a str,
    pub number: u64,
}

impl Identity<'_> {
    pub(crate) fn hash(&self) -> String {
        let mut hasher = Sha256::new();
        frame(&mut hasher, b"factory-eval-trial-1");
        frame(&mut hasher, self.version.as_bytes());
        frame(&mut hasher, self.task_file);
        frame(&mut hasher, self.hidden_tests.unwrap_or("").as_bytes());
        frame(&mut hasher, self.stage.as_bytes());
        frame(&mut hasher, self.commit.as_bytes());
        frame(&mut hasher, &self.number.to_be_bytes());
        hex(&hasher.finalize())
    }
}

/// One trial's result: `trials/<identity>.json` under `--out`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrialResult {
    pub identity: String,
    pub task: String,
    /// 1 to `runs`.
    pub trial: u64,
    /// The factory's name and version the run had.
    pub factory: String,
    pub passed: bool,
    /// `done`, `failed` or `escalated`.
    pub ending: String,
    /// Why the run failed, or what it waits for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Starts of a stage after its first.
    pub restarts: u64,
    pub escalations: u64,
    pub cost_usd: f64,
    pub turns: u64,
    pub minutes: f64,
    /// `x-check`'s checks, run only for a run that is done.
    pub checks: Vec<CheckOutcome>,
    /// What each stage start was given.
    pub addons: Vec<StartAddons>,
    /// What the run's reviews found, and what could have caught it. A result from before it was
    /// counted has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub findings: Option<Findings>,
    /// The product's clone the run ran in.
    pub clone: PathBuf,
    /// The run's directory: its events, state and `result.md`.
    pub run: PathBuf,
    /// The confinement the run and its checks had. A result from before it was recorded has
    /// none, and is never reused.
    #[serde(default)]
    pub isolation: Option<Isolation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckOutcome {
    pub check: String,
    pub passed: bool,
    /// The last lines of its output, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartAddons {
    pub stage: String,
    pub round: u64,
    pub launch: u64,
    pub addons: Vec<String>,
    /// The product's documents. None in a factory without `x-documents`, and in a result from
    /// before it was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documents: Option<StartDocuments>,
}

impl TrialResult {
    /// The first check that failed.
    pub fn failed_check(&self) -> Option<&CheckOutcome> {
        self.checks.iter().find(|check| !check.passed)
    }
}

/// Clones `source` into `clone` at `commit`, with no remote, as a fresh start: whatever an
/// earlier attempt left there goes. The clone commits as `source` does.
pub(crate) fn clone(source: &Path, commit: &str, clone: &Path) -> Result<(), String> {
    if clone.exists() {
        fs::remove_dir_all(clone).map_err(|e| format!("{}: {e}", clone.display()))?;
    }
    let parent = clone.parent().ok_or("a clone needs a parent folder")?;
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    // `--local` keeps the object format, so a SHA-256 repository clones as one.
    git(
        parent,
        &[
            "clone",
            "--local",
            "--no-checkout",
            "--quiet",
            "--",
            &source.to_string_lossy(),
            &clone.to_string_lossy(),
        ],
    )?;
    // A trial can't push what has nowhere to go.
    git(clone, &["remote", "remove", "origin"])?;
    git(clone, &["checkout", "--quiet", "--detach", commit])?;
    for key in ["user.name", "user.email"] {
        if let Ok(value) = git(source, &["config", key]) {
            git(clone, &["config", key, value.trim()])?;
        }
    }
    Ok(())
}

/// Commits what `factory sync` wrote under `.claude/`, as a person does after a sync.
pub(crate) fn commit_sync(clone: &Path, what: &str) -> Result<(), String> {
    git(clone, &["add", "--", ".claude"])?;
    if !holds(clone, &["diff", "--cached", "--quiet"])? {
        git(
            clone,
            &["commit", "--quiet", "-m", &format!("factory sync {what}")],
        )?;
    }
    Ok(())
}

/// What the reviews of the run of `factory` in `run_dir` found, by the log its clone holds.
pub(crate) fn findings(
    run_dir: &Path,
    factory: &Factory,
    clone: &Path,
) -> Result<Findings, String> {
    let run = Store::open(run_dir).state().map_err(|e| e.to_string())?.id;
    let log = RefReview::new(clone, &run)
        .and_then(|review| review.read())
        .map_err(|e| format!("the review of {run}: {e}"))?;
    Ok(Findings::of(factory, &log))
}

/// How the run in `run_dir` ended, with its numbers; the checks are added by [`check`], what was
/// found by [`findings`].
pub(crate) fn read_run(
    run_dir: &Path,
    task: &str,
    number: u64,
    identity: &str,
    clone: &Path,
) -> Result<(TrialResult, Option<String>), String> {
    let store = Store::open(run_dir);
    let state = store.state().map_err(|e| e.to_string())?;
    let records = store.events().map_err(|e| e.to_string())?;
    let numbers = runtime::numbers(&state, &records);
    let (ending, reason) = match &numbers.ending {
        Ending::Done => ("done", None),
        Ending::Failed => ("failed", state.failure.clone()),
        Ending::Waiting(kinds) => {
            let what: Vec<&str> = kinds
                .iter()
                .map(|kind| match kind {
                    ItemKind::Gate => "a gate",
                    ItemKind::Question => "a question",
                    ItemKind::Escalation => "the escalation gate",
                })
                .collect();
            ("escalated", Some(format!("waits for {}", what.join(", "))))
        }
        Ending::Running => {
            return Err(format!(
                "the run in {} neither ended nor waits for a person",
                run_dir.display()
            ));
        }
    };
    let branch = (ending == "done").then(|| state.branch.clone());
    Ok((
        TrialResult {
            identity: identity.to_string(),
            task: task.to_string(),
            trial: number,
            factory: format!("{} {}", state.factory.name, state.factory.version),
            passed: false,
            ending: ending.to_string(),
            reason,
            restarts: numbers.restarts,
            escalations: numbers.escalations,
            cost_usd: numbers.spent.usd,
            turns: numbers.spent.turns,
            minutes: numbers.minutes,
            checks: Vec::new(),
            addons: numbers
                .addons
                .into_iter()
                .map(|a| StartAddons {
                    stage: a.stage,
                    round: a.round,
                    launch: a.launch,
                    addons: a.addons,
                    documents: a.documents,
                })
                .collect(),
            findings: None,
            clone: clone.to_path_buf(),
            run: run_dir.to_path_buf(),
            isolation: Some(state.isolation.clone()),
        },
        branch,
    ))
}

/// For a run that is done: its branch checked out in the clone (the driver removed its
/// worktree), the hidden tests copied in from `head`, then every check run there with the
/// runtime's check runner. Whether every check passed.
pub(crate) fn check(
    clone: &Path,
    branch: &str,
    hidden: Option<(&HiddenTests, &Path)>,
    checks: &[Check],
    commands: &dyn Commands,
) -> Result<Vec<CheckOutcome>, String> {
    // A run that changed nothing has no branch left: the work is the commit it started from.
    if holds(
        clone,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )? {
        git(clone, &["checkout", "--quiet", branch])?;
    }
    if let Some((tests, head)) = hidden {
        copy_dir(&head.join(&tests.from), &clone.join(&tests.to))?;
    }
    let mut outcomes = Vec::new();
    for check in checks {
        let Check::Run { command, timeout } = check else {
            return Err("a task's x-check holds a check that is not `run`".into());
        };
        let result = commands
            .run(&CommandRequest {
                command: command.clone(),
                timeout: *timeout,
                worktree: clone.to_path_buf(),
                ..CommandRequest::default()
            })
            .map_err(|e| format!("check `{command}` could not run: {e}"))?;
        outcomes.push(CheckOutcome {
            check: command.clone(),
            passed: result.passed,
            output: (!result.passed).then(|| tail(&result.output, OUTPUT_LINES)),
        });
    }
    Ok(outcomes)
}

/// The clone keeps the run's records and its history, not its build output: every untracked
/// and ignored file but `.factory/` goes, and in a worktree a run left behind, every ignored
/// one.
pub(crate) fn clean(clone: &Path, run_dir: Option<&Path>) -> Result<(), String> {
    git(clone, &["clean", "-q", "-f", "-d", "-x", "-e", ".factory"])?;
    let Some(run_dir) = run_dir else {
        return Ok(());
    };
    let worktree = run_dir.join("worktree");
    if worktree.join(".git").exists() {
        git(&worktree, &["clean", "-q", "-f", "-d", "-X"])?;
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", from.display()))?;
        let target = to.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)
                .map_err(|e| format!("{}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

pub(crate) fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(version: &str, task: &[u8], hidden: Option<&str>, number: u64) -> String {
        Identity {
            version,
            task_file: task,
            hidden_tests: hidden,
            stage: "prepare",
            commit: "abc",
            number,
        }
        .hash()
    }

    #[test]
    fn every_part_of_the_identity_counts() {
        let first = identity("v1", b"task", Some("h1"), 1);
        assert_eq!(first, identity("v1", b"task", Some("h1"), 1));
        assert_eq!(first.len(), 64);
        for other in [
            identity("v2", b"task", Some("h1"), 1),
            identity("v1", b"task2", Some("h1"), 1),
            identity("v1", b"task", Some("h2"), 1),
            identity("v1", b"task", None, 1),
            identity("v1", b"task", Some("h1"), 2),
        ] {
            assert_ne!(other, first);
        }
        let stage = Identity {
            stage: "build",
            ..Identity {
                version: "v1",
                task_file: b"task",
                hidden_tests: Some("h1"),
                stage: "prepare",
                commit: "abc",
                number: 1,
            }
        };
        assert_ne!(stage.hash(), first);
    }

    /// A run ends `failed` only when a person stops it at an escalation, which a trial never
    /// does; the run here is written as one that did.
    #[test]
    fn a_failed_run_is_a_result_that_did_not_pass() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../cli/tests/fixtures/eval-factory");
        let factory = profile::load(&fixture).factory.expect("the fixture loads");
        let runs = std::env::temp_dir().join(format!("eval-failed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&runs);
        let store = runtime::create(
            &runs,
            &runtime::NewRun {
                id: "run-1",
                factory: &factory,
                factory_ref: "fixture",
                input: "Build it.",
                input_file: None,
                ticket: None,
                branch: "factory/run-1",
                started_from: None,
                keep: None,
                entry: Some("build"),
                isolation: None,
            },
            &runtime::SystemClock,
        )
        .unwrap();
        let events = store.dir().join("events.jsonl");
        let mut text = fs::read_to_string(&events).unwrap();
        text.push_str(
            "{\"at\":\"2026-12-21T10:00:00Z\",\"type\":\"run-failed\",\"reason\":\"stopped by a human at escalation run-1.1\"}\n",
        );
        fs::write(&events, text).unwrap();

        let (result, branch) = read_run(store.dir(), "one", 2, "id", Path::new("/clone")).unwrap();
        assert_eq!(result.ending, "failed");
        assert!(!result.passed);
        assert_eq!(
            result.reason.as_deref(),
            Some("stopped by a human at escalation run-1.1")
        );
        assert_eq!(result.trial, 2);
        assert_eq!(result.factory, "eval-factory 1.0.0");
        assert_eq!(branch, None, "no checks for a run that failed");
        fs::remove_dir_all(&runs).unwrap();
    }

    #[test]
    fn what_a_start_was_given_reads_with_and_without_documents() {
        let old = r#"{"stage":"build","round":1,"launch":1,"addons":["factory/a.md"]}"#;
        let start: StartAddons = serde_json::from_str(old).unwrap();
        assert_eq!(start.documents, None);
        assert_eq!(serde_json::to_string(&start).unwrap(), old);
        let new = r#"{"stage":"build","round":1,"launch":1,"addons":[],"documents":{"given":["GLOSSARY.md"],"left_out":["docs/long.md"]}}"#;
        let start: StartAddons = serde_json::from_str(new).unwrap();
        assert_eq!(start.documents.as_ref().unwrap().given, ["GLOSSARY.md"]);
        assert_eq!(serde_json::to_string(&start).unwrap(), new);
    }

    #[test]
    fn a_tail_keeps_the_last_lines() {
        assert_eq!(tail("a\nb\nc\n", 2), "b\nc");
        assert_eq!(tail("a", 5), "a");
    }
}
