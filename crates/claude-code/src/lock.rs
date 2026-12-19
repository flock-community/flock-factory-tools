//! `.factory/sync.lock`: what sync wrote, so the runtime can refuse files that changed since.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::error::{Error, io};

pub(crate) const LOCK: &str = ".factory/sync.lock";
/// Written before the first file and removed after the lock, so a sync that stopped halfway
/// still knows which files it owns.
pub(crate) const PENDING: &str = ".factory/sync.pending";

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The paths an earlier sync wrote: from the lock, and from an unfinished sync's pending list.
/// Only paths under sync's own directories count, so a damaged lock can't make sync delete
/// anything else.
pub(crate) fn owned(product_repo: &Path) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    let read = |name: &str| -> Option<Value> {
        let text = fs::read_to_string(product_repo.join(name)).ok()?;
        serde_json::from_str(&text).ok()
    };
    if let Some(Value::Object(files)) = read(LOCK).map(|lock| lock["files"].clone()) {
        paths.extend(files.keys().cloned());
    }
    if let Some(Value::Array(list)) = read(PENDING) {
        paths.extend(list.iter().filter_map(Value::as_str).map(str::to_string));
    }
    paths.retain(|p| ownable(p));
    paths
}

fn ownable(path: &str) -> bool {
    let inside = [".claude/skills/", ".claude/commands/", ".factory/workers/"]
        .iter()
        .any(|dir| path.starts_with(dir));
    inside
        && !path
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
}

/// Checks every file in `sync.lock`: `.factory/**` in `product_repo`, the rest under `root`
/// (the main checkout, or a run's worktree).
pub fn verify(product_repo: &Path, root: &Path) -> Result<(), Error> {
    let files = locked_hashes(product_repo)?;
    compare(product_repo, root, files.iter())
}

/// Checks one worker's four files in `.factory/workers/<worker>/` against `sync.lock`: what a
/// launcher passes to Claude Code must be what `sync` wrote.
pub fn verify_worker(product_repo: &Path, worker: &str) -> Result<(), Error> {
    let files = locked_hashes(product_repo)?;
    let mut differences = Vec::new();
    let mut listed = Vec::new();
    for name in WORKER_FILES {
        let relative = format!(".factory/workers/{worker}/{name}");
        match files.get(&relative) {
            Some(expected) => listed.push((relative, expected.clone())),
            None => differences.push(format!("{relative}: not in {LOCK}")),
        }
    }
    if !differences.is_empty() {
        return Err(Error::Stale(differences));
    }
    compare(
        product_repo,
        product_repo,
        listed.iter().map(|(p, e)| (p, e)),
    )
}

/// What `sync.lock` says about the factory it was written for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncLock {
    /// The factory's `name`.
    pub factory: String,
    /// The factory's `x-version`.
    pub version: String,
    /// The Claude Code version installed when the files were written.
    pub claude_code: String,
    /// The factory's directory, absolute; `None` in a lock from before sync recorded it.
    pub path: Option<PathBuf>,
}

/// `sync.lock` of `product_repo`, or `None` when it was never synced.
pub fn read_lock(product_repo: &Path) -> Result<Option<SyncLock>, Error> {
    let path = product_repo.join(LOCK);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io(&path, error)),
    };
    let lock: Value = serde_json::from_str(&text)
        .map_err(|e| Error::Stale(vec![format!("{LOCK} is not valid JSON: {e}")]))?;
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    Ok(Some(SyncLock {
        factory: text(&lock["factory"]["name"]),
        version: text(&lock["factory"]["version"]),
        claude_code: text(&lock["claudeCode"]),
        path: lock["factory"]["path"]
            .as_str()
            .filter(|path| !path.is_empty())
            .map(PathBuf::from),
    }))
}

/// The files a launcher passes for one worker.
const WORKER_FILES: [&str; 4] = ["settings.json", "worker.json", "mcp.json", "prompt.md"];

/// The paths `sync.lock` lists, sorted: `.factory/**` of the main checkout and the files under
/// `.claude/` that the product repository commits.
pub fn locked_files(product_repo: &Path) -> Result<Vec<String>, Error> {
    Ok(locked_hashes(product_repo)?.keys().cloned().collect())
}

/// The deny rules in `.claude/settings.json` that an earlier sync wrote. A lock from before sync
/// wrote any has none.
pub(crate) fn owned_deny(product_repo: &Path) -> Vec<String> {
    let lock: Option<Value> = fs::read_to_string(product_repo.join(LOCK))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    lock.as_ref()
        .and_then(|lock| lock["settingsDeny"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn locked_hashes(product_repo: &Path) -> Result<Map<String, Value>, Error> {
    let path = product_repo.join(LOCK);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::Stale(vec![format!(
                "{LOCK} is missing: this repository was never synced, or a sync stopped halfway"
            )]));
        }
        Err(error) => return Err(io(&path, error)),
    };
    let lock: Value = serde_json::from_str(&text)
        .map_err(|e| Error::Stale(vec![format!("{LOCK} is not valid JSON: {e}")]))?;
    match lock.get("files") {
        Some(Value::Object(files)) => Ok(files.clone()),
        _ => Err(Error::Stale(vec![format!("{LOCK} has no `files`")])),
    }
}

fn compare<'a>(
    product_repo: &Path,
    root: &Path,
    files: impl Iterator<Item = (&'a String, &'a Value)>,
) -> Result<(), Error> {
    let mut differences = Vec::new();
    for (relative, expected) in files {
        let base = if relative.starts_with(".factory/") {
            product_repo
        } else {
            root
        };
        match fs::read(base.join(relative)) {
            Ok(bytes) => {
                if Some(sha256_hex(&bytes).as_str()) != expected.as_str() {
                    differences.push(format!("{relative}: changed"));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                differences.push(format!("{relative}: missing"));
            }
            Err(error) => differences.push(format!("{relative}: {error}")),
        }
    }
    if differences.is_empty() {
        Ok(())
    } else {
        Err(Error::Stale(differences))
    }
}
