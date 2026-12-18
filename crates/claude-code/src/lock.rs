//! `.factory/sync.lock`: what sync wrote, so the runtime can refuse files that changed since.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;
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
    let Some(files) = lock["files"].as_object() else {
        return Err(Error::Stale(vec![format!("{LOCK} has no `files`")]));
    };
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
