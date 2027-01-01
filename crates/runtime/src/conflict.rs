//! A finished run whose work can't be merged any more, since the branch it goes to changed the same
//! code (DESIGN §3): that branch is merged into the run's own, and the run goes on where the work
//! was written, as after a failed check.

use std::path::Path;
use std::process::{Command, Stdio};

use profile::{Factory, Stage};

use crate::error::Error;
use crate::event::{Event, Record};
use crate::git::{GitWorkspace, git};
use crate::process::unlocated;
use crate::seam::{Clock, Processes, SeamError, SeamResult, Workspace, WriteRules};
use crate::state::{Conflict, RunState, Status};
use crate::store::Store;

/// How often a run is sent back for a conflict; after that a person looks at it.
pub const CONFLICTS: usize = 3;

/// The branch a run's work goes to, as it is now.
#[derive(Debug, Clone, Copy)]
pub struct Moved<'a> {
    /// Its name.
    pub branch: &'a str,
    /// Its latest commit.
    pub commit: &'a str,
}

/// What git makes of a merge that it can't finish.
struct Unfinished {
    /// The merged files; those that conflict have both sides, between markers.
    tree: String,
    paths: Vec<String>,
    /// What git says about each.
    says: String,
}

/// Merges `onto` into the branch of a finished run and opens the run again, at the stage that is to
/// solve what conflicts; the next `resume` goes on from there. Refused when the run was sent back
/// [`CONFLICTS`] times, and when no worker of it may change one of the files.
pub fn send_back(
    store: &Store,
    repo: &Path,
    factory: &Factory,
    rules: &dyn WriteRules,
    onto: Moved<'_>,
    processes: &dyn Processes,
    clock: &dyn Clock,
) -> Result<Conflict, Error> {
    let state = store.state()?;
    if let Some(again) = &state.again {
        return Err(Error::Refused(again.not_continued(&state.id)));
    }
    let _lock = store.lock(processes, true)?;
    let mut state = store.state()?;
    let (Status::Done, true, Some(head)) = (state.status, state.published, state.head.clone())
    else {
        return Err(Error::Refused(format!("run {} is not done", state.id)));
    };
    if state.conflicts.len() >= CONFLICTS {
        return Err(Error::Refused(format!(
            "it was sent back for a conflict {CONFLICTS} times already"
        )));
    }
    let failed = |source: SeamError| Error::Seam {
        seam: "workspace",
        source,
    };
    let Some(found) = merge(repo, &head, onto.commit).map_err(failed)? else {
        return Err(Error::Refused(format!(
            "`{}` does not conflict with run {}",
            onto.branch, state.id
        )));
    };
    let stage = solver(factory, &state, rules, &found.paths)?;
    let merged = open(store, repo, &state, &head, onto, &found).map_err(failed)?;
    let conflict = Conflict {
        branch: onto.branch.to_string(),
        commit: onto.commit.to_string(),
        head: merged,
        stage,
        paths: found.paths,
        says: found.says,
    };
    let record = Record {
        at: clock.now(),
        review_lines: None,
        event: Event::Conflicted(conflict.clone()),
    };
    let _guard = store.guard()?;
    store.append(std::slice::from_ref(&record))?;
    state.apply(&record.event);
    store.write_state(&state)?;
    Ok(conflict)
}

/// The stage that solves all of it: the first that ran of a worker that implements, since one who
/// knows the change joins both sides best; without one, the first that may change most of the
/// files. Every file is one that some worker of the run may change: for this round the solver may
/// change it too, such as an acceptance test that another worker wrote.
fn solver(
    factory: &Factory,
    state: &RunState,
    rules: &dyn WriteRules,
    paths: &[String],
) -> Result<String, Error> {
    let ran: Vec<&Stage> = factory
        .blueprint
        .stages
        .iter()
        .filter(|stage| !stage.classify && state.stage(&stage.name).round > 0)
        .collect();
    let nobodys: Vec<&str> = paths
        .iter()
        .filter(|path| !ran.iter().any(|stage| rules.covers(&stage.worker, path)))
        .map(String::as_str)
        .collect();
    let implements = |stage: &&&Stage| {
        let worker = factory.workers.get(&stage.worker);
        worker.is_some_and(|worker| worker.role == "implement")
    };
    let may = |stage: &&&Stage| {
        let covered = |path: &&String| rules.covers(&stage.worker, path);
        paths.iter().filter(covered).count()
    };
    // Of equals `max_by_key` gives the last, so from the end.
    let best = ran.iter().find(implements);
    match best.or_else(|| ran.iter().rev().max_by_key(may)) {
        Some(stage) if nobodys.is_empty() => Ok(stage.name.clone()),
        _ => Err(Error::Refused(format!(
            "no worker of run {} may change {}",
            state.id,
            nobodys.join(", ")
        ))),
    }
}

/// Commits the merge, markers and all, on the run's branch and checks that out in the run's
/// worktree; the commit. The markers are committed so that everything after it is as in any other
/// round: a worker's changes are what differs from the last commit, and a restart goes back to it.
/// The branch is not pushed before they are solved.
fn open(
    store: &Store,
    repo: &Path,
    state: &RunState,
    head: &str,
    onto: Moved<'_>,
    found: &Unfinished,
) -> SeamResult<String> {
    let branch = format!("refs/heads/{}", state.branch);
    let tip = git(repo, &["rev-parse", "--verify", &branch])?;
    // The tip of an attempt that ended before it was recorded has the same files.
    let ours = tip.trim() == head
        || git(repo, &["rev-parse", &format!("{branch}^{{tree}}")])?.trim() == found.tree;
    if !ours {
        return Err(format!("somebody else committed on `{}`", state.branch).into());
    }
    let message = format!(
        "Merge {} into {}\n\nConflicts, solved in what follows:\n{}",
        onto.branch,
        state.branch,
        found.paths.join("\n")
    );
    let args = [
        "commit-tree",
        &found.tree,
        "-p",
        head,
        "-p",
        onto.commit,
        "-m",
        &message,
    ];
    let merged = git(repo, &args)?.trim().to_string();
    let worktree = store.worktree();
    // Left behind when it could not be removed at the run's end.
    GitWorkspace::open(&worktree, &state.branch).finish(false)?;
    let path = worktree.to_str().ok_or("the worktree path is not UTF-8")?;
    let add = ["worktree", "add", "--quiet", "--force", "-B"];
    git(repo, &[&add[..], &[&state.branch, path, &merged]].concat())?;
    Ok(merged)
}

/// Merges `theirs` into `ours` without a checkout; `None` when nothing conflicts.
fn merge(repo: &Path, ours: &str, theirs: &str) -> SeamResult<Option<Unfinished>> {
    let args = [
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--messages",
        "-z",
        ours,
        theirs,
    ];
    let output = unlocated(Command::new("git").arg("-C").arg(repo).args(args))
        .stdin(Stdio::null())
        .output()?;
    match output.status.code() {
        Some(0) => Ok(None),
        Some(1) => read(&String::from_utf8_lossy(&output.stdout))
            .map(Some)
            .ok_or_else(|| "git merge-tree said nothing that can be read".into()),
        _ => {
            let why = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(format!("git merge-tree failed: {why}").into())
        }
    }
}

/// `git merge-tree -z`: the tree, the files that conflict, an empty field, and per message how many
/// paths it is about, those paths, its kind and its text.
fn read(output: &str) -> Option<Unfinished> {
    let mut fields = output.split('\0');
    let tree = fields.next()?.to_string();
    let paths: Vec<String> = fields
        .by_ref()
        .take_while(|field| !field.is_empty())
        .map(str::to_string)
        .collect();
    let mut says = Vec::new();
    while let Some(count) = fields.next().and_then(|count| count.parse::<usize>().ok()) {
        let text = fields.by_ref().skip(count).nth(1)?.trim();
        if text.starts_with("CONFLICT") {
            says.push(text.to_string());
        }
    }
    (!paths.is_empty()).then(|| Unfinished {
        tree,
        paths,
        says: says.join("\n"),
    })
}

/// Whether `text` still has both sides of a conflict in it. A line of `=` alone is a heading in
/// Markdown, so it says nothing.
pub(crate) fn has_markers(text: &[u8]) -> bool {
    text.split(|byte| *byte == b'\n')
        .any(|line| line.starts_with(b"<<<<<<< ") || line.starts_with(b">>>>>>> "))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::state::rebuild;

    /// Who writes what in the example factory: the code, and the acceptance tests.
    struct Rules;

    impl WriteRules for Rules {
        fn covers(&self, worker: &str, path: &str) -> bool {
            match worker {
                "builder" => path.starts_with("src/main/"),
                "qa" => path.starts_with("src/acceptanceTest/"),
                _ => false,
            }
        }
    }

    fn event(event: serde_json::Value) -> Event {
        serde_json::from_value(event).unwrap()
    }

    /// The example factory, and a run of it in which these stages have started.
    fn ran(stages: &[(&str, &str)]) -> (Factory, RunState) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../profile/spec/open-factory-profile/examples/flock-factory");
        let mut events = vec![event(json!({
            "type": "run-created", "id": "r", "ticket": null, "branch": "factory/r", "input": "",
            "factory": { "ref": "f", "name": "f", "version": "1" },
        }))];
        events.extend(stages.iter().map(|(stage, worker)| {
            event(json!({
                "type": "stage-started", "stage": stage, "worker": worker, "round": 1,
                "launch": 1, "session": "s", "mode": "start",
            }))
        }));
        let factory = profile::load(&dir).factory.unwrap();
        (factory, rebuild(&events).unwrap())
    }

    fn paths(paths: &[&str]) -> Vec<String> {
        paths.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_builder_solves_it_also_in_the_tests_of_another() {
        let (factory, state) = ran(&[
            ("build", "builder"),
            ("acceptance-tests", "qa"),
            ("qa-run", "qa"),
        ]);
        let (code, test) = ("src/main/Price.kt", "src/acceptanceTest/PriceTest.kt");
        let solve = |state: &RunState, all: &[&str]| solver(&factory, state, &Rules, &paths(all));
        for all in [&[code][..], &[test], &[test, code]] {
            assert_eq!(solve(&state, all).unwrap(), "build");
        }
        // What no worker may write is a person's.
        let refused = solve(&state, &[code, "docs/adr/0001.md"]).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "no worker of run r may change docs/adr/0001.md"
        );
        // A run in which nobody built, such as one that writes tickets.
        let (_, state) = ran(&[("risk", "risk"), ("qa-run", "qa")]);
        assert_eq!(solve(&state, &[test]).unwrap(), "qa-run");
    }

    #[test]
    fn what_git_says_of_a_merge_is_read() {
        let found = read(
            "4b825dc\0a b.txt\0src/C.kt\0\0\
             1\0a b.txt\0Auto-merging\0Auto-merging a b.txt\n\0\
             1\0a b.txt\0CONFLICT (contents)\0CONFLICT (content): Merge conflict in a b.txt\n\0\
             2\0src/C.kt\0src/D.kt\0CONFLICT (modify/delete)\0CONFLICT (modify/delete): src/C.kt\n\0",
        )
        .unwrap();
        assert_eq!(found.tree, "4b825dc");
        assert_eq!(found.paths, ["a b.txt", "src/C.kt"]);
        assert_eq!(
            found.says,
            "CONFLICT (content): Merge conflict in a b.txt\nCONFLICT (modify/delete): src/C.kt"
        );
        assert!(read("4b825dc\0").is_none());
    }

    #[test]
    fn a_heading_is_no_marker() {
        assert!(!has_markers(b"Title\n=======\ntext <<<<<<< here\n"));
        assert!(has_markers(b"a\n<<<<<<< 12ab\nb\n"));
        assert!(has_markers(b"b\n>>>>>>> 12ab"));
    }
}
