//! A version of the factory: its tree at a ref, written out, and the hash of what a run reads
//! of it (DESIGN §7).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use sha2::{Digest, Sha256};

use crate::git::{command, git};

/// `--base` or `--head`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ref {
    /// `WORKTREE`: the factory's files as they are.
    Worktree,
    /// A commit of the factory repository, as given.
    Commit(String),
}

impl Ref {
    pub fn parse(text: &str) -> Ref {
        if text == "WORKTREE" {
            Ref::Worktree
        } else {
            Ref::Commit(text.to_string())
        }
    }

    pub fn text(&self) -> &str {
        match self {
            Ref::Worktree => "WORKTREE",
            Ref::Commit(given) => given,
        }
    }
}

/// Writes the factory at `at` to `to`, replacing what was there; the commit `at` names, or
/// `None` for `WORKTREE`. `skip` is a directory that is left out when it lies in the factory:
/// the eval's own output.
pub(crate) fn write_out(
    factory: &Path,
    at: &Ref,
    to: &Path,
    skip: &Path,
) -> Result<Option<String>, String> {
    if to.exists() {
        fs::remove_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    // The factory may be a folder of a larger repository: only that folder is the factory.
    let prefix = git(factory, &["rev-parse", "--show-prefix"])?
        .trim()
        .to_string();
    match at {
        Ref::Commit(given) => {
            let commit = git(
                factory,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{given}^{{commit}}"),
                ],
            )
            .map_err(|_| format!("`{given}` is not a commit of {}", factory.display()))?
            .trim()
            .to_string();
            archive(factory, &format!("{commit}:{prefix}"), to)?;
            Ok(Some(commit))
        }
        Ref::Worktree => {
            let listed = git(
                factory,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                ],
            )?;
            let skip = fs::canonicalize(skip).unwrap_or_else(|_| skip.to_path_buf());
            for relative in listed.split('\0').filter(|p| !p.is_empty()) {
                let source = factory.join(relative);
                // A run's files and the eval's own are not the factory.
                if relative.starts_with(".factory/")
                    || fs::canonicalize(&source).is_ok_and(|real| real.starts_with(&skip))
                {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&source) else {
                    // Deleted in the working tree: as it is means without it.
                    continue;
                };
                let target = to.join(relative);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                let copied = if meta.file_type().is_symlink() {
                    fs::read_link(&source)
                        .and_then(|link| std::os::unix::fs::symlink(link, &target))
                } else {
                    fs::copy(&source, &target).map(|_| ())
                };
                copied.map_err(|e| format!("{}: {e}", source.display()))?;
            }
            Ok(None)
        }
    }
}

/// `git archive <tree> | tar -x -C <to>`.
fn archive(factory: &Path, tree: &str, to: &Path) -> Result<(), String> {
    let mut archive = command(factory)
        .args(["archive", "--format=tar", tree])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git: {e}"))?;
    let stdout = archive.stdout.take().ok_or("git archive gave no output")?;
    let tar = std::process::Command::new("tar")
        .arg("-x")
        .arg("-C")
        .arg(to)
        .stdin(stdout)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("cannot run tar: {e}"))?;
    let archived = archive
        .wait_with_output()
        .map_err(|e| format!("git archive: {e}"))?;
    if !archived.status.success() {
        return Err(format!(
            "git archive {tree}: {}",
            String::from_utf8_lossy(&archived.stderr).trim_end()
        ));
    }
    if !tar.status.success() {
        return Err(format!(
            "tar -x of {tree}: {}",
            String::from_utf8_lossy(&tar.stderr).trim_end()
        ));
    }
    Ok(())
}

/// What a run reads of the factory written out at `dir`: everything but `benchmarks/` and the
/// markdown files at its root (a changelog or a readme changes no run).
pub(crate) fn tree_hash(dir: &Path) -> Result<String, String> {
    hash_dir(dir, &|relative: &str| {
        relative.starts_with("benchmarks/")
            || (!relative.contains('/') && relative.to_ascii_lowercase().ends_with(".md"))
    })
}

/// Every file under `dir` but those `leave_out` names, by path from `dir`, with its content
/// and whether it is executable or a link.
pub(crate) fn hash_dir(dir: &Path, leave_out: &dyn Fn(&str) -> bool) -> Result<String, String> {
    let mut files = Vec::new();
    walk(dir, dir, &mut files).map_err(|e| format!("{}: {e}", dir.display()))?;
    files.sort();
    let mut hasher = Sha256::new();
    for (relative, path) in files {
        if leave_out(&relative) {
            continue;
        }
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (kind, bytes) = if meta.file_type().is_symlink() {
            let link = fs::read_link(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            ("link", link.to_string_lossy().into_owned().into_bytes())
        } else {
            use std::os::unix::fs::PermissionsExt;
            let kind = if meta.permissions().mode() & 0o111 != 0 {
                "exec"
            } else {
                "file"
            };
            (
                kind,
                fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?,
            )
        };
        frame(&mut hasher, relative.as_bytes());
        frame(&mut hasher, kind.as_bytes());
        frame(&mut hasher, &bytes);
    }
    Ok(hex(&hasher.finalize()))
}

fn walk(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            walk(root, &path, files)?;
        } else {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            files.push((relative, path));
        }
    }
    Ok(())
}

/// Each part with its length first, so no two lists of parts hash the same bytes.
pub(crate) fn frame(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("eval-version-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, relative: &str, text: &str) {
        let path = dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn the_tree_hash_leaves_out_benchmarks_and_root_markdown_only() {
        let dir = temp("hash");
        write(&dir, "factory.yaml", "name: f\n");
        write(&dir, "workers/a/worker.md", "Do it.\n");
        let first = tree_hash(&dir).unwrap();

        write(&dir, "CHANGELOG.md", "# 1.0.1\n");
        write(&dir, "README.MD", "Hi.\n");
        write(&dir, "benchmarks/core/tasks/t.yaml", "title: t\n");
        assert_eq!(tree_hash(&dir).unwrap(), first);

        write(&dir, "workers/a/worker.md", "Do it well.\n");
        let prompt = tree_hash(&dir).unwrap();
        assert_ne!(prompt, first);

        // Markdown below the root is a prompt or a skill: a run reads it.
        write(&dir, "stages/notes.md", "x\n");
        assert_ne!(tree_hash(&dir).unwrap(), prompt);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_moved_file_or_a_changed_mode_changes_the_hash() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("moved");
        write(&dir, "a/b", "x");
        let first = hash_dir(&dir, &|_| false).unwrap();
        fs::set_permissions(dir.join("a/b"), fs::Permissions::from_mode(0o755)).unwrap();
        let exec = hash_dir(&dir, &|_| false).unwrap();
        assert_ne!(exec, first);
        fs::create_dir_all(dir.join("c")).unwrap();
        fs::rename(dir.join("a/b"), dir.join("c/b")).unwrap();
        assert_ne!(hash_dir(&dir, &|_| false).unwrap(), exec);
        fs::remove_dir_all(&dir).unwrap();
    }
}
