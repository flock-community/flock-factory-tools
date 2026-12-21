//! The ground check (DESIGN §7): a task's checks at its starting commit, without the hidden
//! tests, in the trials' confinement, before any trial of it spends. When they fail no worker
//! has run, so the fault is the environment's or the task's, and the eval stops.

use std::path::Path;

use profile::Check;
use runtime::{CommandRequest, Commands, Isolation};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::trial::{self, tail};
use crate::version::{frame, hex};

/// Lines of a failing ground check's output the eval prints.
const OUTPUT_LINES: usize = 30;

/// A ground check that passed: `ground/<identity>.json` under `--out`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ground {
    pub task: String,
    pub commit: String,
    pub checks: Vec<String>,
    pub isolation: Isolation,
}

/// What the ground's outcome depends on: the task's file (its checks among it), the starting
/// commit, the checks as run and the confinement.
pub(crate) fn identity(
    task_file: &[u8],
    commit: &str,
    checks: &[Check],
    isolation: &Isolation,
) -> String {
    let mut hasher = Sha256::new();
    frame(&mut hasher, b"factory-eval-ground-1");
    frame(&mut hasher, task_file);
    frame(&mut hasher, commit.as_bytes());
    for check in checks {
        if let Check::Run { command, timeout } = check {
            frame(&mut hasher, command.as_bytes());
            frame(&mut hasher, &timeout.unwrap_or(0).to_be_bytes());
        }
    }
    let isolation = serde_json::to_vec(isolation).unwrap_or_default();
    frame(&mut hasher, &isolation);
    hex(&hasher.finalize())
}

/// One task's ground, as the eval asks for it.
pub(crate) struct Task<'a> {
    pub slug: &'a str,
    pub repo: &'a Path,
    pub commit: &'a str,
    pub file: &'a [u8],
    pub checks: &'a [Check],
}

/// Checks `task`'s ground unless a passing check of the same identity is kept (and `fresh`
/// is not set). `Ok(true)` when it ran now; the stop message when a check failed.
pub(crate) fn check(
    task: &Task<'_>,
    isolation: &Isolation,
    commands: &dyn Commands,
    out: &Path,
    fresh: bool,
) -> Result<bool, String> {
    let id = identity(task.file, task.commit, task.checks, isolation);
    let kept = out.join("ground").join(format!("{id}.json"));
    if !fresh && kept.is_file() {
        return Ok(false);
    }
    let clone = out.join("ground").join(&id);
    trial::clone(task.repo, task.commit, &clone)?;
    let failed = run(&clone, task.checks, commands);
    // Like a trial's: the build output goes, whatever the outcome.
    trial::clean(&clone, None)?;
    match failed? {
        None => {
            let ground = Ground {
                task: task.slug.to_string(),
                commit: task.commit.to_string(),
                checks: task
                    .checks
                    .iter()
                    .filter_map(|c| match c {
                        Check::Run { command, .. } => Some(command.clone()),
                        _ => None,
                    })
                    .collect(),
                isolation: isolation.clone(),
            };
            let json = serde_json::to_string_pretty(&ground).map_err(|e| e.to_string())?;
            crate::write(&kept, &(json + "\n")).map_err(|stop| stop.0)?;
            Ok(true)
        }
        Some((command, output)) => Err(failure(task, &command, &output, isolation, &clone)),
    }
}

/// The first check that failed, with its output; `None` when all passed.
fn run(
    clone: &Path,
    checks: &[Check],
    commands: &dyn Commands,
) -> Result<Option<(String, String)>, String> {
    for check in checks {
        let Check::Run { command, timeout } = check else {
            continue;
        };
        let result = commands
            .run(&CommandRequest {
                command: command.clone(),
                timeout: *timeout,
                worktree: clone.to_path_buf(),
                ..CommandRequest::default()
            })
            .map_err(|e| format!("check `{command}` could not run: {e}"))?;
        if !result.passed {
            return Ok(Some((command.clone(), result.output)));
        }
    }
    Ok(None)
}

/// The kind, the writable and private folders and the variable names, as the eval was given them.
pub(crate) fn describe(isolation: &Isolation) -> String {
    let mut text = isolation.describe();
    if isolation.kind == runtime::IsolationKind::Bwrap && !isolation.env.is_empty() {
        text.push_str(&format!(", env: {}", isolation.env.join(", ")));
    }
    text
}

fn failure(
    task: &Task<'_>,
    command: &str,
    output: &str,
    isolation: &Isolation,
    clone: &Path,
) -> String {
    let mut text = format!(
        "task `{}` does not pass its own checks at its starting commit {}, before any worker ran: the fault is in this environment or in the task, not in the factory, so no trial was run.\nCheck `{command}` failed in {}; the end of its output:\n",
        task.slug,
        task.commit,
        clone.display()
    );
    let end = tail(output, OUTPUT_LINES);
    if end.trim().is_empty() {
        text.push_str("  | (it printed nothing)\n");
    }
    for line in end.lines() {
        text.push_str(&format!("  | {line}\n"));
    }
    text.push_str(&format!(
        "Isolation: {}.\nGive the build what it needs (`--writable`, `--env`) or fix the task, then run the eval again",
        describe(isolation)
    ));
    text.push_str(if isolation.kind == runtime::IsolationKind::Bwrap {
        "; `--isolation none` shows whether the confinement is the cause."
    } else {
        "."
    });
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::IsolationKind;

    #[test]
    fn the_confinement_is_part_of_the_grounds_identity() {
        let checks = vec![Check::Run {
            command: "./gradlew check".into(),
            timeout: None,
        }];
        let none = Isolation::default();
        let bwrap = Isolation {
            kind: IsolationKind::Bwrap,
            ..Isolation::default()
        };
        let gradle = Isolation {
            writable: vec!["/root/.gradle".into()],
            ..bwrap.clone()
        };
        let chrome = Isolation {
            env: vec!["CHROME_BIN".into()],
            ..bwrap.clone()
        };
        let private = Isolation {
            private: vec!["/root/.gradle/daemon".into()],
            ..gradle.clone()
        };
        let first = identity(b"task", "abc", &checks, &none);
        assert_ne!(
            identity(b"task", "abc", &checks, &private),
            identity(b"task", "abc", &checks, &gradle)
        );
        assert_eq!(first, identity(b"task", "abc", &checks, &none));
        for other in [
            identity(b"task", "abc", &checks, &bwrap),
            identity(b"task", "abc", &checks, &gradle),
            identity(b"task", "abc", &checks, &chrome),
            identity(b"task2", "abc", &checks, &none),
            identity(b"task", "abd", &checks, &none),
            identity(b"task", "abc", &[], &none),
        ] {
            assert_ne!(other, first);
        }
        assert_eq!(
            describe(&Isolation {
                env: chrome.env,
                ..private
            }),
            "bwrap, writable: /root/.gradle, private: /root/.gradle/daemon, env: CHROME_BIN"
        );
    }

    #[test]
    fn a_failure_names_the_task_the_check_its_output_and_the_confinement() {
        let task = Task {
            slug: "sr-2-paths",
            repo: Path::new("/repo"),
            commit: "abc",
            file: b"",
            checks: &[],
        };
        let isolation = Isolation {
            kind: IsolationKind::Bwrap,
            writable: vec!["/root/.gradle".into()],
            env: vec!["CHROME_BIN".into()],
            ..Isolation::default()
        };
        let text = failure(
            &task,
            "./gradlew check",
            "> Task :frontend:yarn\nerror Error: EACCES: permission denied, open '/root/.npmrc'\n",
            &isolation,
            Path::new("/out/ground/x"),
        );
        assert_eq!(
            text,
            "task `sr-2-paths` does not pass its own checks at its starting commit abc, before any worker ran: the fault is in this environment or in the task, not in the factory, so no trial was run.
Check `./gradlew check` failed in /out/ground/x; the end of its output:
  | > Task :frontend:yarn
  | error Error: EACCES: permission denied, open '/root/.npmrc'
Isolation: bwrap, writable: /root/.gradle, env: CHROME_BIN.
Give the build what it needs (`--writable`, `--env`) or fix the task, then run the eval again; `--isolation none` shows whether the confinement is the cause."
        );
    }
}
