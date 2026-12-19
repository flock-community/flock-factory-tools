//! What `sync` records (DESIGN §4): `.claude/factory.json`, committed with the files it
//! describes, and `.factory/sync.lock`, on this machine; and `verify`.

mod common;

use std::fs;
use std::path::Path;

use claude_code::{CLAUDE_CODE_VERSION, Error, read_lock, sync, verify, verify_worker};
use common::*;
use serde_json::{Value, json};

const RECORD: &str = ".claude/factory.json";
const LOCK: &str = ".factory/sync.lock";

fn keys(value: &Value) -> Vec<&str> {
    value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

#[test]
fn the_record_holds_what_is_committed_and_the_lock_what_is_on_this_machine() {
    let sources = fixture_with_sources();
    let factory = load(&sources.factory);
    let repo = temp("repo");
    let report = sync(&factory, &repo, &options(sources.repos)).unwrap();

    let record = json(&repo, RECORD);
    assert_eq!(
        keys(&record),
        ["factory", "files", "settingsDeny", "skillSources"]
    );
    assert_eq!(
        record["factory"],
        json!({ "name": "flock-factory", "version": "2.0.0" })
    );
    let repos: Vec<&str> = record["skillSources"]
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
    assert!(
        record["settingsDeny"]
            .as_array()
            .unwrap()
            .contains(&json!("Edit(.claude/**)"))
    );
    let text = read(&repo, RECORD);
    let factory_path = fs::canonicalize(&sources.factory).unwrap();
    assert!(!text.contains(factory_path.to_str().unwrap()), "{text}");
    assert!(!text.contains(repo.to_str().unwrap()), "{text}");
    assert!(!text.contains(CLAUDE_CODE_VERSION), "{text}");

    let lock = json(&repo, LOCK);
    assert_eq!(
        keys(&lock),
        ["claudeCode", "claudeCodeCheckedAgainst", "factory", "files"]
    );
    assert_eq!(
        lock["factory"],
        json!({ "name": "flock-factory", "path": factory_path, "version": "2.0.0" })
    );
    assert_eq!(lock["claudeCode"], CLAUDE_CODE_VERSION);
    assert_eq!(lock["claudeCodeCheckedAgainst"], CLAUDE_CODE_VERSION);
    let read_back = read_lock(&repo).unwrap().unwrap();
    assert_eq!(read_back.path, Some(factory_path));
    assert_eq!(
        (read_back.factory.as_str(), read_back.version.as_str()),
        ("flock-factory", "2.0.0")
    );

    let committed: Vec<&String> = record["files"].as_object().unwrap().keys().collect();
    assert!(committed.iter().all(|p| p.starts_with(".claude/")));
    assert!(committed.contains(&&".claude/settings.json".to_string()));
    let local: Vec<&String> = lock["files"].as_object().unwrap().keys().collect();
    assert!(local.iter().all(|p| p.starts_with(".factory/workers/")));
    let mut both: Vec<String> = committed.into_iter().chain(local).cloned().collect();
    both.sort();
    assert_eq!(both, report.written);
    // Every written file and the two records, and nothing else.
    let mut on_disk: Vec<String> = snapshot(&repo).into_keys().collect();
    on_disk.retain(|p| p != LOCK && p != RECORD);
    assert_eq!(on_disk, report.written);
    let sha = |text: &str| text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit());
    for files in [&record["files"], &lock["files"]] {
        assert!(
            files
                .as_object()
                .unwrap()
                .values()
                .all(|v| sha(v.as_str().unwrap()))
        );
    }
    assert!(!repo.join(".factory/sync.pending").exists());
}

#[test]
fn syncing_again_changes_nothing_byte_for_byte_and_the_record_is_the_same_on_every_machine() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    let first = sync(&load(&dir), &repo, &no_sources()).unwrap();
    let mut every = first.written.clone();
    every.push(RECORD.to_string());
    every.sort();
    assert_eq!(
        first.changed, every,
        "a first sync changes every file and the record"
    );
    let once = snapshot(&repo);
    let again = sync(&load(&dir), &repo, &no_sources()).unwrap();
    assert_eq!(snapshot(&repo), once);
    assert!(again.changed.is_empty(), "{:?}", again.changed);
    fs::write(repo.join(".claude/commands/gate.md"), "edited\n").unwrap();
    let one = sync(&load(&dir), &repo, &no_sources()).unwrap();
    assert_eq!(one.changed, [".claude/commands/gate.md"]);
    assert_eq!(snapshot(&repo), once);

    let elsewhere = temp("elsewhere");
    copy_tree(&dir, &elsewhere);
    let other = temp("other-repo");
    let mut options = no_sources();
    options.claude_code = Some("2.1.399".into());
    sync(&load(&elsewhere), &other, &options).unwrap();
    assert_eq!(read(&other, RECORD), read(&repo, RECORD));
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
    let record = json(&repo, RECORD);
    assert_ne!(
        record["files"][".claude/commands/gate.md"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // FIPS 180-2 test vector for "abc".
    let mut patched = record.clone();
    patched["files"][".claude/commands/gate.md"] =
        json!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    write(&repo, RECORD, &patched.to_string());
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
    write(&repo, ".factory/workers/qa/mcp.json", "");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    // A worktree from another commit holds another record.
    write(&worktree, RECORD, "{}\n");
    assert_eq!(
        verify(&repo, &worktree),
        Err(Error::Stale(vec![format!("{RECORD}: changed")]))
    );
}

fn not_synced(result: Result<(), Error>) -> String {
    match result {
        Err(Error::NotSynced(message)) => message,
        other => panic!("expected NotSynced, got {other:?}"),
    }
}

#[test]
fn without_either_record_nothing_verifies() {
    let repo = temp("repo");
    assert_eq!(read_lock(&repo), Ok(None));
    let message = not_synced(verify(&repo, &repo));
    assert_eq!(
        message,
        "this repository was never synced: run `factory sync <factory>`"
    );
}

/// The case found by hand: `.factory/` isn't committed, so a fresh clone has the record and the
/// files it lists, and no lock.
#[test]
fn a_clone_has_the_record_and_no_lock_and_syncs_without_changing_a_committed_file() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    write(
        &repo,
        ".claude/settings.json",
        r#"{ "permissions": { "deny": ["Bash(rm:*)"] } }"#,
    );
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let clone = temp("clone");
    copy_tree(&repo.join(".claude"), &clone.join(".claude"));
    let committed = snapshot(&clone);

    let expected =
        "this repository was synced, but never on this machine: run `factory sync <factory>`";
    assert_eq!(read_lock(&clone), Err(Error::NotSynced(expected.into())));
    assert_eq!(not_synced(verify(&clone, &clone)), expected);
    assert_eq!(not_synced(verify_worker(&clone, "qa")), expected);

    let report = sync(&load(&dir), &clone, &no_sources()).unwrap();
    assert!(!report.changed.is_empty());
    assert!(
        report
            .changed
            .iter()
            .all(|p| p.starts_with(".factory/workers/")),
        "{:?}",
        report.changed
    );
    let after: Vec<(String, Vec<u8>)> = snapshot(&clone)
        .into_iter()
        .filter(|(p, _)| p.starts_with(".claude/"))
        .collect();
    assert_eq!(after, committed.into_iter().collect::<Vec<_>>());
    verify(&clone, &clone).unwrap();
    verify_worker(&clone, "qa").unwrap();
}

#[test]
fn a_skill_folder_no_record_lists_is_still_refused_in_a_clone() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let clone = temp("clone");
    copy_tree(&repo.join(".claude"), &clone.join(".claude"));
    let mut record = json(&clone, RECORD);
    record["files"]
        .as_object_mut()
        .unwrap()
        .retain(|path, _| !path.starts_with(".claude/skills/write-orf/"));
    write(&clone, RECORD, &record.to_string());
    let Err(Error::Invalid(problems)) = sync(&load(&dir), &clone, &no_sources()) else {
        panic!("a skill folder nobody recorded must be refused");
    };
    assert_eq!(
        problems,
        [
            ".claude/skills/write-orf/ exists and wasn't written by sync; remove or rename it, or the factory's skill `write-orf`"
        ]
    );
}

#[test]
fn a_record_and_a_lock_for_different_versions_are_refused() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    // Pulled: the committed record is now for another version than this machine's files.
    edit(&repo, RECORD, "\"2.0.0\"", "\"2.1.0\"");
    let expected = "the committed .claude/factory.json is for flock-factory 2.1.0, but this machine was synced for flock-factory 2.0.0: run `factory sync <factory>`";
    assert_eq!(read_lock(&repo), Err(Error::NotSynced(expected.into())));
    assert_eq!(not_synced(verify(&repo, &repo)), expected);
}

#[test]
fn a_lock_without_its_record_is_refused() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    fs::remove_file(repo.join(RECORD)).unwrap();
    let message = not_synced(verify(&repo, &repo));
    assert!(
        message.contains(".claude/factory.json is missing"),
        "{message}"
    );
    assert!(message.contains("factory sync <factory>"), "{message}");
}

#[test]
fn a_sync_that_stops_halfway_leaves_nothing_verify_accepts_and_keeps_the_old_record() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let record = read(&repo, RECORD);
    // The factory drops a deny rule; the next sync stops after the first files.
    edit(
        &dir,
        "hooks/claude-code/guard/settings.json",
        r#""Edit(.github/**)", "Write(.github/**)","#,
        "",
    );
    fs::remove_file(repo.join(".factory/workers/qa/prompt.md")).unwrap();
    fs::create_dir_all(repo.join(".factory/workers/qa/prompt.md/blocked")).unwrap();
    let error = sync(&load(&dir), &repo, &no_sources()).unwrap_err();
    assert!(matches!(error, Error::Io(_)), "{error:?}");
    assert_eq!(read(&repo, RECORD), record, "the old record stays");
    let message = not_synced(verify(&repo, &repo));
    assert!(message.contains("stopped halfway"), "{message}");
    assert!(read_lock(&repo).is_err());

    // The next sync still knows its own skills and its own deny rules.
    fs::remove_dir_all(repo.join(".factory/workers/qa/prompt.md")).unwrap();
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    verify(&repo, &repo).unwrap();
    assert!(!repo.join(".factory/sync.pending").exists());
    let deny = &json(&repo, ".claude/settings.json")["permissions"]["deny"];
    assert!(
        !deny
            .as_array()
            .unwrap()
            .contains(&json!("Edit(.github/**)")),
        "{deny}"
    );
}

/// What a sync before `.claude/factory.json` left: one lock with everything in it.
fn to_old_layout(repo: &Path) {
    let record = json(repo, RECORD);
    let mut lock = json(repo, LOCK);
    lock["skillSources"] = record["skillSources"].clone();
    lock["settingsDeny"] = record["settingsDeny"].clone();
    let files = lock["files"].as_object_mut().unwrap();
    for (path, hash) in record["files"].as_object().unwrap() {
        files.insert(path.clone(), hash.clone());
    }
    write(repo, LOCK, &lock.to_string());
    fs::remove_file(repo.join(RECORD)).unwrap();
}

#[test]
fn a_repository_synced_with_the_old_layout_is_asked_to_sync_and_moves_to_the_new_one() {
    let dir = factory_without_sources();
    let fresh = temp("fresh");
    let repo = temp("repo");
    write(
        &repo,
        ".claude/settings.json",
        r#"{ "permissions": { "deny": ["Bash(rm:*)"] } }"#,
    );
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    to_old_layout(&repo);
    let claude_before: Vec<(String, Vec<u8>)> = snapshot(&repo)
        .into_iter()
        .filter(|(p, _)| p.starts_with(".claude/"))
        .collect();
    let message = not_synced(verify(&repo, &repo));
    assert!(message.contains("older layout"), "{message}");
    assert!(message.contains("factory sync <factory>"), "{message}");

    sync(&load(&dir), &repo, &no_sources()).unwrap();
    verify(&repo, &repo).unwrap();
    let claude_after: Vec<(String, Vec<u8>)> = snapshot(&repo)
        .into_iter()
        .filter(|(p, _)| p.starts_with(".claude/") && p != RECORD)
        .collect();
    assert_eq!(claude_after, claude_before, "no committed file changed");
    sync(&load(&dir), &fresh, &no_sources()).unwrap();
    assert_eq!(
        json(&repo, RECORD)["files"].as_object().unwrap().len(),
        json(&fresh, RECORD)["files"].as_object().unwrap().len()
    );
    assert_eq!(
        json(&repo, RECORD)["settingsDeny"],
        json(&fresh, RECORD)["settingsDeny"]
    );
    let lock = json(&repo, LOCK);
    assert!(lock.get("settingsDeny").is_none());
    assert!(lock.get("skillSources").is_none());
    assert!(
        lock["files"]
            .as_object()
            .unwrap()
            .keys()
            .all(|p| p.starts_with(".factory/"))
    );
}

#[test]
fn the_old_locks_deny_rules_and_files_move_with_it() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    to_old_layout(&repo);
    // The factory drops a skill and a deny rule: the old lock says both were sync's.
    fs::remove_dir_all(dir.join("skills/write-orf")).unwrap();
    edit(
        &dir,
        "hooks/claude-code/guard/settings.json",
        r#""Edit(.github/**)", "Write(.github/**)","#,
        "",
    );
    let factory = profile::load(&dir);
    let Some(factory) = factory.factory else {
        // A worker may list the dropped skill; then this factory can't drop it here.
        panic!("{:?}", factory.diagnostics);
    };
    let report = sync(&factory, &repo, &no_sources()).unwrap();
    assert!(
        report
            .removed
            .contains(&".claude/skills/write-orf/SKILL.md".to_string()),
        "{report:?}"
    );
    let deny = &json(&repo, ".claude/settings.json")["permissions"]["deny"];
    assert!(
        !deny
            .as_array()
            .unwrap()
            .contains(&json!("Edit(.github/**)")),
        "{deny}"
    );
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
