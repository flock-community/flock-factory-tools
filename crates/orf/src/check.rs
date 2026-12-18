//! Gate checks over a view: open blocking threads and tag thresholds.

use serde_json::Value;

/// One tag that failed a [`tag_below`] check.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// JSON pointer to the failing tag.
    pub at: String,
    /// The failing value.
    pub value: f64,
}

/// Ids of root comments with `blocking: true` that are still open.
pub fn no_open_blocking(_view: &Value) -> Vec<String> {
    todo!()
}

/// Tags with this `id` whose `value` is not strictly below `value`.
pub fn tag_below(_view: &Value, _id: &str, _value: f64) -> Vec<Failure> {
    todo!()
}
