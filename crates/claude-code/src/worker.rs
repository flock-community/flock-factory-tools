//! The files under `.factory/workers/<name>/`: what a launcher passes to one headless worker.

use serde_json::{Map, Value, json};

use profile::{Factory, Worker};

use crate::pattern::write_pattern;

/// Denied for every worker, whatever its hook folders say. A worker must not drive the run, answer
/// for a human, change git history (the runtime commits at quiet points and checks the branch head)
/// or touch the runtime's and the control room's files. `git branch`, `tag`, `remote` and `config`
/// are not here: a deny would take their read-only forms too, and `dontAsk` already denies the
/// forms that change something, as no allow rule covers them.
pub const RUNTIME_DENY: &[&str] = &[
    "Bash(factory run:*)",
    "Bash(factory queue:*)",
    "Bash(factory hook:*)",
    "Bash(factory orf:*)",
    "Bash(factory sync:*)",
    "Bash(orf:*)",
    "Bash(git commit:*)",
    "Bash(git push:*)",
    "Bash(git pull:*)",
    "Bash(git fetch:*)",
    "Bash(git add:*)",
    "Bash(git rm:*)",
    "Bash(git mv:*)",
    "Bash(git reset:*)",
    "Bash(git restore:*)",
    "Bash(git checkout:*)",
    "Bash(git switch:*)",
    "Bash(git merge:*)",
    "Bash(git rebase:*)",
    "Bash(git cherry-pick:*)",
    "Bash(git revert:*)",
    "Bash(git stash:*)",
    "Bash(git clean:*)",
    "Bash(git worktree:*)",
    "Bash(git update-ref:*)",
    "Read(.factory/**)",
    "Edit(.factory/**)",
    "Edit(.claude/**)",
];

/// Allowed to every worker with a shell (DESIGN §4, "Deleting"): no worker is allowed `rm`, so
/// without it a probe or scratch file nobody could delete was committed.
pub const WORK_RM_ALLOW: &str = "Bash(factory work rm:*)";

/// What holds for every worker in every stage. How a stage ends is in its input: only the
/// runtime knows whether that stage may ask questions or must leave a review.
const ENDING: &str =
    "Never commit, push or open a pull request: the runtime commits your work after you stop.\n";

/// The tools every worker gets, whatever its allow rules say: reading never changes anything.
const READ_TOOLS: [&str; 4] = ["Glob", "Grep", "Read", "Skill"];

/// `settings.json`: the worker's hook sources merged in OFS order, plus [`RUNTIME_DENY`].
pub(crate) fn settings(factory: &Factory, worker: &Worker) -> Value {
    let mut allow = Vec::new();
    let mut deny = Vec::new();
    let mut hooks: Map<String, Value> = Map::new();
    for dir in factory.hooks_for(worker) {
        let permissions = &dir.settings["permissions"];
        push_unique(&mut allow, rules(&permissions["allow"]));
        push_unique(&mut deny, rules(&permissions["deny"]));
        if let Some(events) = dir.settings["hooks"].as_object() {
            for (event, entries) in events {
                let list = hooks
                    .entry(event.clone())
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let (Value::Array(list), Some(entries)) = (list, entries.as_array()) {
                    list.extend(entries.iter().map(|entry| strictly(entry, dir.strict)));
                }
            }
        }
    }
    if allow.iter().any(|rule| tool_name(rule) == "Bash") {
        push_unique(&mut allow, [WORK_RM_ALLOW.to_string()]);
    }
    push_unique(&mut deny, RUNTIME_DENY.iter().map(|r| r.to_string()));
    json!({ "hooks": hooks, "permissions": { "allow": allow, "deny": deny } })
}

/// A matcher entry of a hook source, with every command made to block when the source is
/// `strict`: without the key Claude Code lets the action through when a hook exits non-zero
/// (other than 2), is missing or times out (DESIGN §8).
fn strictly(entry: &Value, strict: bool) -> Value {
    let mut entry = entry.clone();
    if strict {
        for hook in entry["hooks"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
        {
            hook.insert("onFailure".into(), json!("block"));
        }
    }
    entry
}

/// `worker.json`: what a launcher needs without re-deriving it from `settings.json`.
pub(crate) fn launch(worker: &Worker, settings: &Value) -> Value {
    let allow = rules(&settings["permissions"]["allow"]);
    let deny = rules(&settings["permissions"]["deny"]);
    let mut tools: Vec<String> = READ_TOOLS.iter().map(|t| t.to_string()).collect();
    for rule in &allow {
        let tool = tool_name(rule);
        // MCP tools come with `--mcp-config`; `--tools` lists built-in tools only.
        if tool.starts_with("mcp__") {
            continue;
        }
        // Claude Code's `Edit(path)` rules also cover the Write tool, so one implies the other.
        let named: &[&str] = match tool {
            "Edit" | "Write" => &["Edit", "Write"],
            other => &[other][..],
        };
        tools.extend(named.iter().map(|t| t.to_string()));
    }
    tools.sort();
    tools.dedup();
    let disallowed: Vec<String> = deny.iter().filter(|r| !r.contains('(')).cloned().collect();
    let mut write = Vec::new();
    push_unique(
        &mut write,
        allow
            .iter()
            .filter_map(|r| write_pattern(r))
            .map(str::to_string),
    );
    json!({
        "name": worker.name,
        "version": worker.version,
        "model": worker.harness.model,
        "tools": tools,
        "disallowedTools": disallowed,
        "write": write,
    })
}

/// One skill as listed in a worker's prompt.
pub(crate) struct Listed {
    pub name: String,
    pub description: String,
}

/// `prompt.md`: the worker's prompt, the whole text of the skills it requires, the names of the
/// others it has, and that it never commits. A skill that is only named is opened when the model
/// thinks of it, so what a worker always needs can't be left to that (profile §6).
pub(crate) fn prompt(worker: &Worker, required: &[(String, String)], skills: &[Listed]) -> String {
    let mut text = worker.prompt.trim().to_string();
    text.push_str("\n\n");
    for (name, body) in required {
        text.push_str(&format!("<skill name=\"{name}\">\n{body}\n</skill>\n\n"));
    }
    if !skills.is_empty() {
        text.push_str("## Skills to open when you need them\n\n");
        for skill in skills {
            if skill.description.is_empty() {
                text.push_str(&format!("- `{}`\n", skill.name));
            } else {
                text.push_str(&format!("- `{}`: {}\n", skill.name, skill.description));
            }
        }
        text.push('\n');
    }
    text.push_str(ENDING);
    text
}

/// `mcp.json`: the factory's servers, then the worker's, which win on a name clash.
pub(crate) fn mcp(factory: &Factory, worker: &Worker) -> Value {
    let mut servers = Map::new();
    for source in [&factory.mcp_servers, &worker.mcp_servers] {
        if let Some(Value::Object(map)) = source {
            for (name, server) in map {
                servers.insert(name.clone(), server.clone());
            }
        }
    }
    json!({ "mcpServers": servers })
}

fn tool_name(rule: &str) -> &str {
    rule.split('(').next().unwrap_or(rule)
}

fn rules(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn push_unique(list: &mut Vec<String>, items: impl IntoIterator<Item = String>) {
    for item in items {
        if !list.contains(&item) {
            list.push(item);
        }
    }
}
