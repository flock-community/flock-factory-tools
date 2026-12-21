//! What `sync` refuses. Claude Code silently ignores a settings file it finds invalid, and every
//! deny rule with it, so anything sync can't be sure about is an error.

use serde_json::Value;

use profile::{Factory, HookDir};

/// The problems with every hook folder any worker uses, and with every worker's model.
pub(crate) fn factory(factory: &Factory) -> Vec<String> {
    let mut problems = Vec::new();
    // Each folder once, naming every worker that uses it, so a shared folder's error isn't
    // repeated per worker.
    let mut folders: Vec<(&HookDir, Vec<&str>)> = Vec::new();
    for worker in factory.workers.values() {
        match worker.harness.model.as_deref() {
            Some(model) if !model.is_empty() => {}
            _ => problems.push(format!(
                "worker {}: no model; set `model` or `harness.model` (or one in workerDefaults)",
                worker.name
            )),
        }
        for dir in factory.hooks_for(worker) {
            match folders.iter_mut().find(|(d, _)| d.dir == dir.dir) {
                Some((_, users)) => users.push(&worker.name),
                None => folders.push((dir, vec![&worker.name])),
            }
        }
    }
    for (dir, users) in folders {
        let at = format!("worker {}, {}/settings.json", users.join(", "), dir.path);
        for problem in settings(&dir.settings) {
            problems.push(format!("{at}: {problem}"));
        }
    }
    problems
}

/// The problems with one hook folder's `settings.json`.
pub(crate) fn settings(settings: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(object) = settings.as_object() else {
        return vec!["must be a JSON object".to_string()];
    };
    for (key, value) in object {
        match key.as_str() {
            "permissions" => permissions(value, &mut problems),
            "hooks" => hooks(value, &mut problems),
            _ => problems.push(format!(
                "`{key}`: a hook folder's settings may hold only `hooks` and `permissions`"
            )),
        }
    }
    problems
}

fn permissions(value: &Value, problems: &mut Vec<String>) {
    let Some(object) = value.as_object() else {
        problems.push("`permissions` must be an object".to_string());
        return;
    };
    for (key, rules) in object {
        match key.as_str() {
            "allow" | "deny" => {}
            "ask" => {
                problems.push(
                    "`permissions.ask`: nobody can be asked in a headless run; use allow or deny"
                        .to_string(),
                );
                continue;
            }
            _ => {
                problems.push(format!(
                    "`permissions.{key}`: only `allow` and `deny` are allowed"
                ));
                continue;
            }
        }
        let Some(rules) = rules.as_array() else {
            problems.push(format!("`permissions.{key}` must be an array of rules"));
            continue;
        };
        for (i, rule) in rules.iter().enumerate() {
            let at = format!("`permissions.{key}[{i}]`");
            match rule.as_str() {
                Some(rule) if !rule.is_empty() => {
                    if let Err(problem) = check_rule(rule) {
                        problems.push(format!("{at} `{rule}`: {problem}"));
                    }
                }
                _ => problems.push(format!("{at}: must be a non-empty string")),
            }
        }
    }
}

/// `Tool` or `Tool(<something>)`, and for a path rule a pattern relative to the workspace.
pub(crate) fn check_rule(rule: &str) -> Result<(), String> {
    let (tool, argument) = match rule.find('(') {
        None => (rule, None),
        Some(open) => {
            let Some(inner) = rule[open + 1..].strip_suffix(')') else {
                return Err("must be `Tool` or `Tool(<something>)`".to_string());
            };
            (&rule[..open], Some(inner))
        }
    };
    let name_ok = !tool.is_empty()
        && tool
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !name_ok {
        return Err("must be `Tool` or `Tool(<something>)`".to_string());
    }
    let Some(argument) = argument else {
        return Ok(());
    };
    if argument.is_empty() || !balanced(argument) {
        return Err("must be `Tool(<something>)` with balanced parentheses".to_string());
    }
    if matches!(tool, "Edit" | "Write" | "Read")
        && (argument.starts_with('/')
            || argument.starts_with('~')
            || argument.contains("..")
            || std::path::Path::new(argument).is_absolute())
    {
        return Err(
            "a path pattern must be relative to the workspace root: no leading `/`, `//` or `~`, no `..`"
                .to_string(),
        );
    }
    Ok(())
}

fn balanced(text: &str) -> bool {
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => match depth.checked_sub(1) {
                Some(d) => depth = d,
                None => return false,
            },
            _ => {}
        }
    }
    depth == 0
}

fn hooks(value: &Value, problems: &mut Vec<String>) {
    const SHAPE: &str = "{ matcher?: string, hooks: [{ type: \"command\", command: string, timeout?: number, onFailure?: \"block\" }] }";
    let Some(events) = value.as_object() else {
        problems.push("`hooks` must be an object of event name to a list of matchers".to_string());
        return;
    };
    for (event, entries) in events {
        let Some(entries) = entries.as_array() else {
            problems.push(format!("`hooks.{event}` must be an array of {SHAPE}"));
            continue;
        };
        for (i, entry) in entries.iter().enumerate() {
            let at = format!("`hooks.{event}[{i}]`");
            if !entry_ok(entry) {
                problems.push(format!("{at} must be {SHAPE}"));
            }
        }
    }
}

fn entry_ok(entry: &Value) -> bool {
    let Some(entry) = entry.as_object() else {
        return false;
    };
    let keys_ok = entry.keys().all(|k| k == "matcher" || k == "hooks");
    let matcher_ok = entry.get("matcher").is_none_or(Value::is_string);
    let hooks_ok = entry
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|hooks| hooks.iter().all(hook_ok));
    keys_ok && matcher_ok && hooks_ok
}

fn hook_ok(hook: &Value) -> bool {
    let Some(hook) = hook.as_object() else {
        return false;
    };
    hook.keys()
        .all(|k| matches!(k.as_str(), "type" | "command" | "timeout" | "onFailure"))
        && hook.get("type").and_then(Value::as_str) == Some("command")
        && hook.get("command").is_some_and(Value::is_string)
        && hook.get("timeout").is_none_or(Value::is_number)
        // What `sync` writes for a strict source; no other value was seen to work.
        && hook.get("onFailure").is_none_or(|on| on == "block")
}
