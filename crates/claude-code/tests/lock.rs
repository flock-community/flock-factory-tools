//! `.factory/sync.lock` and `verify`.

mod common;

use std::fs;

use claude_code::{CLAUDE_CODE_VERSION, Error, sync, verify};
use common::*;
use serde_json::json;

#[test]
fn the_lock_records_factory_version_sources_and_every_file() {
    let sources = fixture_with_sources();
    let factory = load(&sources.factory);
    let repo = temp("repo");
    let report = sync(&factory, &repo, &options(sources.repos)).unwrap();
    let lock = json(&repo, ".factory/sync.lock");
    let path = fs::canonicalize(&sources.factory).unwrap();
    assert_eq!(
        lock["factory"],
        json!({ "name": "flock-factory", "path": path, "version": "2.0.0" })
    );
    let read = claude_code::read_lock(&repo).unwrap().unwrap();
    assert_eq!(read.path, Some(path));
    assert_eq!(lock["claudeCode"], CLAUDE_CODE_VERSION);
    assert_eq!(lock["claudeCodeCheckedAgainst"], CLAUDE_CODE_VERSION);
    let repos: Vec<&str> = lock["skillSources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["repo"].as_str().unwrap())
        .collect();
    assert_eq!(
        repos,
        [
            "github:mattpocock/skills",
            "github:obra/superpowers",
            "github:Kotlin/kotlin-agent-skills"
        ]
    );
    let files: Vec<&String> = lock["files"].as_object().unwrap().keys().collect();
    assert_eq!(files, report.written.iter().collect::<Vec<_>>());
    // Every written file except the lock itself, and nothing else.
    let mut on_disk: Vec<String> = snapshot(&repo).into_keys().collect();
    on_disk.retain(|p| p != ".factory/sync.lock");
    assert_eq!(on_disk, report.written);
    let sha = |text: &str| text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit());
    assert!(
        lock["files"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| sha(v.as_str().unwrap()))
    );
    assert!(!repo.join(".factory/sync.pending").exists());
}

#[test]
fn a_known_hash() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    write(&repo, ".claude/commands/gate.md", "abc");
    assert_eq!(
        verify(&repo, &repo),
        Err(Error::Stale(vec![
            ".claude/commands/gate.md: changed".to_string()
        ]))
    );
    let lock = json(&repo, ".factory/sync.lock");
    assert_ne!(
        lock["files"][".claude/commands/gate.md"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // FIPS 180-2 test vector for "abc".
    let mut patched = lock.clone();
    patched["files"][".claude/commands/gate.md"] =
        json!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    write(&repo, ".factory/sync.lock", &patched.to_string());
    verify(&repo, &repo).unwrap();
}

#[test]
fn verify_reports_changed_and_missing_files_and_ignores_extra_ones() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    verify(&repo, &repo).unwrap();

    write(&repo, "src/Main.kt", "fun main() {}\n");
    write(&repo, ".claude/skills/mine/SKILL.md", "mine\n");
    verify(&repo, &repo).unwrap();

    write(&repo, ".claude/skills/write-orf/SKILL.md", "changed\n");
    fs::remove_file(repo.join(".factory/workers/qa/prompt.md")).unwrap();
    let error = verify(&repo, &repo).unwrap_err();
    assert_eq!(
        error,
        Error::Stale(vec![
            ".claude/skills/write-orf/SKILL.md: changed".to_string(),
            ".factory/workers/qa/prompt.md: missing".to_string(),
        ])
    );
    let shown = error.to_string();
    assert!(shown.contains("run `factory sync"), "{shown}");
    assert!(shown.contains("commit the .claude files"), "{shown}");

    sync(&load(&dir), &repo, &no_sources()).unwrap();
    verify(&repo, &repo).unwrap();
}

#[test]
fn verify_checks_claude_files_in_a_worktree_and_factory_files_in_the_main_checkout() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let worktree = temp("worktree");
    copy_tree(&repo.join(".claude"), &worktree.join(".claude"));
    verify(&repo, &worktree).unwrap();

    // The worktree has no .factory/ at all: those files are read from the main checkout.
    assert!(!worktree.join(".factory").exists());
    write(&worktree, ".claude/commands/factory.md", "stale\n");
    assert_eq!(
        verify(&repo, &worktree),
        Err(Error::Stale(vec![
            ".claude/commands/factory.md: changed".to_string()
        ]))
    );
    write(
        &worktree,
        ".claude/commands/factory.md",
        &read(&repo, ".claude/commands/factory.md"),
    );
    write(&repo, ".factory/workers/qa/mcp.json", "{}\n");
    assert_eq!(
        verify(&repo, &worktree),
        Err(Error::Stale(vec![
            ".factory/workers/qa/mcp.json: changed".to_string()
        ]))
    );
}

#[test]
fn without_a_lock_nothing_verifies() {
    let repo = temp("repo");
    let Err(Error::Stale(differences)) = verify(&repo, &repo) else {
        panic!("a repository never synced must not verify");
    };
    assert_eq!(
        differences,
        [
            ".factory/sync.lock is missing: this repository was never synced, or a sync stopped halfway"
        ]
    );
}

#[test]
fn a_sync_that_stops_halfway_leaves_nothing_verify_accepts() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    // A directory where a file must go makes the write fail after the old lock is gone.
    fs::remove_file(repo.join(".factory/workers/qa/prompt.md")).unwrap();
    fs::create_dir_all(repo.join(".factory/workers/qa/prompt.md/blocked")).unwrap();
    let error = sync(&load(&dir), &repo, &no_sources()).unwrap_err();
    assert!(matches!(error, Error::Io(_)), "{error:?}");
    assert!(verify(&repo, &repo).is_err());

    // The next sync still knows its own skills, so it doesn't call them the user's.
    fs::remove_dir_all(repo.join(".factory/workers/qa/prompt.md")).unwrap();
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    verify(&repo, &repo).unwrap();
    assert!(!repo.join(".factory/sync.pending").exists());
}

#[test]
fn a_deny_rule_removed_from_the_settings_by_hand_is_caught() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    verify(&repo, &repo).unwrap();
    edit(
        &repo,
        ".claude/settings.json",
        ",\n      \"Edit(.github/**)\"",
        "",
    );
    assert_eq!(
        verify(&repo, &repo),
        Err(Error::Stale(vec![
            ".claude/settings.json: changed".to_string()
        ]))
    );
}
