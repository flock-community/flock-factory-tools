//! Locked append of one event to a log, enforcing the writer rules and close policy.

use std::path::Path;

use serde_json::Value;

use crate::rule::Diagnostic;

/// What a successful append did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appended {
    /// The event was written.
    Written,
    /// An equal event with the same `eid` was already in the log; nothing was written.
    AlreadyPresent,
}

/// Append `event` to `log` under an exclusive lock, or refuse with diagnostics.
pub fn append(_log: &Path, _event: &Value) -> Result<Appended, Vec<Diagnostic>> {
    todo!()
}
