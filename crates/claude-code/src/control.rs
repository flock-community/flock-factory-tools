//! The control room: the interactive session's two commands and three hooks.

use profile::Factory;
use serde_json::{Map, Value, json};

use crate::pattern::write_pattern;

/// The hooks sync adds to `.claude/settings.json`: event, matcher and command. The command
/// identifies them.
pub const CONTROL_HOOKS: [(&str, Option<&str>, &str); 3] = [
    ("UserPromptSubmit", None, "factory hook user-prompt"),
    ("PreToolUse", None, "factory hook pre-tool"),
    (
        "PostToolUse",
        Some("AskUserQuestion"),
        "factory hook post-tool",
    ),
];

/// `.claude/commands/factory.md`. It names no factory path, so it is the same on every machine:
/// `run start` takes the factory this repository was last synced with. Closed to the model, as
/// `gate.md` is, so a worker never sees either as a skill; a person still types them.
pub(crate) const FACTORY_COMMAND: &str = r#"---
disable-model-invocation: true
description: Start a factory run from an idea or a file, or show what waits for you
argument-hint: "[idea or file]"
allowed-tools: Bash(factory run start:*), Bash(factory run status:*), Bash(factory run questions:*), Bash(factory watch:*)
---
Input: $ARGUMENTS

If the input is empty, run `factory run status` and `factory run questions` and show the user their output as it is. When it lists an unfinished run, also start its watch as below.

Otherwise start a run with the input as one quoted shell argument:

- when the input is the path of an existing file: `factory run start --input <file>`
- else: `factory run start --idea <input>`

Then show the user the command that runs it, for a terminal of their own:

    factory run drive

And start the run's watch, with the id `run start` printed, using the Bash tool with `run_in_background: true` and `timeout: 7200000`:

    factory watch <run> --until-waiting

Then end your turn. The watch says nothing until the run needs the user or ends, and its exit wakes you: read its output then and do what it says. Don't poll it. When it was stopped for its time limit, start it again.

Do nothing else: the runtime runs the stages, not this session, and only the user answers. Never answer a question of a run, reword it or guess what the user would say.
"#;

/// `.claude/commands/gate.md`.
pub(crate) const GATE_COMMAND: &str = r#"---
disable-model-invocation: true
description: Answer a gate or a question of a factory run
argument-hint: "<id> <answer> [notes]"
---
The factory's `UserPromptSubmit` hook answers `/gate`, not you. When its line "factory: accepted …" is with this message, do what it says and nothing else.

Without that line the hook did not run. Tell the user that nothing was answered, to run `factory sync` in this repository and commit `.claude/`, and to answer now with `factory run answer $ARGUMENTS` in a terminal of their own.

Never run `factory run answer` yourself, also not to help: only a person answers.
"#;

/// The `Edit`/`Write` deny patterns of the factory-wide hook folders: what every worker is
/// denied because of the factory, not the runtime's own additions. In the order written.
pub fn protected_paths(factory: &Factory) -> Vec<String> {
    let mut patterns: Vec<String> = Vec::new();
    for dir in &factory.hooks {
        let deny = dir.settings["permissions"]["deny"].as_array();
        for rule in deny.into_iter().flatten().filter_map(Value::as_str) {
            if let Some(pattern) = write_pattern(rule)
                && !patterns.iter().any(|p| p == pattern)
            {
                patterns.push(pattern.to_string());
            }
        }
    }
    patterns
}

/// The deny rules the control room gets for `protected`: Claude Code's `Edit(…)` rule covers
/// every file-writing tool, `Write(…)` alone doesn't.
pub(crate) fn deny_rules(protected: &[String]) -> Vec<String> {
    protected.iter().map(|p| format!("Edit({p})")).collect()
}

/// `.claude/settings.json` after sync.
pub(crate) struct Settings {
    pub text: String,
    pub changed: bool,
    /// The deny rules that are sync's own, for the lock: a rule a person wrote before sync
    /// wanted it stays the person's.
    pub owned_deny: Vec<String>,
}

/// `.claude/settings.json` with the control-room hooks and the `deny` rules added, and the
/// deny rules sync wrote before (`owned_before`) but no longer wants removed. Everything else in
/// the file is kept as it is; an unchanged file keeps its exact bytes.
pub(crate) fn settings(
    existing: Option<&str>,
    deny: &[String],
    owned_before: &[String],
) -> Result<Settings, String> {
    let mut document = match existing {
        None => Value::Object(Map::new()),
        Some(text) => serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?,
    };
    let Some(object) = document.as_object_mut() else {
        return Err("must be a JSON object".to_string());
    };
    let hooks = object
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(hooks) = hooks.as_object_mut() else {
        return Err("`hooks` must be an object".to_string());
    };
    let mut changed = false;
    for (event, matcher, command) in CONTROL_HOOKS {
        let entries = hooks
            .entry(event)
            .or_insert_with(|| Value::Array(Vec::new()));
        let Some(entries) = entries.as_array_mut() else {
            return Err(format!("`hooks.{event}` must be an array"));
        };
        let present = entries.iter().any(|entry| {
            entry["hooks"]
                .as_array()
                .is_some_and(|hs| hs.iter().any(|h| h["command"] == command))
        });
        if !present {
            let mut entry = Map::new();
            if let Some(matcher) = matcher {
                entry.insert("matcher".to_string(), json!(matcher));
            }
            entry.insert(
                "hooks".to_string(),
                json!([{ "type": "command", "command": command }]),
            );
            entries.push(Value::Object(entry));
            changed = true;
        }
    }

    let mut owned_deny = Vec::new();
    let stale =
        |rule: &str| owned_before.iter().any(|o| o == rule) && !deny.iter().any(|d| d == rule);
    let touches = !deny.is_empty() || object.contains_key("permissions");
    if touches {
        let permissions = object
            .entry("permissions")
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(permissions) = permissions.as_object_mut() else {
            return Err("`permissions` must be an object".to_string());
        };
        let has_deny = permissions.contains_key("deny");
        if has_deny || !deny.is_empty() {
            let rules = permissions
                .entry("deny")
                .or_insert_with(|| Value::Array(Vec::new()));
            let Some(rules) = rules.as_array_mut() else {
                return Err("`permissions.deny` must be an array".to_string());
            };
            let before = rules.len();
            rules.retain(|rule| !rule.as_str().is_some_and(stale));
            changed |= rules.len() != before;
            for rule in deny {
                let present = rules.iter().any(|r| r == rule.as_str());
                if !present {
                    rules.push(Value::String(rule.clone()));
                    changed = true;
                }
                // Present without sync having written it: a person's rule, so not sync's to drop.
                if !present || owned_before.contains(rule) {
                    owned_deny.push(rule.clone());
                }
            }
        }
    }
    if let (false, Some(text)) = (changed, existing) {
        return Ok(Settings {
            text: text.to_string(),
            changed: false,
            owned_deny,
        });
    }
    let mut text = serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?;
    text.push('\n');
    Ok(Settings {
        text,
        changed: true,
        owned_deny,
    })
}
