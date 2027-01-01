//! The branch the queue merges finished tickets into by itself (DESIGN §3), with git alone: for a
//! product whose pull requests nobody can open from here. A person merges that branch later.

use std::path::Path;

use crate::git::git;
use crate::seam::SeamResult;
use crate::upstream::{Upstream, asks, conflicts, holds, online};

/// The branch when nobody named another. Runs have `factory/<id>`, so git takes no `factory`.
pub const GATHER: &str = "factory-work";

/// A branch that gathers tickets until a person merges it into the default branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gather {
    /// Its name.
    pub branch: String,
}

/// How the branch stands after [`Gather::refresh`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gathered {
    /// Its latest commit, which the next ticket starts from.
    pub commit: String,
    /// What a person should know: the default branch conflicts with it, or `origin` refused it.
    pub trouble: Option<String>,
}

impl Gather {
    /// The branch `name`, when a queue can have it.
    pub fn named(repo: &Path, name: &str) -> SeamResult<Gather> {
        git(repo, &["check-ref-format", "--branch", name])
            .map_err(|_| format!("`{name}` is no name for a branch"))?;
        if name == "factory" || name.starts_with("factory/") {
            return Err(format!("`{name}`: the runs' own branches are under `factory/`").into());
        }
        Ok(Gather {
            branch: name.to_string(),
        })
    }

    fn local(&self) -> String {
        format!("refs/heads/{}", self.branch)
    }

    fn remote(&self) -> String {
        format!("refs/remotes/origin/{}", self.branch)
    }

    /// The branch with the latest default branch `main` in it, here and on `origin`. One that a
    /// person has merged begins again at `main`. `needed`: `origin` must have it, also when it
    /// holds nothing yet, for the pull requests that go to it.
    pub fn refresh(
        &self,
        repo: &Path,
        upstream: &Upstream,
        main: &str,
        needed: bool,
    ) -> SeamResult<Gathered> {
        if self.branch == upstream.branch {
            return Err(format!(
                "`{}` is the default branch: tickets are gathered on another",
                self.branch
            )
            .into());
        }
        let theirs = match upstream.remote {
            true => self.fetch(repo)?,
            false => None,
        };
        let here = commit_of(repo, &self.local());
        let open = |commit: &Option<String>| -> SeamResult<Option<String>> {
            Ok(match commit {
                Some(commit) if !is_in(repo, main, commit)? => Some(commit.clone()),
                _ => None,
            })
        };
        let tip = match (open(&here)?, open(&theirs)?) {
            (None, None) => main.to_string(),
            (Some(one), None) | (None, Some(one)) => one,
            (Some(here), Some(theirs)) if holds(repo, &here, &theirs)? => here,
            (Some(here), Some(theirs)) if holds(repo, &theirs, &here)? => theirs,
            _ => {
                return Err(format!(
                    "`{0}` here and on `origin` each have work the other lacks: merge `origin/{0}` into it",
                    self.branch
                )
                .into());
            }
        };
        let mut trouble = None;
        let commit = if holds(repo, &tip, main)? {
            tip
        } else if conflicts(repo, &tip, main)? {
            trouble = Some(format!(
                "`{}` changed the same code as `{}`: merge it in there by hand; tickets go on without it",
                upstream.branch, self.branch
            ));
            tip
        } else {
            let what = format!("Merge {} into {}", upstream.branch, self.branch);
            merge_commit(repo, &tip, main, &what)?
        };
        self.set(repo, here.as_deref(), &commit)?;
        if upstream.remote
            && theirs.as_ref() != Some(&commit)
            && (needed || commit != main)
            && let Err(error) = self.push(repo, theirs.as_deref(), &commit)
        {
            trouble = Some(error.to_string());
        }
        Ok(Gathered { commit, trouble })
    }

    /// Merges `head` into the branch, which is at `tip`; its new commit. `head` doesn't conflict.
    /// The next [`Gather::refresh`] pushes it.
    pub fn merge(&self, repo: &Path, tip: &str, head: &str, message: &str) -> SeamResult<String> {
        let commit = merge_commit(repo, tip, head, message)?;
        self.set(repo, Some(tip), &commit)?;
        Ok(commit)
    }

    /// Whether the branch has work that `main` lacks.
    pub fn open(&self, repo: &Path, main: &str) -> SeamResult<bool> {
        for name in [self.local(), self.remote()] {
            if let Some(commit) = commit_of(repo, &name)
                && !is_in(repo, main, &commit)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The branch's commit on `origin`, fetched.
    fn fetch(&self, repo: &Path) -> SeamResult<Option<String>> {
        let (local, remote) = (self.local(), self.remote());
        if online(repo, &["ls-remote", "origin", &local])?
            .trim()
            .is_empty()
        {
            // What this clone remembers of a branch that is gone there counts for nothing.
            git(repo, &["update-ref", "-d", &remote])?;
            return Ok(None);
        }
        let from_to = format!("+{local}:{remote}");
        online(repo, &["fetch", "--quiet", "--no-tags", "origin", &from_to])?;
        Ok(commit_of(repo, &remote))
    }

    /// Moves the branch here. Not under the hands of who has it checked out: their files would
    /// all look changed.
    fn set(&self, repo: &Path, before: Option<&str>, commit: &str) -> SeamResult<()> {
        if before == Some(commit) {
            return Ok(());
        }
        let local = self.local();
        let listed = git(repo, &["worktree", "list", "--porcelain"])?;
        let taken = format!("branch {local}");
        if let Some(place) = listed.split("\n\n").find(|w| w.lines().any(|l| l == taken)) {
            let path = place.lines().next().unwrap_or_default();
            return Err(format!(
                "`{}` is checked out in {}: switch to another branch there, the queue writes this one",
                self.branch,
                path.trim_start_matches("worktree ")
            )
            .into());
        }
        // Only from where it was seen: zeros say that it isn't there yet.
        let none = "0".repeat(commit.len());
        git(
            repo,
            &["update-ref", &local, commit, before.unwrap_or(&none)],
        )?;
        Ok(())
    }

    /// Pushes it. Over what `origin` has only when a person merged that already, and only over
    /// the very commit that was seen there.
    fn push(&self, repo: &Path, theirs: Option<&str>, commit: &str) -> SeamResult<()> {
        let local = self.local();
        let from_to = format!("{local}:{local}");
        let lease = theirs.map(|theirs| format!("--force-with-lease={local}:{theirs}"));
        let mut args = vec!["push", "--quiet"];
        if let (Some(theirs), Some(lease)) = (theirs, &lease)
            && !holds(repo, commit, theirs)?
        {
            args.push(lease);
        }
        args.extend(["origin", from_to.as_str()]);
        online(repo, &args)
            .map(drop)
            .map_err(|error| format!("`{}` is not on `origin`: {error}", self.branch).into())
    }
}

/// Whether all of `commit` is in `main`, also when it was squashed: merging it changes nothing.
fn is_in(repo: &Path, main: &str, commit: &str) -> SeamResult<bool> {
    if holds(repo, main, commit)? {
        return Ok(true);
    }
    if conflicts(repo, main, commit)? {
        return Ok(false);
    }
    let merged = git(repo, &["merge-tree", "--write-tree", main, commit])?;
    asks(repo, &["diff", "--quiet", main, merged.trim()])
}

fn commit_of(repo: &Path, name: &str) -> Option<String> {
    let commit = git(repo, &["rev-parse", "--verify", "--quiet", name]).ok()?;
    Some(commit.trim().to_string())
}

/// A merge without a checkout, so that no working tree changes.
fn merge_commit(repo: &Path, tip: &str, head: &str, message: &str) -> SeamResult<String> {
    let tree = git(repo, &["merge-tree", "--write-tree", tip, head])?;
    let args = [
        "commit-tree",
        tree.trim(),
        "-p",
        tip,
        "-p",
        head,
        "-m",
        message,
    ];
    Ok(git(repo, &args)?.trim().to_string())
}
