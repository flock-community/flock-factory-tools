//! What a factory's hook folders say about paths in the product repository.

use std::collections::BTreeSet;

use claude_code::write_pattern;
use profile::Factory;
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

/// `src/**` → `src`, `src/acceptanceTest/**` → `src/acceptanceTest`, `src/*.kt` → `src`,
/// `build.gradle.kts` → itself. `None` when nothing literal is left (`**`, `*.md`) or the
/// pattern is outside the repository (`//abs`, `~/home`).
pub(crate) fn literal_path(pattern: &str) -> Option<String> {
    if pattern.starts_with("//") || pattern.starts_with('~') {
        return None;
    }
    // Claude Code reads `/x` and `./x` from the project root.
    let pattern = pattern
        .strip_prefix("./")
        .or_else(|| pattern.strip_prefix('/'))
        .unwrap_or(pattern);
    let path = match pattern.find(['*', '?', '[']) {
        Some(at) => pattern[..at].rsplit_once('/').map_or("", |(dir, _)| dir),
        None => pattern.trim_end_matches('/'),
    };
    (!path.is_empty()).then(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_part_of_a_write_pattern() {
        assert_eq!(literal_path("src/**").as_deref(), Some("src"));
        assert_eq!(
            literal_path("src/acceptanceTest/**").as_deref(),
            Some("src/acceptanceTest")
        );
        assert_eq!(literal_path("src/main/*.kt").as_deref(), Some("src/main"));
        assert_eq!(
            literal_path("build.gradle.kts").as_deref(),
            Some("build.gradle.kts")
        );
        assert_eq!(
            literal_path("gradle/libs.versions.toml").as_deref(),
            Some("gradle/libs.versions.toml")
        );
        assert_eq!(literal_path("./docs/**").as_deref(), Some("docs"));
        assert_eq!(literal_path("/docs/").as_deref(), Some("docs"));
        assert_eq!(literal_path("docs/a?c/x").as_deref(), Some("docs"));
        assert_eq!(literal_path("**"), None);
        // A rule for every module names no folder of its own.
        assert_eq!(literal_path("**/src/**"), None);
        assert_eq!(literal_path("**/src/acceptanceTest/**"), None);
        assert_eq!(literal_path("*.md"), None);
        assert_eq!(literal_path("//etc/**"), None);
        assert_eq!(literal_path("~/notes/**"), None);
    }
}
