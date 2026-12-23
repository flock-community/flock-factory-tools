//! `.claude/commands/` and the three hooks in `.claude/settings.json`.

mod common;

use claude_code::sync;
use common::*;
use serde_json::json;

#[test]
fn a_fresh_repository_gets_the_hooks_and_both_commands() {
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
    ],
    "PostToolUse": [
      {
        "matcher": "AskUserQuestion",
        "hooks": [
          {
            "type": "command",
            "command": "factory hook post-tool"
          }
        ]
      }
    ]
  },
  "permissions": {
    "deny": [
      "Edit(src/acceptanceTest/**)",
      "Edit(config/detekt/**)",
      "Edit(src/test/kotlin/architecture/**)",
      "Edit(src/main/resources/db/migration/**)",
      "Edit(.github/**)",
      "Edit(.claude/**)"
    ]
  }
}
"#
    );
    assert_eq!(
        json(&repo, ".claude/factory.json")["settingsDeny"],
        json!([
            "Edit(src/acceptanceTest/**)",
            "Edit(config/detekt/**)",
            "Edit(src/test/kotlin/architecture/**)",
            "Edit(src/main/resources/db/migration/**)",
            "Edit(.github/**)",
            "Edit(.claude/**)"
        ])
    );
    let once = read(&repo, ".claude/settings.json");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    assert_eq!(read(&repo, ".claude/settings.json"), once);
    let root = std::fs::canonicalize(&dir).unwrap().display().to_string();
    let factory = read(&repo, ".claude/commands/factory.md");
    // Typed by a person only: workers don't see the commands as skills.
    assert!(factory.starts_with("---\ndisable-model-invocation: true\n"));
    // No path: the same file on every machine; the queue takes the synced factory.
    assert!(factory.contains("`factory queue add --idea <input>`"));
    assert!(factory.contains("`factory queue add --input <file>`"));
    assert!(!factory.contains(&root), "{factory}");
    assert!(factory.contains("    factory queue run\n"));
    assert!(factory.contains("`factory run status` and `factory run questions`"));
    // A ticket's text goes through a file: in a shell command it could end its own quotes.
    assert!(factory.contains("`factory queue add --input /tmp/factory-tickets/<KEY>.md`"));
    // The watch in the background, after the ticket was added and never instead of the queue.
    assert!(factory.contains(
        "allowed-tools: Bash(factory queue add:*), Bash(factory queue list:*), \
         Bash(factory run status:*), Bash(factory run questions:*), Bash(factory watch:*), \
         Edit(//tmp/factory-tickets/**)\n"
    ));
    let at = |text: &str| {
        factory
            .find(text)
            .unwrap_or_else(|| panic!("{text}\n{factory}"))
    };
    assert!(at("`factory queue add --idea") < at("    factory watch --until-waiting\n"));
    assert!(factory.contains("`run_in_background: true`"));
    let gate = read(&repo, ".claude/commands/gate.md");
    assert!(gate.starts_with("---\ndisable-model-invocation: true\n"));
    // The hook answers `/gate`; the command is for its hint and for the turn after the last answer.
    assert!(gate.contains("argument-hint: \"<id> <answer> [notes]\""));
    assert!(gate.contains("Without that line the hook did not run"));
    assert!(gate.contains("`factory sync`"));
    assert!(gate.contains("`factory run answer $ARGUMENTS` in a terminal"));
    assert!(gate.contains("Never run `factory run answer` yourself"));
    let doctor = read(&repo, ".claude/commands/factory-doctor.md");
    assert!(doctor.starts_with("---\ndisable-model-invocation: true\n"));
    assert!(doctor.contains("Run `factory doctor`"));
    // It must look for every kind the profile knows, and know no stack of its own.
    for kind in profile::Kind::ALL {
        assert!(doctor.contains(kind.word()), "{}", kind.word());
    }
    for stack in ["otlin", "radle", "ython", "ypeScript", "etekt"] {
        assert!(!doctor.contains(stack), "{stack}");
    }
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
    // A rule a person wrote stays where it is and isn't added twice; sync's own follow it.
    assert_eq!(
        after["permissions"],
        json!({ "deny": [
            "Edit(.github/**)",
            "Edit(src/acceptanceTest/**)",
            "Edit(config/detekt/**)",
            "Edit(src/test/kotlin/architecture/**)",
            "Edit(src/main/resources/db/migration/**)",
            "Edit(.claude/**)"
        ] })
    );
    assert_eq!(
        json(&repo, ".claude/factory.json")["settingsDeny"],
        json!([
            "Edit(src/acceptanceTest/**)",
            "Edit(config/detekt/**)",
            "Edit(src/test/kotlin/architecture/**)",
            "Edit(src/main/resources/db/migration/**)",
            "Edit(.claude/**)"
        ])
    );
    assert_eq!(after["zz-unknown"], json!({ "keep": true }));
    assert_eq!(after["model"], "opus");
    let hook_keys: Vec<&String> = after["hooks"].as_object().unwrap().keys().collect();
    assert_eq!(
        hook_keys,
        ["PreToolUse", "Stop", "UserPromptSubmit", "PostToolUse"]
    );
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
    let mine = "{\"hooks\":{\"UserPromptSubmit\":[{\"matcher\":\"\",\"hooks\":[{\"type\":\"command\",\"command\":\"factory hook user-prompt\",\"timeout\":5}]}],\"PreToolUse\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"factory hook pre-tool\"}]}],\"PostToolUse\":[{\"matcher\":\"AskUserQuestion|ExitPlanMode\",\"hooks\":[{\"type\":\"command\",\"command\":\"factory hook post-tool\"}]}]}}";
    write(&repo, ".claude/settings.json", mine);
    // A factory that denies no path to every worker leaves `permissions` out entirely.
    write(&dir, "hooks/claude-code/guard/settings.json", "{}\n");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    assert_eq!(read(&repo, ".claude/settings.json"), mine);
    assert_eq!(
        json(&repo, ".claude/factory.json")["settingsDeny"],
        json!([])
    );
}

#[test]
fn a_repository_synced_before_the_question_box_gets_its_hook_added() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let whole = json(&repo, ".claude/settings.json");
    // As the version before wrote it, and with a hook of a person's own on the same tool.
    let mine = json!({ "matcher": "AskUserQuestion", "hooks": [{ "type": "command", "command": "./log.sh" }] });
    let mut before = whole.clone();
    before["hooks"]["PostToolUse"] = json!([mine]);
    write(&repo, ".claude/settings.json", &before.to_string());

    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let after = json(&repo, ".claude/settings.json");
    assert_eq!(
        after["hooks"]["PostToolUse"],
        json!([mine, whole["hooks"]["PostToolUse"][0]])
    );
    for event in ["UserPromptSubmit", "PreToolUse"] {
        assert_eq!(after["hooks"][event], whole["hooks"][event]);
    }
    let once = read(&repo, ".claude/settings.json");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    assert_eq!(read(&repo, ".claude/settings.json"), once);
    claude_code::verify(&repo, &repo).unwrap();
}

const DETEKT: &str = r#""Edit(config/detekt/**)", "Write(config/detekt/**)","#;
const GITHUB: &str = r#""Edit(.github/**)", "Write(.github/**)","#;

#[test]
fn a_deny_rule_the_factory_dropped_goes_and_a_persons_rule_stays() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    write(
        &repo,
        ".claude/settings.json",
        r#"{ "permissions": { "deny": ["Bash(rm:*)", "Edit(.github/**)"], "allow": ["Read(**)"] } }"#,
    );
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    edit(&dir, "hooks/claude-code/guard/settings.json", DETEKT, "");
    edit(&dir, "hooks/claude-code/guard/settings.json", GITHUB, "");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let after = json(&repo, ".claude/settings.json");
    assert_eq!(
        after["permissions"],
        json!({
            "deny": [
                "Bash(rm:*)",
                "Edit(.github/**)",
                "Edit(src/acceptanceTest/**)",
                "Edit(src/test/kotlin/architecture/**)",
                "Edit(src/main/resources/db/migration/**)",
                "Edit(.claude/**)"
            ],
            "allow": ["Read(**)"]
        })
    );
    assert_eq!(
        json(&repo, ".claude/factory.json")["settingsDeny"],
        json!([
            "Edit(src/acceptanceTest/**)",
            "Edit(src/test/kotlin/architecture/**)",
            "Edit(src/main/resources/db/migration/**)",
            "Edit(.claude/**)"
        ])
    );
    claude_code::verify(&repo, &repo).unwrap();
}

#[test]
fn a_lock_from_before_sync_wrote_deny_rules_owns_none() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    // Before sync wrote them, every deny rule in the file was put there by a person. Such a
    // lock also held every file, as there was no `.claude/factory.json` yet.
    let mut lock = json(&repo, ".factory/sync.lock");
    let record = json(&repo, ".claude/factory.json");
    let files = lock["files"].as_object_mut().unwrap();
    for (path, hash) in record["files"].as_object().unwrap() {
        files.insert(path.clone(), hash.clone());
    }
    write(&repo, ".factory/sync.lock", &lock.to_string());
    std::fs::remove_file(repo.join(".claude/factory.json")).unwrap();
    edit(&dir, "hooks/claude-code/guard/settings.json", DETEKT, "");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let deny = &json(&repo, ".claude/settings.json")["permissions"]["deny"];
    assert!(
        deny.as_array()
            .unwrap()
            .contains(&json!("Edit(config/detekt/**)")),
        "{deny}"
    );
    let owned = &json(&repo, ".claude/factory.json")["settingsDeny"];
    assert!(
        !owned
            .as_array()
            .unwrap()
            .contains(&json!("Edit(src/acceptanceTest/**)")),
        "{owned}"
    );
}

#[test]
fn settings_whose_permissions_are_not_an_object_are_refused() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    for (text, problem) in [
        (r#"{"permissions": []}"#, "`permissions` must be an object"),
        (
            r#"{"permissions": {"deny": "Edit(x)"}}"#,
            "`permissions.deny` must be an array",
        ),
    ] {
        write(&repo, ".claude/settings.json", text);
        let Err(claude_code::Error::Invalid(problems)) = sync(&load(&dir), &repo, &no_sources())
        else {
            panic!("{text} must be refused");
        };
        assert_eq!(problems, [format!(".claude/settings.json: {problem}")]);
        assert_eq!(read(&repo, ".claude/settings.json"), text);
    }
}
