//! Whether `CODEOWNERS` gives a protected path an owner.
//!
//! Handled: comments, blank lines, `/` anchoring (leading or inner slash), a trailing `/` for
//! directories only, `*`, `?` and `**`, a pattern that names a directory covering everything
//! under it, the last matching line winning, and a line without owners taking ownership away.
//! Not handled: `[...]` character classes, `\` escapes, and GitHub's rule that `dir/*` covers
//! only the files directly in `dir`: here it also covers the directories in it.

use crate::pattern::{literal_path, matches};

/// Where GitHub looks, in its order: the first file found is the one that counts.
pub const CODEOWNERS: [&str; 3] = [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"];

/// Whether the file's text gives every path under `pattern`'s literal part an owner.
/// `is_dir` says whether that literal part is a directory.
pub fn owns(codeowners: &str, pattern: &str, is_dir: bool) -> bool {
    let base = literal_path(pattern);
    let mut owned = false;
    for line in codeowners.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words = line.split_whitespace();
        let Some(rule) = words.next() else { continue };
        // An owner is a `@user`, an `@org/team` or an e-mail address; GitHub ignores a line with
        // anything else, such as a template's `<your-name>` that nobody filled in.
        let has_owners = words.next().is_some_and(|word| word.contains('@'));
        let hit = match &base {
            Some(base) => covers(rule, base, is_dir),
            None => {
                matches!(rule, "*" | "**" | "/**")
                    || any_depth(pattern, is_dir).is_some_and(|p| covers_any_depth(rule, &p))
            }
        };
        if hit {
            owned = has_owners;
        }
    }
    owned
}

/// A protected pattern that matches at any depth (`**/x`, `/**/x`, or a name without a slash),
/// as what follows the `**/`, and whether that is a directory. The literal part of such a
/// pattern is empty, which is why `literal_path` has nothing to offer.
fn any_depth(pattern: &str, is_dir: bool) -> Option<(String, bool)> {
    let mut rest = pattern
        .strip_prefix("./")
        .or_else(|| pattern.strip_prefix('/'))
        .unwrap_or(pattern);
    let mut deep = false;
    while let Some(tail) = rest.strip_prefix("**/") {
        rest = tail;
        deep = true;
    }
    let (rest, stars) = rest
        .strip_suffix("/**")
        .map_or((rest, false), |r| (r, true));
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() || (!deep && rest.contains('/')) {
        return None;
    }
    Some((rest.to_string(), is_dir || stars))
}

/// Whether `rule` owns `name` at any depth, or a directory above it. Only rules that are
/// themselves any-depth count: `/name` is the root alone.
fn covers_any_depth(rule: &str, (name, is_dir): &(String, bool)) -> bool {
    let dir_only = rule.ends_with('/');
    let rooted = rule.strip_prefix('/');
    let rule = rooted.unwrap_or(rule);
    let (rule, deep) = match rule.strip_prefix("**/") {
        Some(tail) => (tail, true),
        None => (rule, false),
    };
    let rule = rule.trim_end_matches('/');
    let rule = rule.strip_suffix("/**").unwrap_or(rule);
    if rule.is_empty() || (!deep && (rooted.is_some() || rule.contains('/'))) {
        return false;
    }
    name == rule && (!dir_only || *is_dir) || name.starts_with(&format!("{rule}/"))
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
        assert!(!owns("* <your-name>\n", "**/*.pem", false));
        assert!(owns("* ann@flock.community\n", "**/*.pem", false));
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
    fn any_depth_patterns_are_owned_in_every_spelling() {
        for protected in ["**/detekt.yml", "/**/detekt.yml"] {
            for line in [
                "**/detekt.yml @a",
                "/**/detekt.yml @a",
                "detekt.yml @a",
                "* @a",
                "/** @a",
            ] {
                assert!(
                    owns(&format!("{line}\n"), protected, false),
                    "{protected} {line}"
                );
            }
            assert!(!owns("/detekt.yml @a\n", protected, false), "{protected}");
            assert!(!owns("**/other.yml @a\n", protected, false), "{protected}");
        }
    }

    #[test]
    fn any_depth_directories_are_owned_with_or_without_the_trailing_stars() {
        let protected = "**/src/main/resources/db/migration/**";
        for line in [
            "**/src/main/resources/db/migration/** @a",
            "/**/src/main/resources/db/migration/** @a",
            "**/src/main/resources/db/migration/ @a",
            "**/src/main/resources/db/migration @a",
            "**/src/main/resources/ @a",
        ] {
            assert!(owns(&format!("{line}\n"), protected, true), "{line}");
        }
        assert!(!owns("**/db/other/** @a\n", protected, true));
        // A slash inside the pattern anchors it at the root.
        assert!(!owns(
            "src/main/resources/db/migration/ @a\n",
            protected,
            true
        ));
        assert!(owns("**/migration/** @a\n", "**/migration/**", true));
    }

    #[test]
    fn a_deeper_line_does_not_own_a_shallower_any_depth_pattern() {
        assert!(!owns("**/db/migration/** @a\n", "**/migration/**", true));
        assert!(owns("**/db/** @a\n", "**/db/migration/**", true));
    }

    #[test]
    fn a_later_ownerless_line_takes_any_depth_ownership_away() {
        for rule in ["**/detekt.yml", "/**/detekt.yml", "detekt.yml"] {
            let file = format!("**/detekt.yml @a\n{rule}\n");
            assert!(!owns(&file, "**/detekt.yml", false), "{rule}");
            let file = format!("{rule}\n**/detekt.yml @a\n");
            assert!(owns(&file, "**/detekt.yml", false), "{rule}");
        }
        let file = "**/db/migration/** @a\n**/db/migration/**\n";
        assert!(!owns(file, "**/db/migration/**", true));
    }

    #[test]
    fn comments_are_not_owners() {
        assert!(!owns("# /config/ @a\n", "config/lint/**", true));
    }
}
