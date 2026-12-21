//! `factory view`: a run's review page (DESIGN §6), from its ref and `git diff`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use runtime::Store;

use crate::run::{Fail, product, resolve_or_last};

pub fn view(run: Option<String>, port: Option<u16>, out: Option<PathBuf>) -> ExitCode {
    let found = product().and_then(|repo| Ok((resolve_or_last(&repo, run)?, repo)));
    let (store, repo) = match found {
        Ok(found) => found,
        Err(Fail(code, message)) => {
            eprintln!("factory view: {message}");
            return ExitCode::from(code);
        }
    };
    let id = match store.state() {
        Ok(state) => state.id,
        Err(error) => {
            eprintln!("factory view: {error}");
            return ExitCode::from(2);
        }
    };
    let diff_repo = repo.clone();
    let diff = Box::new(move || run_diff(&diff_repo, &store));
    orf_cli::serve_ref(repo, &format!("refs/orf/{id}"), diff, port, out.as_deref())
}

/// The run's change as `git diff <base>..<head>` in the main checkout, worked out again on
/// every call because a running run moves its branch.
fn run_diff(repo: &Path, store: &Store) -> Result<String, String> {
    let state = store.state().map_err(|error| error.to_string())?;
    let branch_head = git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{}^{{commit}}", state.branch),
        ],
    )
    .ok()
    .map(|out| out.trim().to_string())
    .filter(|head| !head.is_empty());
    // A done run whose branch held nothing has lost it; its recorded head is what it was.
    let (Some(base), Some(head)) = (state.base, branch_head.or(state.head)) else {
        return Ok(String::new());
    };
    git(
        repo,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "-U3",
            &format!("{base}..{head}"),
        ],
    )
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    // A file in another encoding should not take the whole page with it.
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
