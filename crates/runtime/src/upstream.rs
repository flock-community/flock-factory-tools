//! The branch every ticket of the queue starts from and goes back to (DESIGN §3).

use std::path::Path;
use std::process::{Command, Stdio};

use crate::git::git;
use crate::process::unlocated;
use crate::seam::SeamResult;

/// The default branch of `origin`; without an `origin`, the branch checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    /// Its name.
    pub branch: String,
    /// Whether it is `origin`'s.
    pub remote: bool,
}

impl Upstream {
    /// Asks `origin` for its default branch.
    pub fn of(repo: &Path) -> SeamResult<Upstream> {
        if git(repo, &["remote", "get-url", "origin"]).is_err() {
            let branch = git(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])
                .map_err(|_| "this checkout is on no branch, and there is no `origin`")?;
            return Ok(Upstream {
                branch: branch.trim().to_string(),
                remote: false,
            });
        }
        let said = online(repo, &["ls-remote", "--symref", "origin", "HEAD"])?;
        let branch = said
            .lines()
            .find_map(|line| line.strip_prefix("ref: refs/heads/")?.split('\t').next())
            .ok_or("`origin` names no default branch: is it empty?")?;
        Ok(Upstream {
            branch: branch.to_string(),
            remote: true,
        })
    }

    /// The branch's latest commit, fetched first. The checkout stays as it is.
    pub fn latest(&self, repo: &Path) -> SeamResult<String> {
        let branch = &self.branch;
        let name = if self.remote {
            let from_to = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
            online(repo, &["fetch", "--quiet", "--no-tags", "origin", &from_to])?;
            format!("refs/remotes/origin/{branch}")
        } else {
            format!("refs/heads/{branch}")
        };
        let commit = git(repo, &["rev-parse", "--verify", &name])?;
        Ok(commit.trim().to_string())
    }
}

/// The default branch of `origin` as this clone knows it, without asking `origin`.
pub fn default_branch(repo: &Path) -> Option<String> {
    let args = [
        "symbolic-ref",
        "--quiet",
        "--short",
        "refs/remotes/origin/HEAD",
    ];
    let name = git(repo, &args).ok()?;
    Some(name.trim().strip_prefix("origin/")?.to_string())
}

/// `git` with a remote, which must not ask for a password.
pub(crate) fn online(repo: &Path, args: &[&str]) -> SeamResult<String> {
    let output = unlocated(Command::new("git").arg("-C").arg(repo).args(args))
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run `git`: {error}"))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("git {} failed: {why}", args[0]).into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `git … ` that answers with its exit code: 0 yes, 1 no.
pub(crate) fn asks(repo: &Path, args: &[&str]) -> SeamResult<bool> {
    let output = unlocated(Command::new("git").arg("-C").arg(repo).args(args))
        .stdin(Stdio::null())
        .output()?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => {
            let why = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(format!("git {} failed: {why}", args[0]).into())
        }
    }
}

/// Whether `commit` holds everything `head` has.
pub fn holds(repo: &Path, commit: &str, head: &str) -> SeamResult<bool> {
    asks(repo, &["merge-base", "--is-ancestor", head, commit])
}

/// Whether `head` can't be merged into `commit` without a person.
pub fn conflicts(repo: &Path, commit: &str, head: &str) -> SeamResult<bool> {
    let args = ["merge-tree", "--write-tree", "--name-only", commit, head];
    asks(repo, &args).map(|clean| !clean)
}

/// Whether the working tree of `repo` has `paths` as `commit` does.
pub fn same_as(repo: &Path, commit: &str, paths: &[&str]) -> SeamResult<bool> {
    let mut args = vec!["diff", "--quiet", commit, "--"];
    args.extend_from_slice(paths);
    asks(repo, &args)
}

/// The files `head` has added or changed since `base`.
pub fn changed(repo: &Path, base: &str, head: &str) -> SeamResult<Vec<String>> {
    let range = format!("{base}..{head}");
    let args = ["diff", "--name-only", "--diff-filter=AM", "-z", &range];
    let listed = git(repo, &args)?;
    let paths = listed.split('\0').filter(|path| !path.is_empty());
    Ok(paths.map(str::to_string).collect())
}
