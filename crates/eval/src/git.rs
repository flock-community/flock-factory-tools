//! The few git commands the eval runs itself: on the factory repository and on a trial's clone.

use std::path::Path;
use std::process::{Command, Output, Stdio};

/// `git -C <dir> <args>`, with the caller's `GIT_DIR` and `GIT_WORK_TREE` left out so they
/// can't point it at another repository. Its stdout, or its stderr as the error.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = run(dir, args)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!(
            "git {} in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim_end()
        ))
    }
}

/// Whether `git -C <dir> <args>` exits 0.
pub(crate) fn holds(dir: &Path, args: &[&str]) -> Result<bool, String> {
    Ok(run(dir, args)?.status.success())
}

fn run(dir: &Path, args: &[&str]) -> Result<Output, String> {
    command(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run git: {e}"))
}

pub(crate) fn command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    command
}
