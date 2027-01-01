//! A log under a git ref: every append is a commit holding the whole log as `review.jsonl`.
//!
//! The ref moves by compare-and-swap, so concurrent writers need no lock file, and a writer
//! that lost the race checks its event again against the log it lost to.

use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::BuildHasher;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::append::{AppendError, Appended, check_append, with_line};
use crate::event::parse_log;

/// The one file in each commit's tree.
const FILE: &str = "review.jsonl";
/// How long a writer keeps trying to swap. A swap is lost only to another writer whose append
/// landed, so the writers together always progress; a fixed number of attempts would let one
/// writer among many lose every round to the others' appends and give up while they all land.
const PATIENCE: Duration = Duration::from_secs(60);
/// Repository-locating variables an outer git (a hook, say) may have set: the directory given
/// to [`RefLog::new`] names the repository, so they must not redirect it.
const LOCATING: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_NAMESPACE",
];

/// A review log under a git ref such as `refs/orf/<id>` in a repository.
///
/// The log is a chain of commits, one per event: each tree holds only `review.jsonl` with the
/// whole log so far; the first commit has no parent, every later one its predecessor. Nothing
/// touches the work tree, the index or any branch.
#[derive(Clone, Debug)]
pub struct RefLog {
    repo: PathBuf,
    name: String,
}

/// The log as it stands: its text and the commit it was read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub commit: String,
    pub text: String,
}

/// Why the ref store could not be used.
#[derive(Debug)]
pub enum RefError {
    /// The `git` program could not be started.
    GitMissing(io::Error),
    /// The directory is missing or not inside a git repository.
    NotARepository { dir: PathBuf, detail: String },
    /// Not a ref name a review log may use.
    BadName { name: String, reason: String },
    /// A git command failed.
    Git { command: String, detail: String },
    /// The log in this commit is not UTF-8 text.
    NotText { commit: String },
    /// Another writer moved the ref before every one of our swaps.
    Contended {
        reference: String,
        attempts: usize,
        detail: String,
    },
}

impl fmt::Display for RefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RefError::GitMissing(error) => write!(
                f,
                "cannot run `git` ({error}); install git or put it on the PATH"
            ),
            RefError::NotARepository { dir, detail } => write!(
                f,
                "{} is not inside a git repository ({detail}); use a repository's directory, or create one there with `git init`",
                dir.display()
            ),
            RefError::BadName { name, reason } => {
                write!(f, "{name:?} cannot hold a review log: {reason}")
            }
            RefError::Git { command, detail } => write!(f, "git {command} failed: {detail}"),
            RefError::NotText { commit } => {
                write!(f, "the log in commit {commit} is not UTF-8 text")
            }
            RefError::Contended {
                reference,
                attempts,
                detail,
            } => write!(
                f,
                "{reference} kept moving: {attempts} attempts to append lost to other writers ({detail}); try again"
            ),
        }
    }
}

impl std::error::Error for RefError {}

impl RefLog {
    /// A log under ref `name` in the repository that holds `repo`.
    ///
    /// The name must start with `refs/`, pass `git check-ref-format`, and not be a branch
    /// or tag, which people check out and move.
    pub fn new(repo: impl Into<PathBuf>, name: &str) -> Result<RefLog, RefError> {
        let log = RefLog {
            repo: repo.into(),
            name: name.to_string(),
        };
        let bad = |reason: &str| RefError::BadName {
            name: name.to_string(),
            reason: reason.to_string(),
        };
        let Some(rest) = name.strip_prefix("refs/") else {
            return Err(bad(
                "a review log's ref starts with refs/, as in refs/orf/<id>",
            ));
        };
        if matches!(rest.split('/').next(), Some("heads" | "tags")) {
            return Err(bad(
                "branches and tags are checked out and moved by people; use another namespace, as in refs/orf/<id>",
            ));
        }
        if !log.repo.is_dir() {
            return Err(RefError::NotARepository {
                dir: log.repo.clone(),
                detail: "no such directory".into(),
            });
        }
        if !log.git(&["check-ref-format", name], None)?.status.success() {
            return Err(bad("git check-ref-format refuses it"));
        }
        let found = log.git(&["rev-parse", "--git-dir"], None)?;
        if !found.status.success() {
            return Err(RefError::NotARepository {
                dir: log.repo.clone(),
                detail: stderr(&found),
            });
        }
        Ok(log)
    }

    pub fn repo(&self) -> &Path {
        &self.repo
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The log and its commit, or `None` while the ref doesn't exist.
    pub fn read(&self) -> Result<Option<Snapshot>, RefError> {
        // for-each-ref, unlike rev-parse, never guesses another ref for a missing one.
        let refs = self.git_ok(
            &[
                "for-each-ref",
                "--format=%(objectname) %(refname)",
                &self.name,
            ],
            None,
        )?;
        let Some(commit) = refs.lines().find_map(|line| {
            let (commit, name) = line.split_once(' ')?;
            (name == self.name).then(|| commit.to_string())
        }) else {
            return Ok(None);
        };
        let blob = self.git_bytes(&["cat-file", "blob", &format!("{commit}:{FILE}")], None)?;
        match String::from_utf8(blob) {
            Ok(text) => Ok(Some(Snapshot { commit, text })),
            Err(_) => Err(RefError::NotText { commit }),
        }
    }

    /// Starts the log with `text`, lines another log already took, as one commit. Refused when
    /// the ref exists.
    pub fn begin(&self, text: &str) -> Result<(), RefError> {
        let events = parse_log(text).0;
        let commit = self.commit(text, None, &events.iter().collect::<Vec<_>>())?;
        // An empty old value means the ref must not exist yet.
        self.git_ok(&["update-ref", "--no-deref", &self.name, &commit, ""], None)?;
        Ok(())
    }

    /// Append `event` as one commit on the ref, or refuse with the writer rules of
    /// [`check_append`](crate::check_append), as [`append`](crate::append) does for a file.
    ///
    /// When another writer moved the ref first, the event is checked again against that
    /// log, and tried again for up to a minute.
    pub fn append(&self, event: &Value) -> Result<Appended, AppendError> {
        self.append_racing(std::slice::from_ref(event), PATIENCE, &mut || {})
    }

    /// Append `events` in this order as one commit: all of them, or none when the writer rules
    /// refuse one. For a result that means nothing by halves. Events the log already has are
    /// skipped; [`Appended::AlreadyPresent`] when that leaves none.
    pub fn append_all(&self, events: &[Value]) -> Result<Appended, AppendError> {
        self.append_racing(events, PATIENCE, &mut || {})
    }

    /// [`RefLog::append`] trying for `patience`, calling `before_swap` between writing the
    /// commit and moving the ref, so a test can put a competing append exactly there.
    fn append_racing(
        &self,
        events: &[Value],
        patience: Duration,
        before_swap: &mut dyn FnMut(),
    ) -> Result<Appended, AppendError> {
        let mut detail = String::new();
        let started = Instant::now();
        let mut attempts = 0;
        while attempts == 0 || started.elapsed() < patience {
            let attempt = attempts;
            attempts += 1;
            let current = self.read()?;
            let text = current.as_ref().map_or("", |s| s.text.as_str());
            // Lines no fold applies stand in nobody's way: the writer judges the events it reads.
            let (mut existing, _) = parse_log(text);
            let mut longer = text.to_string();
            let mut written = Vec::new();
            for event in events {
                if check_append(&existing, event).map_err(AppendError::Refused)?
                    == Appended::Written
                {
                    longer.push_str(&with_line(longer.as_bytes(), event)?);
                    existing.push(event.clone());
                    written.push(event);
                }
            }
            if written.is_empty() {
                return Ok(Appended::AlreadyPresent);
            }
            let parent = current.as_ref().map(|s| s.commit.as_str());
            let commit = self.commit(&longer, parent, &written)?;
            before_swap();
            // An empty old value means the ref must not exist yet.
            let swap = self.git(
                &[
                    "update-ref",
                    "--no-deref",
                    &self.name,
                    &commit,
                    parent.unwrap_or(""),
                ],
                None,
            )?;
            if swap.status.success() {
                return Ok(Appended::Written);
            }
            detail = stderr(&swap);
            back_off(attempt);
        }
        Err(RefError::Contended {
            reference: self.name.clone(),
            attempts,
            detail,
        }
        .into())
    }

    /// Write blob, tree and commit for `text`; the ref doesn't move.
    fn commit(
        &self,
        text: &str,
        parent: Option<&str>,
        events: &[&Value],
    ) -> Result<String, RefError> {
        let blob = self.git_ok(&["hash-object", "-w", "--stdin"], Some(text.as_bytes()))?;
        let entry = format!("100644 blob {}\t{FILE}\n", blob.trim());
        let tree = self.git_ok(&["mktree"], Some(entry.as_bytes()))?;
        let first = events.first().copied().unwrap_or(&Value::Null);
        let mut message = format!(
            "{} {}",
            first["type"].as_str().unwrap_or_default(),
            first["eid"].as_str().unwrap_or_default()
        );
        if events.len() > 1 {
            message.push_str(&format!(" and {} more", events.len() - 1));
        }
        // The user's commit.gpgSign would otherwise sign (or fail to sign) every append.
        let mut args = vec!["commit-tree", "--no-gpg-sign", tree.trim(), "-m", &message];
        if let Some(parent) = parent {
            args.extend(["-p", parent]);
        }
        Ok(self.git_ok(&args, None)?.trim().to_string())
    }

    fn git_ok(&self, args: &[&str], input: Option<&[u8]>) -> Result<String, RefError> {
        let bytes = self.git_bytes(args, input)?;
        String::from_utf8(bytes).map_err(|_| RefError::Git {
            command: args[0].to_string(),
            detail: "output is not UTF-8".into(),
        })
    }

    fn git_bytes(&self, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, RefError> {
        let output = self.git(args, input)?;
        if !output.status.success() {
            return Err(RefError::Git {
                command: args[0].to_string(),
                detail: stderr(&output),
            });
        }
        Ok(output.stdout)
    }

    fn git(&self, args: &[&str], input: Option<&[u8]>) -> Result<Output, RefError> {
        let mut command = Command::new("git");
        command.arg("-C").arg(&self.repo).args(args);
        for variable in LOCATING {
            command.env_remove(variable);
        }
        // Commits must not depend on, or fail for lack of, the user's identity.
        for variable in ["GIT_AUTHOR", "GIT_COMMITTER"] {
            command.env(format!("{variable}_NAME"), "orf");
            command.env(format!("{variable}_EMAIL"), "orf@orf.invalid");
        }
        command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(RefError::GitMissing)?;
        let failed = |error: io::Error| RefError::Git {
            command: args[0].to_string(),
            detail: error.to_string(),
        };
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin.write_all(input).map_err(failed)?;
        }
        child.wait_with_output().map_err(failed)
    }
}

fn stderr(output: &Output) -> String {
    let text = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if text.is_empty() {
        format!("exit status {}", output.status)
    } else {
        text
    }
}

/// Wait a random while that doubles with each lost race up to 80 ms, so writers that collided
/// don't collide again in lockstep and one that keeps losing still tries often.
fn back_off(attempt: usize) {
    let ceiling_micros = 5_000u64 << attempt.min(4);
    let jitter = RandomState::new().hash_one(attempt) % ceiling_micros;
    thread::sleep(Duration::from_micros(jitter));
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;
    use crate::rule::Rule;

    struct Repo(PathBuf);

    impl Repo {
        fn new(name: &str) -> Repo {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "orf-refstore-unit-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let status = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["init", "-q"])
                .status()
                .unwrap();
            assert!(status.success());
            Repo(dir)
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn diff() -> Value {
        json!({ "eid": "e1", "type": "diff", "at": "2026-12-18T10:00:00+01:00",
                "actor": { "name": "sjors", "type": "human" },
                "diff": { "base": "main", "head": "abc" } })
    }

    fn comment(eid: &str, id: &str) -> Value {
        json!({ "eid": eid, "type": "comment", "at": "2026-12-18T10:01:00+01:00",
                "actor": { "name": "sjors", "type": "human" },
                "comment": { "id": id, "body": format!("By {eid}.") } })
    }

    fn eids(log: &RefLog) -> Vec<String> {
        let text = log.read().unwrap().unwrap().text;
        text.lines()
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["eid"]
                    .as_str()
                    .unwrap()
                    .into()
            })
            .collect()
    }

    #[test]
    fn a_lost_swap_is_retried_against_the_new_log() {
        let repo = Repo::new("retry");
        let log = RefLog::new(&repo.0, "refs/orf/x").unwrap();
        log.append(&diff()).unwrap();
        let mut competitor = Some(comment("e2", "c2"));
        let appended = log
            .append_racing(&[comment("e3", "c3")], PATIENCE, &mut || {
                if let Some(event) = competitor.take() {
                    assert_eq!(log.append(&event).unwrap(), Appended::Written);
                }
            })
            .unwrap();
        assert_eq!(appended, Appended::Written);
        assert_eq!(eids(&log), ["e1", "e2", "e3"]);
    }

    #[test]
    fn the_retry_refuses_an_event_the_competing_append_made_invalid() {
        let repo = Repo::new("revalidate");
        let log = RefLog::new(&repo.0, "refs/orf/x").unwrap();
        log.append(&diff()).unwrap();
        let mut competitor = Some(comment("e2", "c2"));
        let mut swaps = 0;
        let result = log.append_racing(&[comment("e3", "c2")], PATIENCE, &mut || {
            swaps += 1;
            if let Some(event) = competitor.take() {
                log.append(&event).unwrap();
            }
        });
        match result {
            Err(AppendError::Refused(diagnostics)) => {
                let rules: Vec<Rule> = diagnostics.iter().map(|d| d.rule).collect();
                assert_eq!(rules, [Rule::DuplicateCommentId]);
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert_eq!(swaps, 1, "refused before a second commit was made");
        assert_eq!(eids(&log), ["e1", "e2"]);
    }

    #[test]
    fn a_competing_first_append_is_seen_by_the_create() {
        let repo = Repo::new("create");
        let log = RefLog::new(&repo.0, "refs/orf/x").unwrap();
        let mut competitor = Some(diff());
        // Only a `diff` may start a log, so both writers bring one.
        let mut second_diff = diff();
        second_diff["eid"] = "e2".into();
        log.append_racing(&[second_diff], PATIENCE, &mut || {
            if let Some(event) = competitor.take() {
                log.append(&event).unwrap();
            }
        })
        .unwrap();
        assert_eq!(eids(&log), ["e1", "e2"]);
    }

    #[test]
    fn a_ref_that_never_holds_still_fails_after_the_bound() {
        let repo = Repo::new("bound");
        let log = RefLog::new(&repo.0, "refs/orf/x").unwrap();
        log.append(&diff()).unwrap();
        let mut next = 100;
        // Long enough for a second attempt on a machine that is busy.
        let patience = Duration::from_secs(2);
        let started = Instant::now();
        let result = log.append_racing(&[comment("e2", "c2")], patience, &mut || {
            next += 1;
            log.append(&comment(&format!("e{next}"), &format!("c{next}")))
                .unwrap();
        });
        match result {
            Err(AppendError::Ref(RefError::Contended { attempts, .. })) => {
                assert!(started.elapsed() >= patience);
                assert!(attempts > 1);
                // Every lost swap is one competing append that landed.
                assert_eq!(eids(&log).len(), 1 + attempts);
            }
            other => panic!("expected Contended, got {other:?}"),
        }
        assert!(!eids(&log).contains(&"e2".to_string()));
    }
}
