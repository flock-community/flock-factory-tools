//! `.claude/commands/` and the two hooks in `.claude/settings.json`.

mod common;

use claude_code::sync;
use common::*;
use serde_json::json;

#[test]
fn a_fresh_repository_gets_both_hooks_and_both_commands() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    assert_eq!(
        read(&repo, ".claude/settings.json"),
        r#"{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "factory hook user-prompt"
          }
        ]
      }
    ],
    "PreToolUse": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "factory hook pre-tool"
          }
        ]
      }
    ]
  }
}
"#
    );
    let root = std::fs::canonicalize(&dir).unwrap().display().to_string();
    let factory = read(&repo, ".claude/commands/factory.md");
    // Typed by a person only: workers don't see the commands as skills.
    assert!(factory.starts_with("---\ndisable-model-invocation: true\n"));
    // No path: the same file on every machine; `run start` takes the synced factory.
    assert!(factory.contains("`factory run start --idea <input>`"));
    assert!(factory.contains("`factory run start --input <file>`"));
    assert!(!factory.contains(&root), "{factory}");
    assert!(factory.contains("    factory run drive\n"));
    assert!(factory.contains("`factory run status` and `factory run questions`"));
    let gate = read(&repo, ".claude/commands/gate.md");
    assert!(gate.starts_with("---\ndisable-model-invocation: true\n"));
    // The hook answers `/gate` and blocks the prompt; the command only exists for its hint.
    assert!(gate.contains("argument-hint: \"<id> <answer> [notes]\""));
    assert!(gate.contains("the factory's `UserPromptSubmit` hook did not run"));
    assert!(gate.contains("`factory sync`"));
    assert!(gate.contains("`factory run answer $ARGUMENTS` in a terminal"));
    assert!(gate.contains("Never run `factory run answer` yourself"));
}

#[test]
fn an_existing_settings_file_keeps_everything_else() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    let mine = r#"{
  "permissions": {
    "deny": [
      "Edit(.github/**)"
    ]
  },
  "zz-unknown": {
    "keep": true
  },
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "./guard.sh"
          }
        ]
      }
    ],
    "Stop": []
  },
  "model": "opus"
}
"#;
    write(&repo, ".claude/settings.json", mine);
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let after = json(&repo, ".claude/settings.json");
    let keys: Vec<&String> = after.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["permissions", "zz-unknown", "hooks", "model"]);
    assert_eq!(
        after["permissions"],
        json!({ "deny": ["Edit(.github/**)"] })
    );
    assert_eq!(after["zz-unknown"], json!({ "keep": true }));
    assert_eq!(after["model"], "opus");
    let hook_keys: Vec<&String> = after["hooks"].as_object().unwrap().keys().collect();
    assert_eq!(hook_keys, ["PreToolUse", "Stop", "UserPromptSubmit"]);
    assert_eq!(
        after["hooks"]["PreToolUse"],
        json!([
            { "matcher": "Bash", "hooks": [{ "type": "command", "command": "./guard.sh" }] },
            { "hooks": [{ "type": "command", "command": "factory hook pre-tool" }] },
        ])
    );

    // Idempotent: a second sync leaves the file byte for byte.
    let once = read(&repo, ".claude/settings.json");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    assert_eq!(read(&repo, ".claude/settings.json"), once);
}

#[test]
fn hooks_already_there_in_another_entry_are_not_added_again() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    let mine = "{\"hooks\":{\"UserPromptSubmit\":[{\"matcher\":\"\",\"hooks\":[{\"type\":\"command\",\"command\":\"factory hook user-prompt\",\"timeout\":5}]}],\"PreToolUse\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"factory hook pre-tool\"}]}]}}";
    write(&repo, ".claude/settings.json", mine);
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    assert_eq!(read(&repo, ".claude/settings.json"), mine);
}
