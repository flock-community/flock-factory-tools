//! The write check at the quiet point: deny rules are best effort inside a shell, this isn't.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::error::{Error, io};
pub use profile::matches;

/// The paths a worker may change: its `Edit(…)`/`Write(…)` allow patterns minus its
/// `Edit(…)`/`Write(…)` deny patterns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritePolicy {
    /// `write` from `worker.json`.
    pub write: Vec<String>,
    /// The `Edit(…)` and `Write(…)` deny patterns from `settings.json`.
    pub deny: Vec<String>,
}

impl WritePolicy {
    /// Reads `worker.json` and `settings.json` from a worker's synced directory,
    /// `<product-repo>/.factory/workers/<name>/`.
    pub fn load(worker_dir: &Path) -> Result<Self, Error> {
        let worker = read_json(&worker_dir.join("worker.json"))?;
        let settings = read_json(&worker_dir.join("settings.json"))?;
        let write = strings(&worker["write"]);
        let mut deny: Vec<String> = Vec::new();
        for rule in strings(&settings["permissions"]["deny"]) {
            if let Some(pattern) = write_pattern(&rule)
                && !deny.iter().any(|p| p == pattern)
            {
                deny.push(pattern.to_string());
            }
        }
        Ok(WritePolicy { write, deny })
    }

    /// Whether a changed path (relative to the workspace root) is one this worker may change.
    pub fn covers(&self, relative_path: &str) -> bool {
        self.write.iter().any(|p| matches(p, relative_path))
            && !self.deny.iter().any(|p| matches(p, relative_path))
    }
}

/// The pattern of an `Edit(<pattern>)` or `Write(<pattern>)` rule.
pub fn write_pattern(rule: &str) -> Option<&str> {
    ["Edit(", "Write("]
        .iter()
        .find_map(|prefix| rule.strip_prefix(prefix))
        .and_then(|rest| rest.strip_suffix(')'))
}

fn read_json(path: &Path) -> Result<Value, Error> {
    let text = fs::read_to_string(path).map_err(|e| io(path, e))?;
    serde_json::from_str(&text).map_err(|e| Error::Io(format!("{}: {e}", path.display())))
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}
