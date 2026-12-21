//! Everything sync refuses, one case each; a refused sync writes nothing.

mod common;

use std::path::Path;

use claude_code::{Error, sync};
use common::*;

/// Syncs into a fresh repository; expects a refusal with exactly these problems and no files.
fn refused(factory_dir: &Path) -> Vec<String> {
    refused_factory(&load(factory_dir))
}

/// The same, for a factory changed after loading, where the loader's own schema would refuse
/// the change first.
fn refused_factory(factory: &profile::Factory) -> Vec<String> {
    let repo = temp("repo");
    let result = sync(factory, &repo, &no_sources());
    assert!(snapshot(&repo).is_empty(), "a refused sync writes nothing");
    match result {
        Err(Error::Invalid(problems)) => problems,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

/// A factory whose guard folder (used by every worker) holds `settings`.
fn guard(settings: &str) -> Vec<String> {
    let dir = factory_without_sources();
    write(&dir, "hooks/claude-code/guard/settings.json", settings);
    refused(&dir)
}

const EVERY_WORKER: &str = "worker builder, foreman, ops, qa, retro, reviewer, risk, ticket-writer, verifier, hooks/claude-code/guard/settings.json";

fn one(problems: Vec<String>, expected: &str) {
    assert_eq!(problems, vec![format!("{EVERY_WORKER}: {expected}")]);
}

#[test]
fn only_hooks_and_permissions_at_the_top() {
    one(
        guard(r#"{ "permissions": { "deny": [] }, "env": { "A": "1" } }"#),
        "`env`: a hook folder's settings may hold only `hooks` and `permissions`",
    );
}

#[test]
fn only_allow_and_deny_in_permissions() {
    one(
        guard(r#"{ "permissions": { "defaultMode": "acceptEdits" } }"#),
        "`permissions.defaultMode`: only `allow` and `deny` are allowed",
    );
}

#[test]
fn ask_is_refused() {
    one(
        guard(r#"{ "permissions": { "ask": ["Bash(rm:*)"] } }"#),
        "`permissions.ask`: nobody can be asked in a headless run; use allow or deny",
    );
}

#[test]
fn rules_are_a_list() {
    one(
        guard(r#"{ "permissions": { "deny": "Edit(src/**)" } }"#),
        "`permissions.deny` must be an array of rules",
    );
}

#[test]
fn rules_are_non_empty_strings() {
    one(
        guard(r#"{ "permissions": { "allow": ["Read", ""] } }"#),
        "`permissions.allow[1]`: must be a non-empty string",
    );
    one(
        guard(r#"{ "permissions": { "allow": [3] } }"#),
        "`permissions.allow[0]`: must be a non-empty string",
    );
}

#[test]
fn a_rule_is_a_tool_with_an_optional_argument() {
    for rule in [
        "Edit(src/**",
        "Edit src",
        "Bash(a)b)",
        "(src/**)",
        "Bash()",
        "Bash(echo :))",
    ] {
        let problems = guard(&format!(r#"{{ "permissions": {{ "deny": ["{rule}"] }} }}"#));
        assert_eq!(problems.len(), 1, "{rule}");
        assert!(
            problems[0].starts_with(&format!(
                "{EVERY_WORKER}: `permissions.deny[0]` `{rule}`: must be `Tool"
            )),
            "{}",
            problems[0]
        );
    }
}

#[test]
fn a_path_rule_is_relative_to_the_workspace() {
    for rule in [
        "Edit(/etc/**)",
        "Write(//tmp/x)",
        "Read(~/.ssh/**)",
        "Edit(../other/**)",
        "Read(src/../../x)",
    ] {
        let problems = guard(&format!(r#"{{ "permissions": {{ "deny": ["{rule}"] }} }}"#));
        assert_eq!(
            problems,
            vec![format!(
                "{EVERY_WORKER}: `permissions.deny[0]` `{rule}`: a path pattern must be relative to the workspace root: no leading `/`, `//` or `~`, no `..`"
            )]
        );
    }
    // Other tools' arguments aren't paths.
    let dir = factory_without_sources();
    write(
        &dir,
        "hooks/claude-code/guard/settings.json",
        r#"{ "permissions": { "deny": ["Bash(rm -rf /:*)", "WebFetch(domain:example.com)", "mcp__jira__delete"] } }"#,
    );
    sync(&load(&dir), &temp("repo"), &no_sources()).unwrap();
}

#[test]
fn hooks_have_claude_codes_shape() {
    let shape = "{ matcher?: string, hooks: [{ type: \"command\", command: string, timeout?: number, onFailure?: \"block\" }] }";
    one(
        guard(r#"{ "hooks": [] }"#),
        "`hooks` must be an object of event name to a list of matchers",
    );
    one(
        guard(r#"{ "hooks": { "Stop": {} } }"#),
        &format!("`hooks.Stop` must be an array of {shape}"),
    );
    for entry in [
        r#"{ "hooks": [ { "type": "prompt", "command": "x" } ] }"#,
        r#"{ "hooks": [ { "type": "command" } ] }"#,
        r#"{ "hooks": [ { "type": "command", "command": "x", "timeout": "60" } ] }"#,
        r#"{ "hooks": [ { "type": "command", "command": "x", "async": true } ] }"#,
        r#"{ "matcher": 1, "hooks": [] }"#,
        r#"{ "matcher": "Bash" }"#,
        r#"{ "matcher": "Bash", "hooks": [], "extra": 1 }"#,
        r#""./check.sh""#,
    ] {
        let problems = guard(&format!(
            r#"{{ "hooks": {{ "PreToolUse": [ {entry} ] }} }}"#
        ));
        assert_eq!(
            problems,
            vec![format!(
                "{EVERY_WORKER}: `hooks.PreToolUse[0]` must be {shape}"
            )],
            "{entry}"
        );
    }
}

#[test]
fn a_hook_may_say_it_blocks_on_failure_as_sync_writes_it() {
    let blocking = r#"{ "hooks": { "PreToolUse": [ { "hooks": [ { "type": "command", "command": "x", "onFailure": "block" } ] } ] } }"#;
    let dir = factory_without_sources();
    write(&dir, "hooks/claude-code/guard/settings.json", blocking);
    assert_eq!(claude_code::validate(&load(&dir)), Vec::<String>::new());
    let other = r#"{ "hooks": { "PreToolUse": [ { "hooks": [ { "type": "command", "command": "x", "onFailure": "continue" } ] } ] } }"#;
    assert_eq!(guard(other).len(), 1, "only `block` is what sync writes");
}

#[test]
fn a_worker_folder_error_names_that_worker() {
    let dir = factory_without_sources();
    write(
        &dir,
        "hooks/claude-code/builder/settings.json",
        r#"{ "permissions": { "allow": ["Edit(/src/**)"] } }"#,
    );
    assert_eq!(
        refused(&dir),
        vec![
            "worker builder, hooks/claude-code/builder/settings.json: `permissions.allow[0]` `Edit(/src/**)`: a path pattern must be relative to the workspace root: no leading `/`, `//` or `~`, no `..`"
        ]
    );
}

#[test]
fn every_worker_needs_a_model() {
    // The profile schema already requires a model in `harness`; `model: ""` defers to the
    // harness default, which a launcher that passes every flag can't use.
    let mut factory = load(&factory_without_sources());
    factory.workers.get_mut("builder").unwrap().harness.model = None;
    factory.workers.get_mut("risk").unwrap().harness.model = Some(String::new());
    assert_eq!(
        refused_factory(&factory),
        vec![
            "worker builder: no model; set `model` or `harness.model` (or one in workerDefaults)",
            "worker risk: no model; set `model` or `harness.model` (or one in workerDefaults)",
        ]
    );
}

#[test]
fn every_problem_is_reported_at_once() {
    let dir = factory_without_sources();
    write(
        &dir,
        "hooks/claude-code/guard/settings.json",
        r#"{ "env": {}, "permissions": { "ask": [] } }"#,
    );
    write(
        &dir,
        "hooks/claude-code/builder/settings.json",
        r#"{ "model": "x" }"#,
    );
    assert_eq!(refused(&dir).len(), 3);
}

#[test]
fn skill_sources_are_checked_before_anything_is_fetched() {
    // The profile schema checks some of this too; sync doesn't rely on it.
    let mut factory = load(&factory_without_sources());
    let sha = "61703f8f71d668e40369940cc95e0d758d02e67b";
    factory.skill_sources = Some(serde_json::json!([
        { "repo": "github:a/b", "commit": "main", "include": ["x"], "into": "shared" },
        { "repo": "github:a/b", "commit": sha, "include": [], "into": "shared" },
        { "repo": "github:a/b", "commit": sha, "include": ["../x"], "into": "worker:nobody" },
        { "repo": "github:a/b", "commit": sha, "include": ["one/tdd"], "into": "shared" },
        { "repo": "github:c/d", "commit": sha, "include": ["two/tdd"], "into": "worker:builder" },
    ]));
    assert_eq!(
        refused_factory(&factory),
        vec![
            "x-skill-sources[0]: `commit` must be a full 40-character lowercase SHA, not `main`",
            "x-skill-sources[1]: `include` must be a non-empty list of paths",
            "x-skill-sources[2]: include `../x` must be a relative path to a skill directory",
            "x-skill-sources[2]: `into` must be `shared` or `worker:<name>` naming a worker of this factory",
            "skill `tdd` comes from both x-skill-sources[3] and x-skill-sources[4]",
        ]
    );
}

#[test]
fn a_local_skill_needs_a_skill_md_and_a_unique_name() {
    let dir = factory_without_sources();
    write(&dir, "skills/empty/README.md", "no SKILL.md here\n");
    write(
        &dir,
        "workers/builder/skills/write-orf/SKILL.md",
        "---\nname: write-orf\ndescription: again\nmetadata:\n  version: \"1.0.0\"\n---\n",
    );
    assert_eq!(
        refused(&dir),
        vec![
            "skills/empty: a skill directory needs a SKILL.md",
            "skill `write-orf` is in skills/ and in workers/builder/skills/: OFS gives the worker's copy precedence for that worker, but these tools write every skill to the one .claude/skills/ all workers share, so they cannot; rename one of the two",
        ]
    );
}

#[test]
fn two_workers_with_a_skill_of_one_name_is_a_limit_of_these_tools() {
    let dir = factory_without_sources();
    let skill = "---\nname: tdd\ndescription: d\nmetadata:\n  version: \"1.0.0\"\n---\n";
    write(&dir, "workers/builder/skills/tdd/SKILL.md", skill);
    write(&dir, "workers/reviewer/skills/tdd/SKILL.md", skill);
    assert_eq!(
        refused(&dir),
        vec![
            "skill `tdd` is in workers/builder/skills/ and in workers/reviewer/skills/: OFS gives each worker its own, but these tools write every skill to the one .claude/skills/ all workers share, so they cannot; rename one of the two",
        ]
    );
}

#[test]
fn a_skill_the_user_wrote_is_never_overwritten() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    write(&repo, ".claude/skills/write-orf/SKILL.md", "mine\n");
    let result = sync(&load(&dir), &repo, &no_sources());
    assert_eq!(
        result,
        Err(Error::Invalid(vec![
            ".claude/skills/write-orf/ exists and wasn't written by sync; remove or rename it, or the factory's skill `write-orf`".to_string()
        ]))
    );
    assert_eq!(read(&repo, ".claude/skills/write-orf/SKILL.md"), "mine\n");
}

#[test]
fn an_unreadable_control_room_settings_file_is_refused() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    write(&repo, ".claude/settings.json", "{ not json");
    let Err(Error::Invalid(problems)) = sync(&load(&dir), &repo, &no_sources()) else {
        panic!("expected a refusal");
    };
    assert_eq!(problems.len(), 1);
    assert!(problems[0].starts_with(".claude/settings.json: not valid JSON"));
    assert!(!repo.join(".factory").exists());
}
