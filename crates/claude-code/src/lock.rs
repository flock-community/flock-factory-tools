//! What sync wrote, so the runtime can refuse files that changed since: `.claude/factory.json`,
//! committed, for the files under `.claude/`, and `.factory/sync.lock` for this machine's.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::error::{Error, io};

pub(crate) const LOCK: &str = ".factory/sync.lock";
/// Committed with the files it describes, so a fresh clone knows which files are sync's.
pub(crate) const RECORD: &str = ".claude/factory.json";
/// Written before the first file and removed after both records, so a sync that stopped
/// halfway still knows which files it owns, and nothing verifies meanwhile.
pub(crate) const PENDING: &str = ".factory/sync.pending";

const NEVER: &str = "this repository was never synced: run `factory sync <factory>`";
const NOT_HERE: &str =
    "this repository was synced, but never on this machine: run `factory sync <factory>`";
const HALFWAY: &str = "a sync stopped halfway: run `factory sync <factory>` again";
const OLD_LAYOUT: &str = ".factory/sync.lock is from the older layout, without .claude/factory.json: run `factory sync <factory>`";
const NO_RECORD: &str = ".claude/factory.json is missing, though this machine was synced: restore it from git or run `factory sync <factory>`";

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Both records of a finished sync.
struct Records {
    record: Value,
    lock: Value,
}

impl Records {
    /// Every hash both records hold: `.claude/` from the record, `.factory/` from the lock.
    fn hashes(&self) -> Map<String, Value> {
        let mut all = files_under(&self.record, ".claude/");
        all.extend(files_under(&self.lock, ".factory/"));
        all
    }
}

fn files_under(value: &Value, prefix: &str) -> Map<String, Value> {
    value["files"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(path, _)| path.starts_with(prefix))
        .map(|(path, hash)| (path.clone(), hash.clone()))
        .collect()
}

fn read_json(product_repo: &Path, name: &str) -> Result<Option<Value>, Error> {
    let path = product_repo.join(name);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| Error::Stale(vec![format!("{name} is not valid JSON: {e}")])),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io(&path, error)),
    }
}

/// A lock from before the record held the `.claude/` files and the deny rules itself.
fn old_layout(lock: &Value) -> bool {
    lock["files"]
        .as_object()
        .is_some_and(|files| files.keys().any(|path| !path.starts_with(".factory/")))
}

/// The records of a finished sync, `None` when this repository was never synced, or why they
/// can't be used.
fn records(product_repo: &Path) -> Result<Option<Records>, Error> {
    let record = read_json(product_repo, RECORD)?;
    let lock = read_json(product_repo, LOCK)?;
    if product_repo.join(PENDING).exists() {
        return Err(Error::NotSynced(HALFWAY.into()));
    }
    let (record, lock) = match (record, lock) {
        (None, None) => return Ok(None),
        (Some(_), None) => return Err(Error::NotSynced(NOT_HERE.into())),
        (None, Some(lock)) if old_layout(&lock) => {
            return Err(Error::NotSynced(OLD_LAYOUT.into()));
        }
        (None, Some(_)) => return Err(Error::NotSynced(NO_RECORD.into())),
        (Some(record), Some(lock)) => (record, lock),
    };
    let named = |value: &Value| {
        format!(
            "{} {}",
            value["factory"]["name"].as_str().unwrap_or_default(),
            value["factory"]["version"].as_str().unwrap_or_default()
        )
    };
    if named(&record) != named(&lock) {
        return Err(Error::NotSynced(format!(
            "the committed {RECORD} is for {}, but this machine was synced for {}: run `factory sync <factory>`",
            named(&record),
            named(&lock)
        )));
    }
    Ok(Some(Records { record, lock }))
}

fn synced(product_repo: &Path) -> Result<Records, Error> {
    records(product_repo)?.ok_or_else(|| Error::NotSynced(NEVER.into()))
}

/// The paths an earlier sync wrote: from the record, the lock (of either layout), and an
/// unfinished sync's pending list. Read leniently, since this is what lets the next sync
/// repair them. Only paths under sync's own directories count, so a damaged record can't make
/// sync delete anything else.
pub(crate) fn owned(product_repo: &Path) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    let read = |name: &str| read_json(product_repo, name).ok().flatten();
    for name in [RECORD, LOCK] {
        if let Some(Value::Object(files)) = read(name).map(|value| value["files"].clone()) {
            paths.extend(files.keys().cloned());
        }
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

/// Checks every file both records list: `.factory/**` in `product_repo`, the rest under `root`
/// (the main checkout, or a run's worktree), whose record must be the main checkout's.
pub fn verify(product_repo: &Path, root: &Path) -> Result<(), Error> {
    let records = synced(product_repo)?;
    let mut result = compare(product_repo, root, records.hashes().iter());
    if root != product_repo {
        let ours =
            fs::read(product_repo.join(RECORD)).map_err(|e| io(&product_repo.join(RECORD), e))?;
        let difference = match fs::read(root.join(RECORD)) {
            Ok(theirs) if theirs == ours => None,
            Ok(_) => Some(format!("{RECORD}: changed")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Some(format!("{RECORD}: missing"))
            }
            Err(error) => Some(format!("{RECORD}: {error}")),
        };
        if let Some(difference) = difference {
            result = match result {
                Ok(()) => Err(Error::Stale(vec![difference])),
                Err(Error::Stale(mut differences)) => {
                    differences.push(difference);
                    Err(Error::Stale(differences))
                }
                other => other,
            };
        }
    }
    result
}

/// Checks one worker's four files in `.factory/workers/<worker>/` against `sync.lock`: what a
/// launcher passes to Claude Code must be what `sync` wrote.
pub fn verify_worker(product_repo: &Path, worker: &str) -> Result<(), Error> {
    let files = synced(product_repo)?.hashes();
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

/// What this machine's sync recorded, `None` when the repository was never synced. Refused,
/// with what to do, when the repository was synced but not on this machine, when the committed
/// record is for another factory version than the lock, when a sync stopped halfway, and for
/// a lock of the older layout.
pub fn read_lock(product_repo: &Path) -> Result<Option<SyncLock>, Error> {
    let Some(Records { lock, .. }) = records(product_repo)? else {
        return Ok(None);
    };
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

/// Where this machine's lock says the factory is, without judging the records: `run start` and
/// `doctor` name the factory from it also when they go on to refuse the records.
pub fn recorded_factory_path(product_repo: &Path) -> Option<PathBuf> {
    let lock = read_json(product_repo, LOCK).ok().flatten()?;
    lock["factory"]["path"]
        .as_str()
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

/// The files a launcher passes for one worker.
const WORKER_FILES: [&str; 4] = ["settings.json", "worker.json", "mcp.json", "prompt.md"];

/// The paths both records list and the record itself, sorted: `.factory/**` of the main
/// checkout and the files under `.claude/` that the product repository commits.
pub fn locked_files(product_repo: &Path) -> Result<Vec<String>, Error> {
    let mut paths: Vec<String> = synced(product_repo)?.hashes().keys().cloned().collect();
    paths.push(RECORD.to_string());
    paths.sort();
    Ok(paths)
}

/// What a run keeps of a finished sync, so its launcher reads the same files for as long as it
/// runs: every worker file under `.factory/`, `sync.lock` and the committed record, which a
/// run's worktree is checked against. The rest is under `.claude/`, committed, and so already
/// in the run's worktree as it was when the run started.
pub fn run_files(product_repo: &Path) -> Result<Vec<String>, Error> {
    let mut paths: Vec<String> = synced(product_repo)?
        .hashes()
        .keys()
        .filter(|path| path.starts_with(".factory/"))
        .cloned()
        .collect();
    paths.extend([LOCK.to_string(), RECORD.to_string()]);
    paths.sort();
    Ok(paths)
}

/// The deny rules in `.claude/settings.json` that an earlier sync wrote: the record's, else an
/// old-layout lock's. A lock from before sync wrote any has none.
pub(crate) fn owned_deny(product_repo: &Path) -> Vec<String> {
    let read = |name: &str| read_json(product_repo, name).ok().flatten();
    let source = read(RECORD).or_else(|| read(LOCK));
    source
        .as_ref()
        .and_then(|value| value["settingsDeny"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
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
