//! The control room: the interactive session's two commands and two hooks.

use serde_json::{Map, Value, json};

/// The two hooks sync adds to `.claude/settings.json`; their command identifies them.
pub const CONTROL_HOOKS: [(&str, &str); 2] = [
    ("UserPromptSubmit", "factory hook user-prompt"),
    ("PreToolUse", "factory hook pre-tool"),
];

/// `.claude/commands/factory.md`. It names no factory path, so it is the same on every machine:
/// `run start` takes the factory this repository was last synced with. Closed to the model, as
/// `gate.md` is, so a worker never sees either as a skill; a person still types them.
pub(crate) const FACTORY_COMMAND: &str = r#"---
disable-model-invocation: true
description: Start a factory run from an idea or a file, or show what waits for you
argument-hint: "[idea or file]"
allowed-tools: Bash(factory run start:*), Bash(factory run status:*), Bash(factory run questions:*)
---
Input: $ARGUMENTS

If the input is empty, run `factory run status` and `factory run questions` and show the user their output as it is.

Otherwise start a run with the input as one quoted shell argument:

- when the input is the path of an existing file: `factory run start --input <file>`
- else: `factory run start --idea <input>`

Then show the user the command that runs it, for a terminal of their own:

    factory run drive

Do nothing else: the runtime runs the stages, not this session.
"#;

/// `.claude/commands/gate.md`.
pub(crate) const GATE_COMMAND: &str = r#"---
disable-model-invocation: true
description: Answer a gate or a question of a factory run
argument-hint: "<id> <answer> [notes]"
---
If you see this, the factory's `UserPromptSubmit` hook did not run: it answers `/gate` and stops the message before it reaches you. Tell the user that nothing was answered, to run `factory sync` in this repository and commit `.claude/`, and to answer now with `factory run answer $ARGUMENTS` in a terminal of their own.

Never run `factory run answer` yourself, also not to help: only a person answers.
"#;

/// `.claude/settings.json` with the two control-room hooks added, and whether that changed it.
/// Everything else in the file is kept as it is; an unchanged file keeps its exact bytes.
pub(crate) fn settings(existing: Option<&str>) -> Result<(String, bool), String> {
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
    for (event, command) in CONTROL_HOOKS {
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
            entries.push(json!({ "hooks": [{ "type": "command", "command": command }] }));
            changed = true;
        }
    }
    if let (false, Some(text)) = (changed, existing) {
        return Ok((text.to_string(), false));
    }
    let mut text = serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?;
    text.push('\n');
    Ok((text, true))
}
