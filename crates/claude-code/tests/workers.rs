//! The files under `.factory/workers/<name>/`.

mod common;

use claude_code::{RUNTIME_DENY, sync};
use common::*;
use serde_json::{Value, json};

const GUARD_DENY: [&str; 11] = [
    "Edit(src/acceptanceTest/**)",
    "Write(src/acceptanceTest/**)",
    "Edit(config/detekt/**)",
    "Write(config/detekt/**)",
    "Edit(src/test/kotlin/architecture/**)",
    "Write(src/test/kotlin/architecture/**)",
    "Edit(src/main/resources/db/migration/**)",
    "Edit(.github/**)",
    "Write(.github/**)",
    "Edit(.claude/**)",
    "Write(.claude/**)",
];

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_runtime_denies_git_that_always_changes_something_and_not_what_also_reads() {
    for kept in [
        "Bash(git commit:*)",
        "Bash(git push:*)",
        "Bash(git checkout:*)",
        "Bash(git reset:*)",
    ] {
        assert!(RUNTIME_DENY.contains(&kept), "{kept}");
    }
    // `git branch --show-current` and the like must stay possible.
    for gone in [
        "Bash(git branch:*)",
        "Bash(git tag:*)",
        "Bash(git remote:*)",
        "Bash(git config:*)",
    ] {
        assert!(!RUNTIME_DENY.contains(&gone), "{gone}");
    }
}

#[test]
fn every_fixture_worker_gets_the_guard_and_the_runtime_rules() {
    let sources = fixture_with_sources();
    let factory = load(&sources.factory);
    let repo = temp("repo");
    sync(&factory, &repo, &options(sources.repos)).unwrap();
    let names = [
        "builder",
        "foreman",
        "ops",
        "qa",
        "retro",
        "reviewer",
        "risk",
        "ticket-writer",
        "verifier",
    ];
    assert_eq!(factory.workers.keys().collect::<Vec<_>>(), names);
    for name in names {
        let dir = format!(".factory/workers/{name}");
        let settings = json(&repo, &format!("{dir}/settings.json"));
        let deny = strings(&settings["permissions"]["deny"]);
        for rule in GUARD_DENY.iter().chain(RUNTIME_DENY) {
            assert!(deny.contains(&rule.to_string()), "{name} lacks {rule}");
        }
        let stop = settings["hooks"].get("Stop").is_some();
        assert_eq!(stop, name == "builder", "Stop hook of {name}");
        let worker = json(&repo, &format!("{dir}/worker.json"));
        assert_eq!(worker["tools"], json!(["Glob", "Grep", "Read", "Skill"]));
        assert_eq!(worker["write"], json!([]));
        let model = if name == "risk" {
            "claude-sonnet-5-5"
        } else {
            "claude-opus-5-5"
        };
        assert_eq!(worker["model"], model);
        for file in ["prompt.md", "mcp.json"] {
            assert!(repo.join(&dir).join(file).is_file(), "{dir}/{file}");
        }
    }
    assert_eq!(
        json(&repo, ".factory/workers/ops/mcp.json"),
        json!({ "mcpServers": {
            "grafana": { "command": "mcp-grafana", "env": { "GRAFANA_URL": "https://grafana.flock.example" } },
            "jira": { "url": "https://mcp.atlassian.com/v1/sse" },
        }})
    );
}

#[test]
fn builder_settings_and_worker_json_in_full() {
    let dir = factory_without_sources();
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let mut deny: Vec<&str> = GUARD_DENY.to_vec();
    deny.extend(RUNTIME_DENY.iter().filter(|r| **r != "Edit(.claude/**)"));
    let rules: Vec<String> = deny.iter().map(|r| format!("      \"{r}\"")).collect();
    let expected = format!(
        r#"{{
  "hooks": {{
    "Stop": [
      {{
        "hooks": [
          {{
            "command": "./gradlew check -q || {{ echo 'gradlew check fails: fix it before you stop' >&2; exit 2; }}",
            "onFailure": "block",
            "timeout": 1800,
            "type": "command"
          }}
        ]
      }}
    ]
  }},
  "permissions": {{
    "allow": [],
    "deny": [
{}
    ]
  }}
}}
"#,
        rules.join(",\n")
    );
    assert_eq!(
        read(&repo, ".factory/workers/builder/settings.json"),
        expected
    );
    assert_eq!(
        read(&repo, ".factory/workers/builder/worker.json"),
        r#"{
  "disallowedTools": [],
  "model": "claude-opus-5-5",
  "name": "builder",
  "tools": [
    "Glob",
    "Grep",
    "Read",
    "Skill"
  ],
  "version": "1.0.0",
  "write": []
}
"#
    );
}

/// Every hook command of a worker's settings, as `(event, command object)`.
fn commands(settings: &Value) -> Vec<(String, Value)> {
    let mut found = Vec::new();
    for (event, entries) in settings["hooks"].as_object().unwrap() {
        for entry in entries.as_array().unwrap() {
            for hook in entry["hooks"].as_array().unwrap() {
                found.push((event.clone(), hook.clone()));
            }
        }
    }
    found
}

#[test]
fn a_strict_source_blocks_on_every_hook_failure_and_a_lax_one_does_not() {
    let dir = factory_without_sources();
    // The builder's own folder stays strict; the factory-wide guard gets a hook and loses
    // `strict`, so one worker holds both kinds.
    write(
        &dir,
        "hooks/claude-code/guard/settings.json",
        r#"{ "hooks": { "PreToolUse": [ { "matcher": "Bash", "hooks": [ { "type": "command", "command": "./guard.sh" } ] } ] } }"#,
    );
    edit(
        &dir,
        "factory.yaml",
        "    repository: { owner: flock-community, name: flock-factory }\n    strict: true\n",
        "    repository: { owner: flock-community, name: flock-factory }\n",
    );
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let settings = json(&repo, ".factory/workers/builder/settings.json");
    let found = commands(&settings);
    assert_eq!(found.len(), 2, "{settings:#}");
    for (event, hook) in found {
        match event.as_str() {
            "Stop" => assert_eq!(hook["onFailure"], "block", "{hook}"),
            _ => assert!(hook.get("onFailure").is_none(), "{hook}"),
        }
    }
    // The control room's settings hold no source's hooks, so nothing there changes.
    let control = json(&repo, ".claude/settings.json");
    for (_, hook) in commands(&control) {
        assert!(hook.get("onFailure").is_none(), "{hook}");
    }
}

#[test]
fn a_second_sync_writes_the_same_bytes() {
    let sources = fixture_with_sources();
    let factory = load(&sources.factory);
    let options = options(sources.repos);
    let repo = temp("repo");
    sync(&factory, &repo, &options).unwrap();
    let first = snapshot(&repo);
    sync(&factory, &repo, &options).unwrap();
    assert_eq!(snapshot(&repo), first);
    let other = temp("repo");
    sync(&factory, &other, &options).unwrap();
    assert_eq!(snapshot(&other), first);
}

#[test]
fn only_a_worker_with_a_shell_may_delete_with_factory_work_rm() {
    let dir = factory_without_sources();
    write(
        &dir,
        "hooks/claude-code/builder/settings.json",
        r#"{ "permissions": { "allow": ["Bash(./gradlew:*)"] } }"#,
    );
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();
    let builder = json(&repo, ".factory/workers/builder/settings.json");
    assert_eq!(
        builder["permissions"]["allow"],
        json!(["Bash(./gradlew:*)", "Bash(factory work rm:*)"])
    );
    let risk = json(&repo, ".factory/workers/risk/settings.json");
    assert_eq!(risk["permissions"]["allow"], json!([]));
    assert!(
        !strings(&json(&repo, ".factory/workers/risk/worker.json")["tools"])
            .contains(&"Bash".into())
    );
}

#[test]
fn allow_rules_add_up_and_every_deny_stays() {
    let dir = factory_without_sources();
    write(
        &dir,
        "hooks/claude-code/guard/settings.json",
        r#"{ "permissions": {
            "allow": ["Edit(src/**)", "Bash(./gradlew:*)"],
            "deny": ["Edit(src/acceptanceTest/**)", "WebSearch"] } }"#,
    );
    write(
        &dir,
        "hooks/claude-code/builder/settings.json",
        r#"{ "permissions": {
            "allow": ["Write(build.gradle.kts)", "Edit(src/acceptanceTest/**)", "Edit(src/**)", "WebFetch", "mcp__jira__search"],
            "deny": ["Bash(rm:*)"] },
           "hooks": { "Stop": [ { "hooks": [ { "type": "command", "command": "true" } ] } ] } }"#,
    );
    let repo = temp("repo");
    sync(&load(&dir), &repo, &no_sources()).unwrap();

    let builder = json(&repo, ".factory/workers/builder/settings.json");
    // The worker's own folder comes first in OFS order, then the factory's.
    assert_eq!(
        builder["permissions"]["allow"],
        json!([
            "Write(build.gradle.kts)",
            "Edit(src/acceptanceTest/**)",
            "Edit(src/**)",
            "WebFetch",
            "mcp__jira__search",
            "Bash(./gradlew:*)",
            "Bash(factory work rm:*)"
        ])
    );
    let deny = strings(&builder["permissions"]["deny"]);
    assert_eq!(
        &deny[..3],
        ["Bash(rm:*)", "Edit(src/acceptanceTest/**)", "WebSearch"]
    );
    assert!(
        deny.ends_with(
            &RUNTIME_DENY
                .iter()
                .map(|r| r.to_string())
                .collect::<Vec<_>>()
        )
    );
    assert_eq!(
        json(&repo, ".factory/workers/builder/worker.json"),
        json!({
            "disallowedTools": ["WebSearch"],
            "model": "claude-opus-5-5",
            "name": "builder",
            "tools": ["Bash", "Edit", "Glob", "Grep", "Read", "Skill", "WebFetch", "Write"],
            "version": "1.0.0",
            "write": ["build.gradle.kts", "src/acceptanceTest/**", "src/**"],
        })
    );

    let qa = json(&repo, ".factory/workers/qa/worker.json");
    assert_eq!(
        qa["tools"],
        json!(["Bash", "Edit", "Glob", "Grep", "Read", "Skill", "Write"])
    );
    assert_eq!(qa["write"], json!(["src/**"]));
    let qa_settings = json(&repo, ".factory/workers/qa/settings.json");
    assert!(!strings(&qa_settings["permissions"]["deny"]).contains(&"Bash(rm:*)".to_string()));
    assert!(
        strings(&qa_settings["permissions"]["allow"]).contains(&"Bash(factory work rm:*)".into())
    );

    // The worker's allow can't undo the factory's deny: the write check refuses it as well.
    let policy =
        claude_code::WritePolicy::load(&claude_code::worker_dir(&repo, "builder")).unwrap();
    assert!(policy.covers("src/main/kotlin/A.kt"));
    assert!(!policy.covers("src/acceptanceTest/kotlin/A.kt"));
}

#[test]
fn the_prompt_lists_the_workers_skills_and_that_it_never_commits() {
    let sources = fixture_with_sources();
    let repo = temp("repo");
    sync(&load(&sources.factory), &repo, &options(sources.repos)).unwrap();
    let prompt = read(&repo, ".factory/workers/ticket-writer/prompt.md");
    assert!(prompt.starts_with("Turn the idea into tickets a builder can finish in one day.\n"));
    assert!(prompt.contains(
        "## Skills to open when you need them\n\n\
         - `domain-modeling`: engineering/domain-modeling, first\n\
         - `grill-with-docs`: engineering/grill-with-docs, first\n\
         - `ticket-with-examples`: Structure of a flock-factory ticket. Use when writing or revising a Jira ticket for the factory.\n\
         - `to-tickets`: engineering/to-tickets, first\n\
         - `write-orf`: How to record review results, risk grades and assumptions as Open Review Format events. Use whenever you comment on, grade or resolve anything in a diff.\n\n\
         Never commit, push or open a pull request: the runtime commits your work after you stop.\n"
    ));
    // How a stage ends is in its input, which knows the stage.
    assert!(!prompt.contains("How you end"));
    assert!(!prompt.contains("status:"));
    // A worker without skills of its own still lists the shared ones.
    let foreman = read(&repo, ".factory/workers/foreman/prompt.md");
    assert!(
        foreman.contains("## Skills to open when you need them\n\n- `write-orf`: "),
        "{foreman}"
    );
}
