//! Whether `CODEOWNERS` gives a protected path an owner.
//!
//! Handled: comments, blank lines, `/` anchoring (leading or inner slash), a trailing `/` for
//! directories only, `*`, `?` and `**`, a pattern that names a directory covering everything
//! under it, the last matching line winning, and a line without owners taking ownership away.
//! Not handled: `[...]` character classes, `\` escapes, and GitHub's rule that `dir/*` covers
//! only the files directly in `dir`: here it also covers the directories in it.

use claude_code::matches;

/// Where GitHub looks, in its order: the first file found is the one that counts.
pub const LOCATIONS: [&str; 3] = [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"];

/// Whether the file's text gives every path under `pattern`'s literal part an owner.
/// `is_dir` says whether that literal part is a directory.
pub fn owns(codeowners: &str, pattern: &str, is_dir: bool) -> bool {
    let base = crate::rules::literal_path(pattern);
    let mut owned = false;
    for line in codeowners.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words = line.split_whitespace();
        let Some(rule) = words.next() else { continue };
        let has_owners = words.next().is_some();
        let hit = match &base {
            Some(base) => covers(rule, base, is_dir),
            None => matches!(rule, "*" | "**" | "/**"),
        };
        if hit {
            owned = has_owners;
        }
    }
    owned
}

/// Whether the CODEOWNERS pattern `rule` matches `path` or a directory that holds it.
fn covers(rule: &str, path: &str, is_dir: bool) -> bool {
    let dir_only = rule.ends_with('/');
    let rule = rule.trim_end_matches('/');
    let anchored = rule.starts_with('/') || rule.contains('/');
    let rule = rule.trim_start_matches('/');
    if rule.is_empty() {
        return false;
    }
    // `matches` anchors a pattern only when it has a slash, as gitignore does.
    let rule = if anchored && !rule.contains('/') {
        format!("./{rule}")
    } else {
        rule.to_string()
    };
    let segments: Vec<&str> = path.split('/').collect();
    (1..=segments.len()).any(|n| {
        let candidate = segments[..n].join("/");
        let candidate_is_dir = n < segments.len() || is_dir;
        (!dir_only || candidate_is_dir) && matches(&rule, &candidate)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_line_owns_everything_under_it() {
        let file = "# owners\n/config/ @lint-team\n";
        assert!(owns(file, "config/lint/**", true));
        assert!(!owns(file, ".github/**", true));
    }

    #[test]
    fn the_same_pattern_owns_its_path() {
        assert!(owns("/config/lint/** @a\n", "config/lint/**", true));
        assert!(owns("/.github/** @a\n", ".github/**", true));
        assert!(owns(".github/ @a\n", ".github/**", true));
    }

    #[test]
    fn a_star_owns_everything() {
        assert!(owns("* @everyone\n", "config/lint/**", true));
        assert!(owns("* @everyone\n", "**/*.pem", false));
        assert!(!owns("/docs/ @a\n", "**/*.pem", false));
    }

    #[test]
    fn an_unanchored_name_matches_at_any_depth() {
        assert!(owns("lint @a\n", "config/lint/**", true));
        assert!(!owns("/lint @a\n", "config/lint/**", true));
    }

    #[test]
    fn a_trailing_slash_needs_a_directory() {
        assert!(!owns("build.txt/ @a\n", "build.txt", false));
        assert!(owns("build.txt @a\n", "build.txt", false));
    }

    #[test]
    fn the_last_matching_line_wins() {
        let file = "* @everyone\n/config/lint/\n";
        assert!(!owns(file, "config/lint/**", true));
        let file = "/config/lint/\n* @everyone\n";
        assert!(owns(file, "config/lint/**", true));
    }

    #[test]
    fn comments_are_not_owners() {
        assert!(!owns("# /config/ @a\n", "config/lint/**", true));
    }
}
