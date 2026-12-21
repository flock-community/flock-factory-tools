//! What a factory's hook folders say about paths in the product repository.

use std::collections::BTreeSet;

use claude_code::write_pattern;
use profile::Factory;
use profile::literal_path;
use serde_json::Value;

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// The paths every worker's write rules name, as they must exist in the repository: the
/// literal part before the first glob character. Sorted, without duplicates.
pub fn write_paths(factory: &Factory) -> Vec<String> {
    let mut paths = BTreeSet::new();
    for worker in factory.workers.values() {
        for dir in factory.hooks_for(worker) {
            for rule in strings(&dir.settings["permissions"]["allow"]) {
                if let Some(path) = write_pattern(rule).and_then(literal_path) {
                    paths.insert(path);
                }
            }
        }
    }
    paths.into_iter().collect()
}
