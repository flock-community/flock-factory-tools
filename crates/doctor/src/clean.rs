//! A clean copy of `HEAD` for the commands the doctor runs. A run starts from the commit, so what
//! only this checkout has, an old build output or a file nobody committed, must not decide.

use std::fs;
use std::path::{Path, PathBuf};

use runtime::{GitWorkspace, Workspace};

use crate::{Item, git, one_line};

/// Made at the first command that needs it, and one for all: they share the build's output.
pub(crate) struct Clean {
    repo: PathBuf,
    worktree: Option<Worktree>,
}

impl Clean {
    pub(crate) fn new(repo: &Path) -> Clean {
        Clean {
            repo: repo.to_path_buf(),
            worktree: None,
        }
    }

    /// The copy, with whatever an earlier command changed put back.
    pub(crate) fn head(&mut self) -> Result<&Path, String> {
        match &mut self.worktree {
            Some(made) => {
                made.reset()?;
                Ok(&made.path)
            }
            none => Ok(&none.insert(Worktree::create(&self.repo)?).path),
        }
    }
}

pub(crate) fn cannot(name: String, error: &str) -> Item {
    Item::fail(
        name,
        format!("cannot make a clean copy of HEAD: {}", one_line(error)),
        "commit at least once, and check that `git worktree add` works in this repository",
    )
}

/// A detached worktree of `HEAD` under the repository's `.factory/`, where `run start` keeps a
/// run's: there the confinement binds it writable inside a read-only repository. Removed when
/// dropped, also after a failure.
struct Worktree {
    repo: PathBuf,
    path: PathBuf,
    head: String,
    /// `.factory/` was not there before, so it goes too.
    made_factory_dir: bool,
}

impl Worktree {
    fn create(repo: &Path) -> Result<Worktree, String> {
        let head = runtime::head_commit(repo).map_err(|e| e.to_string())?;
        let factory_dir = repo.join(".factory");
        let made_factory_dir = !factory_dir.exists();
        let path = factory_dir
            .join("doctor")
            .join(std::process::id().to_string());
        let worktree = Worktree {
            repo: repo.to_path_buf(),
            path,
            head,
            made_factory_dir,
        };
        // Left by a doctor that was killed: its pid is ours now.
        worktree.remove();
        let path = worktree
            .path
            .to_str()
            .ok_or("the repository's path is not UTF-8")?;
        git(
            repo,
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                path,
                &worktree.head,
            ],
        )?;
        Ok(worktree)
    }

    /// Tracked changes reverted and untracked files removed; ignored files stay, so a build's
    /// output is shared between commands.
    fn reset(&self) -> Result<(), String> {
        // Under `none` a command can move HEAD; it goes back first.
        git(
            &self.path,
            &["checkout", "--quiet", "--force", "--detach", &self.head],
        )?;
        GitWorkspace::open(&self.path, "")
            .restore()
            .map_err(|e| e.to_string())
    }

    fn remove(&self) {
        if self.path.exists() {
            let removed = GitWorkspace::open(&self.path, "").finish(false);
            if removed.is_err() || self.path.exists() {
                let _ = fs::remove_dir_all(&self.path);
            }
        }
        let _ = git(&self.repo, &["worktree", "prune"]);
        let doctor = self.repo.join(".factory/doctor");
        let _ = fs::remove_dir(&doctor);
        if self.made_factory_dir {
            let _ = fs::remove_dir(self.repo.join(".factory"));
        }
    }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        self.remove();
    }
}
