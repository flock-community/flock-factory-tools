//! Path patterns and `WritePolicy::covers`.

mod common;

use claude_code::{WritePolicy, matches, sync, worker_dir, write_pattern};
use common::*;

#[test]
fn double_star_spans_any_number_of_segments() {
    assert!(matches("src/**", "src/a.kt"));
    assert!(matches("src/**", "src/main/kotlin/a.kt"));
    assert!(!matches("src/**", "srcx/a.kt"));
    assert!(!matches("src/**", "other/src/a.kt"));
    assert!(matches("**/build.gradle.kts", "build.gradle.kts"));
    assert!(matches("**/build.gradle.kts", "a/b/build.gradle.kts"));
    assert!(matches("src/**/test/*.kt", "src/test/A.kt"));
    assert!(matches("src/**/test/*.kt", "src/x/y/test/A.kt"));
    assert!(!matches("src/**/test/*.kt", "src/x/test/sub/A.kt"));
}

#[test]
fn star_and_question_mark_stay_within_a_segment() {
    assert!(matches("*.md", "README.md"));
    assert!(matches("docs/*", "docs/a"));
    assert!(!matches("docs/*", "docs/a/b"));
    assert!(matches("a?c", "abc"));
    assert!(matches("a?c", "aéc"));
    assert!(!matches("a?c", "ac"));
    assert!(!matches("a?c", "a/c"));
    assert!(matches("*", "Makefile"));
}

#[test]
fn a_pattern_without_a_slash_matches_at_any_depth() {
    assert!(matches("*.lock", "Cargo.lock"));
    assert!(matches("*.lock", "deep/down/yarn.lock"));
    assert!(matches("*.md", "docs/README.md"));
    assert!(!matches("*.md", "docs/README.mdx"));
    assert!(matches("build.gradle.kts", "sub/build.gradle.kts"));
    assert!(matches("a?c", "x/abc"));
    assert!(matches("*", "src/Makefile"));
}

#[test]
fn a_pattern_with_a_slash_stays_anchored_at_the_root() {
    assert!(matches("docs/*.md", "docs/a.md"));
    assert!(!matches("docs/*.md", "x/docs/a.md"));
    assert!(!matches("src/**", "other/src/a.kt"));
    assert!(matches("./*.md", "README.md"));
    assert!(!matches("./*.md", "docs/README.md"));
    assert!(matches("**/secret", "a/secret"));
}

/// The rules a factory needs for a product with several Gradle modules.
#[test]
fn a_leading_double_star_reaches_a_folder_in_any_module() {
    assert!(matches("**/src/**", "src/main/kotlin/A.kt"));
    assert!(matches("**/src/**", "shared/src/commonMain/kotlin/A.kt"));
    assert!(!matches("**/src/**", "shared/build.gradle.kts"));
    assert!(matches(
        "**/src/acceptanceTest/**",
        "src/acceptanceTest/kotlin/T.kt"
    ));
    assert!(matches(
        "**/src/acceptanceTest/**",
        "server/src/acceptanceTest/kotlin/T.kt"
    ));
    assert!(!matches(
        "**/src/acceptanceTest/**",
        "server/src/test/kotlin/T.kt"
    ));
    assert!(matches(
        "**/src/*Test/**",
        "shared/src/commonTest/kotlin/T.kt"
    ));
    assert!(matches("**/src/*Test/**", "src/acceptanceTest/kotlin/T.kt"));
    assert!(!matches(
        "**/src/*Test/**",
        "shared/src/commonMain/kotlin/A.kt"
    ));
}

#[test]
fn everything_else_is_literal() {
    assert!(matches("[ab].txt", "[ab].txt"));
    assert!(!matches("[ab].txt", "a.txt"));
    assert!(matches("{a,b}", "{a,b}"));
    assert!(matches("a**b", "axyzb"));
    assert!(!matches("a**b", "ax/yb"));
    assert!(matches("./src/**", "src/a"));
    assert!(matches("", ""));
    assert!(!matches("", "a"));
}

fn policy(write: &[&str], deny: &[&str]) -> WritePolicy {
    WritePolicy {
        write: write.iter().map(|s| s.to_string()).collect(),
        deny: deny.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn covers_a_tree_minus_a_denied_tree_inside_it() {
    let builder = policy(&["src/**"], &["src/acceptanceTest/**"]);
    assert!(builder.covers("src/main/kotlin/Price.kt"));
    assert!(builder.covers("src/test/kotlin/PriceTest.kt"));
    assert!(!builder.covers("src/acceptanceTest/kotlin/PriceIT.kt"));
    assert!(!builder.covers("build.gradle.kts"));
    assert!(!builder.covers("docs/src/a.md"));
}

#[test]
fn covers_files_by_name_at_any_depth_and_by_path_at_the_root_only() {
    let p = policy(
        &["build.gradle.kts", "*.md", "./settings.gradle.kts"],
        &["SECURITY.md"],
    );
    assert!(p.covers("build.gradle.kts"));
    assert!(p.covers("sub/build.gradle.kts"));
    assert!(p.covers("README.md"));
    assert!(p.covers("docs/README.md"));
    assert!(!p.covers("SECURITY.md"));
    assert!(!p.covers("docs/SECURITY.md"));
    assert!(p.covers("settings.gradle.kts"));
    assert!(!p.covers("sub/settings.gradle.kts"));
}

#[test]
fn covers_odd_patterns() {
    let p = policy(&["**", "./gen/**"], &["**/*.lock", "?.txt", "**/secret/**"]);
    assert!(p.covers("anything/at/all.kt"));
    assert!(!p.covers("Cargo.lock"));
    assert!(!p.covers("deep/down/yarn.lock"));
    assert!(!p.covers("a.txt"));
    assert!(p.covers("ab.txt"));
    assert!(!p.covers("x/secret/y"));
    assert!(policy(&["./gen/**"], &[]).covers("gen/a.kt"));
    assert!(!policy(&[], &[]).covers("a"));
    assert!(!policy(&["src/**"], &["**"]).covers("src/a"));
}

#[test]
fn load_reads_write_patterns_and_edit_and_write_denies() {
    let dir = factory_without_sources();
    write(
        &dir,
        "hooks/claude-code/builder/settings.json",
        r#"{ "permissions": { "allow": ["Edit(src/**)", "Write(build.gradle.kts)", "Bash(./gradlew:*)"],
                              "deny": ["Read(secrets/**)", "Bash(rm:*)"] } }"#,
    );
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let p = WritePolicy::load(&worker_dir(&repo, "builder")).unwrap();
    assert_eq!(p.write, ["src/**", "build.gradle.kts"]);
    assert_eq!(
        p.deny,
        [
            "src/acceptanceTest/**",
            "config/detekt/**",
            "src/test/kotlin/architecture/**",
            "src/main/resources/db/migration/**",
            ".github/**",
            ".claude/**",
            ".factory/**",
        ]
    );
    assert!(p.covers("src/main/kotlin/A.kt"));
    assert!(p.covers("build.gradle.kts"));
    assert!(!p.covers("src/main/resources/db/migration/V2__x.sql"));
    assert!(!p.covers("secrets/key"));
    // The reviewer has no write rule at all.
    let reviewer = WritePolicy::load(&worker_dir(&repo, "reviewer")).unwrap();
    assert!(!reviewer.covers("src/main/kotlin/A.kt"));
}

#[test]
fn only_edit_and_write_rules_name_paths() {
    assert_eq!(write_pattern("Edit(src/**)"), Some("src/**"));
    assert_eq!(write_pattern("Write(a.txt)"), Some("a.txt"));
    assert_eq!(write_pattern("Read(src/**)"), None);
    assert_eq!(write_pattern("Bash(./gradlew:*)"), None);
}
