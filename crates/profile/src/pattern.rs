//! Path patterns as Claude Code's rules and `CODEOWNERS` read them.

/// Whether `path` (relative, `/`-separated) matches `pattern`: `**` is any number of path
/// segments, `*` any characters within one segment, `?` one character. Nothing else is special.
/// A pattern without a `/` matches at any depth; one with a `/`, `./x` included, is anchored at
/// the workspace root.
pub fn matches(pattern: &str, path: &str) -> bool {
    // Claude Code's path rules follow gitignore, where only a slash anchors a pattern.
    let anchored = pattern.contains('/');
    let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
    let mut pattern: Vec<&str> = pattern.split('/').collect();
    if !anchored {
        pattern.insert(0, "**");
    }
    let path: Vec<&str> = path.split('/').collect();
    segments(&pattern, &path)
}

fn segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| segments(rest, &path[skip..])),
        Some((first, rest)) => match path.split_first() {
            Some((segment, path_rest)) => {
                segment_matches(first.as_bytes(), segment.as_bytes()) && segments(rest, path_rest)
            }
            None => false,
        },
    }
}

fn segment_matches(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) => (0..=text.len()).any(|skip| segment_matches(rest, &text[skip..])),
        Some((b'?', rest)) => {
            // One character, not one byte.
            let width = text.first().map_or(0, |b| utf8_width(*b)).min(text.len());
            width > 0 && segment_matches(rest, &text[width..])
        }
        Some((c, rest)) => text.first() == Some(c) && segment_matches(rest, &text[1..]),
    }
}

fn utf8_width(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

/// `src/**` → `src`, `src/acceptanceTest/**` → `src/acceptanceTest`, `src/*.kt` → `src`,
/// `build.gradle.kts` → itself. `None` when nothing literal is left (`**`, `*.md`) or the
/// pattern is outside the repository (`//abs`, `~/home`).
pub fn literal_path(pattern: &str) -> Option<String> {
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
