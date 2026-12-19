//! `factory work rm`: a worker deletes files it may write (DESIGN §4, "Deleting"). No worker
//! is allowed `rm`, so this is the only way a probe or scratch file goes before the commit.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use runtime::{AnyPath, WriteRules};

const DELETED: u8 = 0;
const REFUSED: u8 = 1;
const OTHER: u8 = 2;

/// Never a worker's to delete, whatever its write rules say: git's, the runtime's and the
/// control room's files.
const PROTECTED: [&str; 3] = [".git", ".factory", ".claude"];

#[derive(Subcommand, Debug)]
pub enum WorkCommand {
    /// Delete files in the run's worktree that your write rules cover.
    ///
    /// All or nothing: when one path is refused, none is deleted. Exit codes: 0 deleted;
    /// 1 a path was refused; 2 anything else, also when not called from a worker.
    Rm {
        /// The files, relative to where you are or absolute.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
}

pub fn run(command: WorkCommand) -> ExitCode {
    let WorkCommand::Rm { paths } = command;
    match remove(&paths) {
        Ok(removed) => {
            for path in removed {
                println!("removed {path}");
            }
            ExitCode::from(DELETED)
        }
        Err((code, message)) => {
            eprintln!("factory work rm: {message}");
            ExitCode::from(code)
        }
    }
}

fn remove(paths: &[PathBuf]) -> Result<Vec<String>, (u8, String)> {
    let other = |message: String| (OTHER, message);
    let Some((repo, worker)) = crate::review::calling_worker(true).map_err(other)? else {
        return Err(other(
            "this command is for workers the runtime started, and this is not one".into(),
        ));
    };
    let state = worker.store.state().map_err(|e| other(e.to_string()))?;
    let loaded = profile::load(Path::new(&state.factory.reference));
    let factory = loaded
        .factory
        .filter(|f| f.name == state.factory.name && f.version == state.factory.version)
        .ok_or_else(|| {
            other(format!(
                "the run's factory {} {} can't be loaded from {}",
                state.factory.name, state.factory.version, state.factory.reference
            ))
        })?;
    let name = factory
        .blueprint
        .stage(&worker.stage)
        .map(|stage| stage.worker.clone())
        .ok_or_else(|| other(format!("stage {} is not in the factory", worker.stage)))?;
    // The rules the drive checks this worker's work against at the quiet point: a program
    // launcher has none, Claude Code those `sync` fixed.
    let program = state
        .options
        .as_ref()
        .is_some_and(|options| options.launcher.is_some());
    let rules: Box<dyn WriteRules> = if program {
        Box::new(AnyPath)
    } else {
        Box::new(
            claude_code::SyncedWriteRules::load(&repo, [name.as_str()])
                .map_err(|e| other(e.to_string().trim_end().to_string()))?,
        )
    };
    let worktree = fs::canonicalize(worker.store.worktree())
        .map_err(|e| other(format!("the run's worktree: {e}")))?;
    let here = std::env::current_dir().map_err(|e| other(e.to_string()))?;

    let mut found = Vec::new();
    let mut refused = Vec::new();
    for path in paths {
        match resolve(&worktree, &here, path) {
            Ok((file, relative)) if rules.covers(&name, &relative) => found.push((file, relative)),
            Ok((_, relative)) => refused.push(format!(
                "{}: no write rule of `{name}` covers {relative}",
                path.display()
            )),
            Err(why) => refused.push(format!("{}: {why}", path.display())),
        }
    }
    if !refused.is_empty() {
        return Err((
            REFUSED,
            format!("refused, nothing was deleted\n{}", refused.join("\n")),
        ));
    }
    let mut removed = Vec::new();
    for (file, relative) in found {
        if removed.contains(&relative) {
            continue;
        }
        fs::remove_file(&file).map_err(|e| other(format!("{relative}: {e}")))?;
        removed.push(relative);
    }
    Ok(removed)
}

/// The file and its path relative to the worktree, or why it may not be deleted. The parent
/// directory is resolved, symlinks and all; the last component is the file itself, so a link
/// is deleted, not what it points to.
fn resolve(worktree: &Path, here: &Path, path: &Path) -> Result<(PathBuf, String), String> {
    let full = here.join(path);
    let name = match full.components().next_back() {
        Some(Component::Normal(name)) => name.to_os_string(),
        _ => return Err("not a file".into()),
    };
    let parent = full.parent().ok_or("not a file")?;
    let parent = fs::canonicalize(parent).map_err(|e| format!("no such file ({e})"))?;
    let file = parent.join(&name);
    let relative = file
        .strip_prefix(worktree)
        .map_err(|_| format!("outside the run's worktree {}", worktree.display()))?;
    let parts: Vec<String> = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if let Some(part) = parts.iter().find(|p| PROTECTED.contains(&p.as_str())) {
        return Err(format!("{part} is not a worker's to delete from"));
    }
    let metadata = fs::symlink_metadata(&file).map_err(|_| "no such file".to_string())?;
    if metadata.is_dir() {
        return Err("a directory; delete the files in it".into());
    }
    Ok((file, parts.join("/")))
}
