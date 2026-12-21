//! Edges of the loader: line numbers, extension keys, unsupported OFS, defaults and line endings.

mod common;

use std::fs;
use std::path::Path;

use common::{clean, edit, fixture, render, single, write};
use profile::{Check, Edges, Rule, Target, When};

fn at(d: &profile::Diagnostic) -> (Rule, &str, Option<usize>, &str) {
    (d.rule, d.file.as_str(), d.line, d.path.as_str())
}

// --- line numbers ---

#[test]
fn line_of_a_top_level_key() {
    let dir = fixture("top-level-line");
    edit(
        &dir,
        "factory.yaml",
        "name: flock-factory\n",
        "name: \"  \"\n",
    );
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (Rule::FactorySchema, "factory.yaml", Some(3), "/name")
    );
}

#[test]
fn line_of_a_nested_stage_key() {
    let dir = fixture("stage-line");
    edit(
        &dir,
        "factory.yaml",
        "x-max-rounds: 3",
        "x-max-rounds: many",
    );
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::FactorySchema,
            "factory.yaml",
            Some(107),
            "/blueprint/stages/build/x-max-rounds"
        )
    );
    assert!(d.to_string().starts_with(
        "error[factory-schema] factory.yaml:107 /blueprint/stages/build/x-max-rounds: "
    ));
}

#[test]
fn line_of_a_worker_frontmatter_key_counts_the_fence() {
    let dir = fixture("worker-line");
    edit(
        &dir,
        "workers/builder/worker.md",
        "strict: true",
        "strict: yes-please",
    );
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::WorkerSchema,
            "workers/builder/worker.md",
            Some(9),
            "/hooks/0/strict"
        )
    );
}

// --- extension keys ---

fn unknown_x_key(file: &str, anchor: &str, inserted: &str, pointer: &str, line: usize) {
    let dir = fixture("unknown-x");
    edit(&dir, file, anchor, &format!("{anchor}{inserted}"));
    let d = single(&dir);
    let rule = if file == "factory.yaml" {
        Rule::FactorySchema
    } else {
        Rule::WorkerSchema
    };
    assert_eq!(at(&d), (rule, file, Some(line), pointer), "{d}");
    assert!(d.message.contains("propertyNames"), "{d}");
}

#[test]
fn unknown_x_key_at_factory_level() {
    unknown_x_key(
        "factory.yaml",
        "x-version: \"2.0.0\"\n",
        "x-owner: flock\n",
        "/x-owner",
        7,
    );
}

#[test]
fn unknown_x_key_at_stage_level() {
    unknown_x_key(
        "factory.yaml",
        "      x-max-rounds: 3\n",
        "      x-retries: 2\n",
        "/blueprint/stages/build/x-retries",
        108,
    );
}

#[test]
fn unknown_x_key_at_edge_level() {
    unknown_x_key(
        "factory.yaml",
        "          when: \"Otherwise.\"\n",
        "          x-weight: 1\n",
        "/blueprint/stages/qa-run/to/1/x-weight",
        144,
    );
}

#[test]
fn unknown_x_key_at_start_edge_level() {
    unknown_x_key(
        "factory.yaml",
        "      - { stage: ticket,  when: \"The run starts from an idea or a request.\"",
        ", x-first: true",
        "/blueprint/start/to/0/x-first",
        75,
    );
}

#[test]
fn unknown_x_key_at_worker_level() {
    unknown_x_key(
        "workers/qa/worker.md",
        "x-version: \"1.0.0\"\n",
        "x-team: qa\n",
        "/x-team",
        5,
    );
}

#[test]
fn x_warp_is_accepted_wherever_profile_keys_are() {
    let dir = fixture("x-warp");
    edit(
        &dir,
        "factory.yaml",
        "x-version: \"2.0.0\"\n",
        "x-version: \"2.0.0\"\nx-warp: { team: flock }\n",
    );
    edit(
        &dir,
        "factory.yaml",
        "      x-max-rounds: 3\n",
        "      x-max-rounds: 3\n      x-warp: { pool: big }\n",
    );
    edit(
        &dir,
        "factory.yaml",
        "          when: \"Otherwise.\"\n",
        "          when: \"Otherwise.\"\n          x-warp: {}\n",
    );
    edit(
        &dir,
        "workers/qa/worker.md",
        "x-version: \"1.0.0\"\n",
        "x-version: \"1.0.0\"\nx-warp: { seat: 1 }\n",
    );
    clean(&dir);
}

// --- extension keys at the OFS levels the profile defines no key for ---

/// One object in which OFS allows `x-` keys and the profile defines none: `to` puts `$K` there.
struct Level {
    file: &'static str,
    from: &'static str,
    to: &'static str,
    object: &'static str,
    line: usize,
    /// What the loader says once the schema accepts the object: nothing, or that it cannot run it.
    otherwise: Option<Rule>,
}

const fn level(
    file: &'static str,
    from: &'static str,
    to: &'static str,
    object: &'static str,
    line: usize,
) -> Level {
    Level {
        file,
        from,
        to,
        object,
        line,
        otherwise: None,
    }
}

const FACTORY: &str = "factory.yaml";
const QA: &str = "workers/qa/worker.md";
const BUILDER: &str = "workers/builder/worker.md";
const DEFAULTS: &str = "workerDefaults:\n";
const RUNNER: &str = "  runner: linux-docker\n";
const VERSION: &str = "x-version: \"1.0.0\"\n";
const RISK_PROMPT: &str = "      prompt: { file: stages/risk.md }\n";

const LEVELS: &[Level] = &[
    level(
        FACTORY,
        "name: price-service }",
        "name: price-service, $K: 1 }",
        "/repositories/1",
        10,
    ),
    level(
        FACTORY,
        DEFAULTS,
        "integrations:\n  - { type: slack, $K: 1 }\nworkerDefaults:\n",
        "/integrations/0",
        25,
    ),
    level(
        FACTORY,
        "    url: https://mcp.atlassian.com/v1/sse\n",
        "    url: https://mcp.atlassian.com/v1/sse\n    $K: 1\n",
        "/mcpServers/jira",
        17,
    ),
    level(
        FACTORY,
        "    strict: true\n",
        "    strict: true\n    $K: 1\n",
        "/hooks/0",
        23,
    ),
    level(
        FACTORY,
        "    repository: { owner: flock-community, name: flock-factory }",
        "    repository: { owner: flock-community, name: flock-factory, $K: 1 }",
        "/hooks/0/repository",
        21,
    ),
    level(
        FACTORY,
        DEFAULTS,
        "networkPolicy: { allowedHosts: [api.anthropic.com], $K: 1 }\nworkerDefaults:\n",
        "/networkPolicy",
        24,
    ),
    level(
        FACTORY,
        DEFAULTS,
        "cloudProviders: { $K: 1 }\nworkerDefaults:\n",
        "/cloudProviders",
        24,
    ),
    level(
        FACTORY,
        DEFAULTS,
        "cloudProviders:\n  gcp: { projectNumber: \"1\", workloadIdentityFederationPoolId: pool, workloadIdentityFederationProviderId: provider, $K: 1 }\nworkerDefaults:\n",
        "/cloudProviders/gcp",
        25,
    ),
    level(
        FACTORY,
        DEFAULTS,
        "cloudProviders:\n  aws: { roleArn: \"arn:aws:iam::1:role/factory\", $K: 1 }\nworkerDefaults:\n",
        "/cloudProviders/aws",
        25,
    ),
    level(
        FACTORY,
        RUNNER,
        "  runner: linux-docker\n  $K: 1\n",
        "/workerDefaults",
        27,
    ),
    level(
        FACTORY,
        "model: claude-opus-5-5 }",
        "model: claude-opus-5-5, $K: 1 }",
        "/workerDefaults/harness",
        25,
    ),
    level(
        FACTORY,
        "model: claude-opus-5-5 }",
        "model: claude-opus-5-5, auth: { source: environment, $K: 1 } }",
        "/workerDefaults/harness/auth",
        25,
    ),
    level(
        FACTORY,
        RUNNER,
        "  runner: linux-docker\n  mcpServers:\n    docs: { command: docs-mcp, $K: 1 }\n",
        "/workerDefaults/mcpServers/docs",
        28,
    ),
    level(
        FACTORY,
        RUNNER,
        "  runner: linux-docker\n  hooks:\n    - { format: claude-code, path: hooks/claude-code/guard, repository: { owner: flock-community, name: flock-factory }, $K: 1 }\n",
        "/workerDefaults/hooks/0",
        28,
    ),
    level(
        FACTORY,
        RUNNER,
        "  runner: linux-docker\n  hooks:\n    - { format: claude-code, path: hooks/claude-code/guard, repository: { owner: flock-community, name: flock-factory, $K: 1 } }\n",
        "/workerDefaults/hooks/0/repository",
        28,
    ),
    level(
        FACTORY,
        DEFAULTS,
        "scorerDefaults: { model: claude-haiku-5, $K: 1 }\nworkerDefaults:\n",
        "/scorerDefaults",
        24,
    ),
    level(
        FACTORY,
        DEFAULTS,
        "scorerDefaults:\n  mcpServers:\n    docs: { command: docs-mcp, $K: 1 }\nworkerDefaults:\n",
        "/scorerDefaults/mcpServers/docs",
        26,
    ),
    level(
        FACTORY,
        "blueprint:\n",
        "blueprint:\n  $K: 1\n",
        "/blueprint",
        72,
    ),
    level(
        FACTORY,
        "  start:\n",
        "  start:\n    $K: 1\n",
        "/blueprint/start",
        74,
    ),
    level(
        FACTORY,
        "        approve:\n",
        "        approve:\n          $K: 1\n",
        "/blueprint/stages/ticket/gates/approve",
        86,
    ),
    level(
        FACTORY,
        "{ file: stages/build.md }",
        "{ file: stages/build.md, $K: 1 }",
        "/blueprint/stages/build/prompt",
        105,
    ),
    Level {
        otherwise: Some(Rule::UnsupportedFeature),
        ..level(
            FACTORY,
            RISK_PROMPT,
            "      start: { to: grade, $K: 1 }\n      stages:\n        grade: { worker: risk, prompt: Grade., to: end }\n",
            "/blueprint/stages/risk/start",
            127,
        )
    },
    Level {
        otherwise: Some(Rule::UnsupportedFeature),
        ..level(
            FACTORY,
            RISK_PROMPT,
            "      start: { to: grade }\n      stages:\n        grade: { worker: risk, prompt: Grade., gates: { ok: { prompt: Look., outputs: ok, x-answers: [ok], $K: 1 } }, to: end }\n",
            "/blueprint/stages/risk/stages/grade/gates/ok",
            129,
        )
    },
    level(
        QA,
        VERSION,
        "x-version: \"1.0.0\"\nharness: { model: claude-haiku-5, $K: 1 }\n",
        "/harness",
        5,
    ),
    level(
        QA,
        VERSION,
        "x-version: \"1.0.0\"\nharness: { auth: { source: environment, $K: 1 } }\n",
        "/harness/auth",
        5,
    ),
    level(
        QA,
        VERSION,
        "x-version: \"1.0.0\"\nmcpServers: { docs: { command: docs-mcp, $K: 1 } }\n",
        "/mcpServers/docs",
        5,
    ),
    level(
        QA,
        VERSION,
        "x-version: \"1.0.0\"\nrequiredRepos: [{ owner: flock, name: price-service, $K: 1 }]\n",
        "/requiredRepos/0",
        5,
    ),
    level(
        QA,
        VERSION,
        "x-version: \"1.0.0\"\nnetworkPolicy: { deniedHosts: [example.com], $K: 1 }\n",
        "/networkPolicy",
        5,
    ),
    level(
        BUILDER,
        "    strict: true\n",
        "    strict: true\n    $K: 1\n",
        "/hooks/0",
        10,
    ),
    level(
        BUILDER,
        "name: flock-factory }",
        "name: flock-factory, $K: 1 }",
        "/hooks/0/repository",
        8,
    ),
];

fn with_key(level: &Level, key: &str) -> profile::Loaded {
    let dir = fixture("level");
    edit(&dir, level.file, level.from, &level.to.replace("$K", key));
    profile::load(&dir)
}

#[test]
fn an_unknown_x_key_is_rejected_at_every_ofs_level() {
    for level in LEVELS {
        let loaded = with_key(level, "x-nonsense");
        let rule = if level.file == FACTORY {
            Rule::FactorySchema
        } else {
            Rule::WorkerSchema
        };
        let found: Vec<_> = loaded.diagnostics.iter().map(at).collect();
        let pointer = format!("{}/x-nonsense", level.object);
        assert_eq!(
            found,
            [(rule, level.file, Some(level.line), pointer.as_str())],
            "{:#?}",
            render(&loaded.diagnostics)
        );
        assert!(loaded.factory.is_none(), "{pointer}");
    }
}

#[test]
fn x_warp_is_accepted_at_every_ofs_level() {
    for level in LEVELS {
        let loaded = with_key(level, "x-warp");
        let found: Vec<Rule> = loaded.diagnostics.iter().map(|d| d.rule).collect();
        let expected: Vec<Rule> = level.otherwise.into_iter().collect();
        assert_eq!(
            found,
            expected,
            "{}: {:#?}",
            level.object,
            render(&loaded.diagnostics)
        );
    }
}

#[test]
fn x_max_rounds_on_a_gate_is_rejected() {
    unknown_x_key(
        "factory.yaml",
        "        approve:\n",
        "          x-max-rounds: 2\n",
        "/blueprint/stages/ticket/gates/approve/x-max-rounds",
        86,
    );
}

#[test]
fn x_when_on_the_start_object_is_rejected() {
    unknown_x_key(
        "factory.yaml",
        "  start:\n",
        "    x-when: { orf: no-open-blocking }\n",
        "/blueprint/start/x-when",
        74,
    );
}

#[test]
fn x_check_on_the_blueprint_root_is_rejected() {
    unknown_x_key(
        "factory.yaml",
        "blueprint:\n",
        "  x-check: { checks: [{ run: \"./gradlew check\" }] }\n",
        "/blueprint/x-check",
        72,
    );
}

#[test]
fn names_in_free_form_maps_are_not_extension_keys() {
    let dir = fixture("free-form");
    edit(
        &dir,
        "factory.yaml",
        "    url: https://mcp.atlassian.com/v1/sse\n",
        "    url: https://mcp.atlassian.com/v1/sse\n    headers: { x-api-key: from-the-runner }\n  x-local:\n    command: docs-mcp\n    env: { x-debug: \"1\" }\n",
    );
    let factory = clean(&dir);
    assert!(factory.mcp_servers.unwrap().get("x-local").is_some());
}

// Stage and gate names share their map with no profile key, but PROFILE.md §3 still forbids
// the `x-` prefix so a name can never be mistaken for one.
#[test]
fn a_stage_or_gate_name_starting_with_x_is_rejected() {
    schema_rejects(
        "x-gate-name",
        "        approve:\n",
        "        x-approve:\n",
        "/blueprint/stages/ticket/gates/x-approve",
        85,
    );
    schema_rejects(
        "x-stage-name",
        "    risk:\n",
        "    x-risk:\n",
        "/blueprint/stages/x-risk",
        125,
    );
}

// --- stage shapes and defaults ---

#[test]
fn a_stage_with_an_inline_prompt() {
    let dir = fixture("inline");
    edit(
        &dir,
        "factory.yaml",
        "prompt: { file: stages/build.md }",
        "prompt: |\n        Build it test-first.\n        Then stop.",
    );
    let factory = clean(&dir);
    assert_eq!(
        factory.blueprint.stage("build").unwrap().prompt,
        "Build it test-first.\nThen stop.\n"
    );
}

#[test]
fn on_fail_defaults_to_the_stage_itself() {
    let dir = fixture("on-fail");
    edit(
        &dir,
        "factory.yaml",
        "        onFail: build\n      to: risk",
        "      to: risk",
    );
    let factory = clean(&dir);
    let check = factory
        .blueprint
        .stage("verify-build")
        .unwrap()
        .check
        .clone();
    assert_eq!(check.unwrap().on_fail, "verify-build");
}

#[test]
fn max_rounds_is_read_when_declared() {
    let dir = fixture("rounds");
    edit(&dir, "factory.yaml", "x-max-rounds: 3", "x-max-rounds: 5");
    let factory = clean(&dir);
    assert_eq!(factory.blueprint.stage("build").unwrap().max_rounds, 5);
    assert_eq!(factory.blueprint.stage("risk").unwrap().max_rounds, 3);
}

#[test]
fn several_checks_keep_their_order() {
    let dir = fixture("checks");
    edit(
        &dir,
        "factory.yaml",
        "checks: [{ run: \"./gradlew check\", timeout: 1800 }]",
        "checks: [{ run: \"./gradlew check\" }, { orf: no-open-blocking }, { orf: { tagBelow: { id: attention, value: 1 } } }]",
    );
    let factory = clean(&dir);
    let check = factory
        .blueprint
        .stage("verify-build")
        .unwrap()
        .check
        .clone()
        .unwrap();
    assert_eq!(
        check.checks,
        [
            Check::Run {
                command: "./gradlew check".into(),
                timeout: None
            },
            Check::NoOpenBlocking,
            Check::TagBelow {
                id: "attention".into(),
                value: 1.0
            },
        ]
    );
}

#[test]
fn no_own_open_blocking_is_its_own_check() {
    let dir = fixture("own-blocking");
    edit(
        &dir,
        "factory.yaml",
        "checks: [{ run: \"./gradlew check\", timeout: 1800 }]",
        "checks: [{ orf: no-own-open-blocking }, { orf: no-open-blocking }]",
    );
    let factory = clean(&dir);
    let check = factory
        .blueprint
        .stage("verify-build")
        .unwrap()
        .check
        .clone();
    assert_eq!(
        check.unwrap().checks,
        [Check::NoOwnOpenBlocking, Check::NoOpenBlocking]
    );
}

#[test]
fn an_unknown_orf_check_is_refused() {
    let dir = fixture("unknown-orf");
    edit(
        &dir,
        "factory.yaml",
        "checks: [{ run: \"./gradlew check\", timeout: 1800 }]",
        "checks: [{ orf: no-blocking-at-all }]",
    );
    assert!(profile::load(&dir).has_errors());
}

// --- line endings and frontmatter ---

fn to_crlf(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            to_crlf(&path);
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("yaml" | "md")
        ) {
            let text = fs::read_to_string(&path).unwrap();
            fs::write(&path, text.replace('\n', "\r\n")).unwrap();
        }
    }
}

#[test]
fn crlf_line_endings_load_the_same() {
    let dir = fixture("crlf");
    to_crlf(&dir);
    let factory = clean(&dir);
    let reference = clean(&common::example());
    assert_eq!(
        factory.blueprint.stage("build").unwrap().prompt,
        reference.blueprint.stage("build").unwrap().prompt
    );
    assert_eq!(factory.workers["qa"].prompt, reference.workers["qa"].prompt);
    assert!(!factory.workers["qa"].prompt.contains('\r'));
}

#[test]
fn crlf_keeps_line_numbers() {
    let dir = fixture("crlf-lines");
    edit(&dir, "factory.yaml", "worker: builder", "worker: build-bot");
    to_crlf(&dir);
    let d = single(&dir);
    assert_eq!(at(&d).2, Some(104));
}

#[test]
fn a_worker_md_without_frontmatter() {
    let dir = fixture("no-frontmatter");
    write(
        &dir,
        "workers/qa/worker.md",
        "You write acceptance tests.\n",
    );
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::InvalidFrontmatter,
            "workers/qa/worker.md",
            Some(1),
            ""
        )
    );
}

#[test]
fn a_worker_md_without_closing_fence() {
    let dir = fixture("no-closing");
    write(
        &dir,
        "workers/qa/worker.md",
        "---\nx-version: \"1.0.0\"\nBody\n",
    );
    assert_eq!(single(&dir).rule, Rule::InvalidFrontmatter);
}

#[test]
fn empty_frontmatter_is_an_empty_mapping() {
    let dir = fixture("empty-frontmatter");
    write(&dir, "workers/qa/worker.md", "---\n---\nBody\n");
    let d = single(&dir);
    assert_eq!(d.rule, Rule::WorkerSchema, "{d}");
    assert!(d.message.contains("x-version"), "{d}");
}

#[test]
fn bad_yaml_in_frontmatter_reports_the_file_line() {
    let dir = fixture("frontmatter-yaml");
    edit(
        &dir,
        "workers/qa/worker.md",
        "workerRole: verify",
        "workerRole: [verify",
    );
    let d = single(&dir);
    assert_eq!(d.rule, Rule::InvalidYaml);
    assert_eq!(d.file, "workers/qa/worker.md");
    assert!(matches!(d.line, Some(3..=5)), "{d}");
}

#[test]
fn duplicate_keys_are_rejected() {
    let dir = fixture("duplicate");
    edit(
        &dir,
        "factory.yaml",
        "      x-max-rounds: 3\n",
        "      x-max-rounds: 3\n      x-max-rounds: 4\n",
    );
    let d = single(&dir);
    assert_eq!(at(&d), (Rule::InvalidYaml, "factory.yaml", Some(108), ""));
}

#[test]
fn a_missing_or_empty_directory() {
    let dir = fixture("empty");
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(single(&dir).rule, Rule::MissingFactoryYaml);
    fs::create_dir_all(&dir).unwrap();
    assert_eq!(single(&dir).rule, Rule::MissingFactoryYaml);
}

#[test]
fn a_wrong_version_stops_before_the_schema() {
    let dir = fixture("version-first");
    edit(&dir, "factory.yaml", "schemaVersion: \"0.2.0\"\n", "");
    edit(&dir, "factory.yaml", "worker: builder", "worker: build-bot");
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::UnsupportedSchemaVersion,
            "factory.yaml",
            None,
            "/schemaVersion"
        )
    );
}

#[test]
fn a_missing_profile_is_reported() {
    let dir = fixture("no-profile");
    edit(
        &dir,
        "factory.yaml",
        "x-profile: \"open-factory-profile@0.1\"\n",
        "",
    );
    assert_eq!(single(&dir).rule, Rule::UnsupportedProfile);
}

#[test]
fn a_schema_invalid_factory_skips_the_cross_file_rules() {
    let dir = fixture("schema-first");
    edit(&dir, "factory.yaml", "x-max-rounds: 3", "x-max-rounds: 0");
    edit(&dir, "factory.yaml", "worker: builder", "worker: build-bot");
    assert_eq!(single(&dir).rule, Rule::FactorySchema);
}

#[test]
fn workers_outside_the_blueprint_are_checked_too() {
    let dir = fixture("ops");
    edit(
        &dir,
        "workers/ops/worker.md",
        "workerRole: triage",
        "workerRole: watcher",
    );
    let d = single(&dir);
    assert_eq!(
        (d.rule, d.file.as_str()),
        (Rule::WorkerSchema, "workers/ops/worker.md")
    );
}

// --- hooks ---

#[test]
fn a_hook_directory_without_settings_json() {
    let dir = fixture("no-settings");
    fs::remove_file(dir.join("hooks/claude-code/builder/settings.json")).unwrap();
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::InvalidHookSettings,
            "hooks/claude-code/builder/settings.json",
            None,
            ""
        )
    );
}

#[test]
fn hook_settings_must_be_an_object() {
    let dir = fixture("settings-array");
    write(&dir, "hooks/claude-code/guard/settings.json", "[]\n");
    assert_eq!(single(&dir).rule, Rule::InvalidHookSettings);
}

#[test]
fn a_hook_path_with_dot_dot() {
    let dir = fixture("hook-dotdot");
    edit(
        &dir,
        "factory.yaml",
        "path: hooks/claude-code/guard",
        "path: hooks/../../guard",
    );
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::PathOutsideFactory,
            "factory.yaml",
            Some(20),
            "/hooks/0/path"
        )
    );
}

#[test]
fn a_hook_in_another_format_is_unsupported() {
    let dir = fixture("cursor");
    edit(
        &dir,
        "factory.yaml",
        "  - format: claude-code",
        "  - format: cursor",
    );
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::UnsupportedFeature,
            "factory.yaml",
            Some(19),
            "/hooks/0/format"
        )
    );
}

#[test]
fn a_hook_that_fails_the_run_on_ask_is_unsupported() {
    let dir = fixture("fail-run");
    edit(
        &dir,
        "factory.yaml",
        "    strict: true\n",
        "    strict: true\n    onAsk: fail_run\n",
    );
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::UnsupportedFeature,
            "factory.yaml",
            Some(23),
            "/hooks/0/onAsk"
        )
    );
}

#[test]
fn a_hook_that_denies_on_ask_is_what_headless_workers_do() {
    let dir = fixture("deny-on-ask");
    edit(
        &dir,
        "factory.yaml",
        "    strict: true\n",
        "    strict: true\n    onAsk: deny\n",
    );
    clean(&dir);
}

#[test]
fn a_hook_without_repository_is_unsupported() {
    let dir = fixture("absolute-hook");
    edit(
        &dir,
        "workers/builder/worker.md",
        "    path: hooks/claude-code/builder\n    repository: { owner: flock-community, name: flock-factory }\n",
        "    path: /etc/hooks\n",
    );
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::UnsupportedFeature,
            "workers/builder/worker.md",
            Some(6),
            "/hooks/0"
        )
    );
}

#[test]
fn worker_defaults_hooks_are_inherited_and_checked_once() {
    let dir = fixture("default-hooks");
    edit(
        &dir,
        "factory.yaml",
        "  runner: linux-docker\n",
        "  runner: linux-docker\n  hooks:\n    - { format: claude-code, path: hooks/claude-code/default, repository: { owner: flock-community, name: flock-factory } }\n",
    );
    let loaded = profile::load(&dir);
    let found: Vec<_> = loaded
        .diagnostics
        .iter()
        .map(|d| (d.rule, d.file.as_str(), d.line))
        .collect();
    assert_eq!(
        found,
        [(Rule::MissingHookDir, "factory.yaml", Some(28))],
        "{:#?}",
        render(&loaded.diagnostics)
    );

    write(&dir, "hooks/claude-code/default/settings.json", "{}");
    let factory = clean(&dir);
    let qa: Vec<&str> = factory
        .hooks_for(&factory.workers["qa"])
        .map(|h| h.path.as_str())
        .collect();
    assert_eq!(qa, ["hooks/claude-code/default", "hooks/claude-code/guard"]);
    let builder: Vec<&str> = factory
        .hooks_for(&factory.workers["builder"])
        .map(|h| h.path.as_str())
        .collect();
    assert_eq!(
        builder,
        ["hooks/claude-code/builder", "hooks/claude-code/guard"],
        "a declared list replaces the default"
    );
}

// --- harness defaulting ---

#[test]
fn harness_fields_merge_over_worker_defaults() {
    let dir = fixture("harness");
    edit(
        &dir,
        "workers/qa/worker.md",
        "x-version: \"1.0.0\"\n",
        "x-version: \"1.0.0\"\nharness: { type: null, reasoningLevel: null }\n",
    );
    edit(
        &dir,
        "workers/verifier/worker.md",
        "x-version: \"1.0.0\"\n",
        "x-version: \"1.0.0\"\nmodel: claude-haiku-5\n",
    );
    let factory = clean(&dir);
    let qa = &factory.workers["qa"].harness;
    assert_eq!(
        (
            qa.kind.as_deref(),
            qa.model.as_deref(),
            qa.reasoning_level.as_deref()
        ),
        (Some("claude-code"), Some("claude-opus-5-5"), None)
    );
    let verifier = &factory.workers["verifier"].harness;
    assert_eq!(
        (verifier.kind.as_deref(), verifier.model.as_deref()),
        (None, Some("claude-haiku-5")),
        "`model` selects the runtime's default harness"
    );
}

// --- what this runtime does not support is rejected, not ignored ---

fn unsupported(name: &str, file: &str, from: &str, to: &str, pointer: &str) {
    let dir = fixture(name);
    edit(&dir, file, from, to);
    let d = single(&dir);
    assert_eq!(
        (d.rule, d.file.as_str(), d.path.as_str()),
        (Rule::UnsupportedFeature, file, pointer),
        "{d}"
    );
    assert!(d.line.is_some(), "{d}");
}

#[test]
fn a_shared_blueprint_is_unsupported() {
    let dir = fixture("blueprint-extends");
    let text = fs::read_to_string(dir.join("factory.yaml")).unwrap();
    let cut = text.find("blueprint:").unwrap();
    write(
        &dir,
        "factory.yaml",
        &format!("{}blueprint:\n  extends: warp/core@^1\n", &text[..cut]),
    );
    let d = single(&dir);
    assert_eq!(
        (d.rule, d.path.as_str(), d.line),
        (Rule::UnsupportedFeature, "/blueprint/extends", Some(72))
    );
}

#[test]
fn no_blueprint_is_unsupported() {
    let dir = fixture("no-blueprint");
    let text = fs::read_to_string(dir.join("factory.yaml")).unwrap();
    let cut = text.find("blueprint:").unwrap();
    write(&dir, "factory.yaml", &text[..cut]);
    let d = single(&dir);
    assert_eq!(
        (d.rule, d.file.as_str()),
        (Rule::UnsupportedFeature, "factory.yaml")
    );
}

#[test]
fn an_imported_stage_is_unsupported() {
    unsupported(
        "stage-extends",
        "factory.yaml",
        "    risk:\n      worker: risk\n      prompt: { file: stages/risk.md }\n      outputs: A risk tag per hunk and one on the diff, in ORF.\n",
        "    risk:\n      extends: warp/risk@^1\n",
        "/blueprint/stages/risk/extends",
    );
}

#[test]
fn a_nested_scope_is_unsupported() {
    unsupported(
        "nested",
        "factory.yaml",
        "    risk:\n      worker: risk\n      prompt: { file: stages/risk.md }\n",
        "    risk:\n      worker: risk\n      start: { to: grade }\n      stages:\n        grade: { worker: risk, prompt: Grade., to: end }\n",
        "/blueprint/stages/risk/stages",
    );
}

#[test]
fn a_shared_worker_reference_is_unsupported() {
    unsupported(
        "shared-worker",
        "factory.yaml",
        "      worker: risk\n",
        "      worker: warp/core/risk@1.0.0\n",
        "/blueprint/stages/risk/worker",
    );
}

#[test]
fn a_worker_extending_a_shared_worker_is_unsupported() {
    unsupported(
        "worker-extends",
        "workers/qa/worker.md",
        "x-version: \"1.0.0\"\n",
        "x-version: \"1.0.0\"\nextends: warp/core/qa@^1\n",
        "/extends",
    );
}

#[test]
fn a_harness_other_than_claude_code_is_unsupported() {
    unsupported(
        "harness-defaults",
        "factory.yaml",
        "harness: { type: claude-code, model: claude-opus-5-5 }",
        "harness: { type: codex, model: gpt-6 }",
        "/workerDefaults/harness/type",
    );
    unsupported(
        "harness-worker",
        "workers/qa/worker.md",
        "x-version: \"1.0.0\"\n",
        "x-version: \"1.0.0\"\nharness: { type: gemini }\n",
        "/harness/type",
    );
}

#[test]
fn a_reasoning_level_is_unsupported() {
    unsupported(
        "reasoning-defaults",
        "factory.yaml",
        "harness: { type: claude-code, model: claude-opus-5-5 }",
        "harness: { type: claude-code, model: claude-opus-5-5, reasoningLevel: high }",
        "/workerDefaults/harness/reasoningLevel",
    );
    unsupported(
        "reasoning-worker",
        "workers/qa/worker.md",
        "x-version: \"1.0.0\"\n",
        "x-version: \"1.0.0\"\nharness: { reasoningLevel: low }\n",
        "/harness/reasoningLevel",
    );
    // An empty level clears an inherited one (OFS §4): nothing is set, so nothing is dropped.
    let dir = fixture("reasoning-cleared");
    edit(
        &dir,
        "workers/qa/worker.md",
        "x-version: \"1.0.0\"\n",
        "x-version: \"1.0.0\"\nharness: { reasoningLevel: \"\" }\n",
    );
    clean(&dir);
}

// --- edges and joins ---

#[test]
fn start_may_not_go_to_end() {
    let dir = fixture("start-end");
    edit(
        &dir,
        "factory.yaml",
        "{ stage: prepare, when:",
        "{ stage: end, when:",
    );
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::UnknownEdgeTarget,
            "factory.yaml",
            Some(76),
            "/blueprint/start/to/1/stage"
        )
    );
}

#[test]
fn a_stage_edge_may_go_to_end() {
    let factory = clean(&common::example());
    let ticket = factory.blueprint.stage("ticket").unwrap();
    assert_eq!(ticket.to.targets()[1], &Target::End);
}

#[test]
fn a_stage_cannot_join_itself() {
    let dir = fixture("self-join");
    edit(
        &dir,
        "factory.yaml",
        "x-join: [build, acceptance-tests]",
        "x-join: [build, verify-build]",
    );
    let loaded = profile::load(&dir);
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|d| d.rule == Rule::UnknownJoinStage
                && d.path == "/blueprint/stages/verify-build/x-join/1"),
        "{:#?}",
        render(&loaded.diagnostics)
    );
}

#[test]
fn a_joined_stage_with_one_edge_elsewhere_does_not_reach_the_join() {
    let dir = fixture("join-branch");
    edit(
        &dir,
        "factory.yaml",
        "      x-max-rounds: 3\n      to: verify-build\n",
        "      x-max-rounds: 3\n      to:\n        - { stage: verify-build, when: Built. }\n        - { stage: end, when: Nothing to build. }\n",
    );
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (
            Rule::JoinNotReached,
            "factory.yaml",
            Some(110),
            "/blueprint/stages/build/to/1/stage"
        )
    );
}

#[test]
fn edges_list_targets_in_order() {
    let factory = clean(&common::example());
    let Edges::When(start) = &factory.blueprint.start else {
        panic!()
    };
    assert_eq!(start.len(), 2);
    assert_eq!(start[1].when, "The run starts from an approved ticket.");
}

// --- gates and questions: what the schema enforces ---

/// The schema alone rejects this mutation, with one error at `pointer`.
fn schema_rejects(name: &str, from: &str, to: &str, pointer: &str, line: usize) -> String {
    let dir = fixture(name);
    edit(&dir, "factory.yaml", from, to);
    let d = single(&dir);
    assert_eq!(
        at(&d),
        (Rule::FactorySchema, "factory.yaml", Some(line), pointer),
        "{d}"
    );
    d.message
}

const MERGE_ANSWERS: &str = "          x-answers: [merge, rework]\n";

#[test]
fn a_gate_without_answers_is_rejected() {
    let message = schema_rejects(
        "no-answers",
        MERGE_ANSWERS,
        "",
        "/blueprint/stages/merge/gates/merge",
        170,
    );
    assert!(message.contains("x-answers"), "{message}");
}

#[test]
fn gate_answers_are_a_non_empty_set_of_tokens() {
    for (name, answers, pointer) in [
        (
            "answers-empty",
            "[]",
            "/blueprint/stages/merge/gates/merge/x-answers",
        ),
        (
            "answers-duplicate",
            "[merge, rework, merge]",
            "/blueprint/stages/merge/gates/merge/x-answers",
        ),
        (
            "answers-token",
            "[merge, Rework]",
            "/blueprint/stages/merge/gates/merge/x-answers/1",
        ),
        (
            "answers-space",
            "[merge, \"re work\"]",
            "/blueprint/stages/merge/gates/merge/x-answers/1",
        ),
    ] {
        schema_rejects(
            name,
            MERGE_ANSWERS,
            &format!("          x-answers: {answers}\n"),
            pointer,
            173,
        );
    }
}

#[test]
fn a_gate_with_when_is_rejected() {
    schema_rejects(
        "gate-when",
        "        merge:\n          prompt:",
        "        merge:\n          when: Always.\n          prompt:",
        "/blueprint/stages/merge/gates/merge/when",
        171,
    );
}

#[test]
fn a_parallel_stage_with_a_gate_is_rejected() {
    schema_rejects(
        "parallel-gate",
        "      x-parallel: true\n",
        "      x-parallel: true\n      gates:\n        go:\n          prompt: Go?\n          outputs: go\n          x-answers: [go]\n",
        "/blueprint/stages/prepare/gates",
        99,
    );
}

#[test]
fn x_questions_is_a_boolean() {
    schema_rejects(
        "questions-text",
        "x-questions: true",
        "x-questions: \"yes\"",
        "/blueprint/stages/ticket/x-questions",
        83,
    );
}

#[test]
fn x_questions_defaults_to_false_and_may_be_set_anywhere() {
    let dir = fixture("questions");
    edit(
        &dir,
        "factory.yaml",
        "      x-max-rounds: 3\n",
        "      x-max-rounds: 3\n      x-questions: false\n",
    );
    edit(
        &dir,
        "factory.yaml",
        "      outputs: Acceptance tests",
        "      x-questions: true\n      outputs: Acceptance tests",
    );
    let factory = clean(&dir);
    let asks = |name: &str| factory.blueprint.stage(name).unwrap().questions;
    assert!(!asks("build"));
    assert!(asks("acceptance-tests"));
    assert!(!asks("risk"));
}

#[test]
fn x_review_is_a_boolean() {
    schema_rejects(
        "review-text",
        "      worker: reviewer\n      prompt: { file: stages/review-full.md }\n",
        "      worker: reviewer\n      prompt: { file: stages/review-full.md }\n      x-review: \"yes\"\n",
        "/blueprint/stages/review-full/x-review",
        156,
    );
}

#[test]
fn x_review_defaults_to_false() {
    let dir = fixture("review");
    edit(
        &dir,
        "factory.yaml",
        "      worker: reviewer\n      prompt: { file: stages/review-full.md }\n",
        "      worker: reviewer\n      prompt: { file: stages/review-full.md }\n      x-review: true\n",
    );
    let factory = clean(&dir);
    let reviews = |name: &str| factory.blueprint.stage(name).unwrap().review;
    assert!(reviews("review-full"));
    assert!(!reviews("review-light"));
    assert!(!reviews("build"));
}

#[test]
fn a_gate_answer_is_not_a_check() {
    schema_rejects(
        "answer-in-checks",
        "checks: [{ run: \"./gradlew check\", timeout: 1800 }]",
        "checks: [{ gate: merge, answer: merge }]",
        "/blueprint/stages/verify-build/x-check/checks/0",
        121,
    );
}

#[test]
fn a_gate_answer_x_when_takes_only_gate_and_answer() {
    schema_rejects(
        "answer-extra-key",
        "x-when: { gate: merge, answer: merge } }",
        "x-when: { gate: merge, answer: merge, notes: required } }",
        "/blueprint/stages/merge/to/1/x-when",
        176,
    );
    schema_rejects(
        "answer-missing",
        "x-when: { gate: merge, answer: merge } }",
        "x-when: { gate: merge } }",
        "/blueprint/stages/merge/to/1/x-when",
        176,
    );
}

// --- gates: the cross-file rules ---

/// Every diagnostic as (rule, line, pointer).
fn found(dir: &Path) -> Vec<(Rule, Option<usize>, String)> {
    let loaded = profile::load(dir);
    loaded
        .diagnostics
        .iter()
        .map(|d| (d.rule, d.line, d.path.clone()))
        .collect()
}

#[test]
fn start_has_no_gate_to_follow() {
    let dir = fixture("start-gate");
    edit(
        &dir,
        "factory.yaml",
        "when: \"The run starts from an idea or a request.\" }",
        "when: \"The run starts from an idea or a request.\", x-when: { gate: approve, answer: approved } }",
    );
    assert_eq!(
        found(&dir),
        [(
            Rule::UnknownGate,
            Some(75),
            "/blueprint/start/to/0/x-when/gate".into()
        )]
    );
}

#[test]
fn a_stage_without_gates_cannot_follow_an_answer() {
    let dir = fixture("gateless-answer");
    edit(
        &dir,
        "factory.yaml",
        "          when: \"Otherwise.\"\n",
        "          when: \"Otherwise.\"\n          x-when: { gate: merge, answer: merge }\n",
    );
    assert_eq!(
        found(&dir),
        [(
            Rule::UnknownGate,
            Some(144),
            "/blueprint/stages/qa-run/to/1/x-when/gate".into()
        )]
    );
}

#[test]
fn an_unknown_answer_also_leaves_the_real_one_without_an_edge() {
    let dir = fixture("answer-typo");
    edit(
        &dir,
        "factory.yaml",
        "x-when: { gate: approve, answer: revise } }",
        "x-when: { gate: approve, answer: rework } }",
    );
    assert_eq!(
        found(&dir),
        [
            (
                Rule::GateAnswerWithoutEdge,
                Some(88),
                "/blueprint/stages/ticket/gates/approve/x-answers/1".into()
            ),
            (
                Rule::UnknownGateAnswer,
                Some(90),
                "/blueprint/stages/ticket/to/0/x-when/answer".into()
            ),
        ]
    );
}

#[test]
fn an_unconditional_to_needs_no_edge_per_answer() {
    for to in ["ticket", "end"] {
        let dir = fixture("gate-single-to");
        edit(
            &dir,
            "factory.yaml",
            "      to:\n        - { stage: ticket, when: \"The gate answered 'revise'.\",   x-when: { gate: approve, answer: revise } }\n        - { stage: end,    when: \"The gate answered 'approved'.\", x-when: { gate: approve, answer: approved } }\n",
            &format!("      to: {to}\n"),
        );
        clean(&dir);
    }
}

#[test]
fn a_one_entry_list_is_still_conditional() {
    let dir = fixture("gate-one-edge");
    edit(
        &dir,
        "factory.yaml",
        "        - { stage: ticket, when: \"The gate answered 'revise'.\",   x-when: { gate: approve, answer: revise } }\n",
        "",
    );
    assert_eq!(
        found(&dir),
        [(
            Rule::GateAnswerWithoutEdge,
            Some(88),
            "/blueprint/stages/ticket/gates/approve/x-answers/1".into()
        )]
    );
}

#[test]
fn several_edges_may_follow_one_answer() {
    let dir = fixture("answer-twice");
    edit(
        &dir,
        "factory.yaml",
        "x-when: { gate: merge, answer: merge } }\n",
        "x-when: { gate: merge, answer: merge } }\n        - { stage: review-full, when: \"Merge, but the diff changed.\", x-when: { gate: merge, answer: merge } }\n",
    );
    clean(&dir);
}

#[test]
fn in_a_gated_stage_a_check_alone_does_not_make_an_edge_follow_an_answer() {
    let dir = fixture("gate-check-edge");
    edit(
        &dir,
        "factory.yaml",
        "x-when: { gate: merge, answer: merge } }\n",
        "x-when: { gate: merge, answer: merge } }\n        - { stage: end, when: \"Nothing blocks.\", x-when: { orf: no-open-blocking } }\n",
    );
    assert_eq!(
        found(&dir),
        [(
            Rule::EdgeWithoutGateAnswer,
            Some(177),
            "/blueprint/stages/merge/to/2/x-when".into()
        )]
    );
}

#[test]
fn edges_without_a_gate_need_no_answer() {
    // qa-run has no gate: one edge with a check, one without, as in the example tree.
    let factory = clean(&common::example());
    let Edges::When(edges) = &factory.blueprint.stage("qa-run").unwrap().to else {
        panic!()
    };
    assert!(matches!(edges[0].x_when, Some(When::Check(_))));
    assert!(edges[1].x_when.is_none());
}

#[test]
fn a_second_gate_needs_its_own_edges() {
    let dir = fixture("two-gates");
    edit(
        &dir,
        "factory.yaml",
        MERGE_ANSWERS,
        &format!(
            "{MERGE_ANSWERS}        security:\n          prompt: Check the secrets scan.\n          outputs: \"'cleared' or 'blocked'\"\n          x-answers: [cleared, blocked]\n"
        ),
    );
    assert_eq!(
        found(&dir),
        [
            (
                Rule::GateAnswerWithoutEdge,
                Some(177),
                "/blueprint/stages/merge/gates/security/x-answers/0".into()
            ),
            (
                Rule::GateAnswerWithoutEdge,
                Some(177),
                "/blueprint/stages/merge/gates/security/x-answers/1".into()
            ),
        ]
    );
}

#[test]
fn has_tag_is_its_own_check() {
    let dir = fixture("has-tag");
    edit(
        &dir,
        "factory.yaml",
        "      outputs: A risk tag per hunk and one on the diff, in ORF.\n",
        "      outputs: A risk tag per hunk and one on the diff, in ORF.\n      x-check:\n        checks: [{ orf: { hasTag: risk } }]\n",
    );
    let factory = clean(&dir);
    let check = factory
        .blueprint
        .stage("risk")
        .unwrap()
        .check
        .clone()
        .unwrap();
    assert_eq!(check.checks, [Check::HasTag { id: "risk".into() }]);
    assert_eq!(check.on_fail, "risk");
}

#[test]
fn an_empty_has_tag_is_refused() {
    let dir = fixture("has-tag-empty");
    edit(
        &dir,
        "factory.yaml",
        "checks: [{ run: \"./gradlew check\", timeout: 1800 }]",
        "checks: [{ orf: { hasTag: \"\" } }]",
    );
    let d = single(&dir);
    assert_eq!(d.rule, Rule::FactorySchema, "{d}");
}

#[test]
fn every_hunk_is_its_own_check() {
    let dir = fixture("every-hunk");
    edit(
        &dir,
        "factory.yaml",
        "      outputs: A risk tag per hunk and one on the diff, in ORF.\n",
        "      outputs: A risk tag per hunk and one on the diff, in ORF.\n      x-check:\n        checks: [{ orf: { hasTag: risk } }, { orf: { everyHunk: risk } }]\n",
    );
    let factory = clean(&dir);
    let check = factory
        .blueprint
        .stage("risk")
        .unwrap()
        .check
        .clone()
        .unwrap();
    assert_eq!(
        check.checks,
        [
            Check::HasTag { id: "risk".into() },
            Check::EveryHunk { id: "risk".into() }
        ]
    );
    for refused in ["\"\"", "{ id: risk }"] {
        let dir = fixture("every-hunk-refused");
        edit(
            &dir,
            "factory.yaml",
            "checks: [{ run: \"./gradlew check\", timeout: 1800 }]",
            &format!("checks: [{{ orf: {{ everyHunk: {refused} }} }}]"),
        );
        let d = single(&dir);
        assert_eq!(d.rule, Rule::FactorySchema, "{refused}: {d}");
    }
}

const START_EDGES: &str = "      - { stage: ticket,  when: \"The run starts from an idea or a request.\" }\n      - { stage: prepare, when: \"The run starts from an approved ticket.\" }\n";

#[test]
fn a_ticket_condition_is_a_third_form_of_x_when() {
    let dir = fixture("ticket-when");
    edit(
        &dir,
        "factory.yaml",
        START_EDGES,
        "      - { stage: ticket,  when: \"No ticket key.\", x-when: { ticket: false } }\n      - { stage: prepare, when: \"A ticket key.\",  x-when: { ticket: true } }\n",
    );
    let factory = clean(&dir);
    let Edges::When(start) = &factory.blueprint.start else {
        panic!("start is a list")
    };
    assert_eq!(start[0].x_when, Some(When::Ticket(false)));
    assert_eq!(start[1].x_when, Some(When::Ticket(true)));
}

#[test]
fn a_ticket_condition_must_be_a_boolean() {
    let dir = fixture("ticket-string");
    edit(
        &dir,
        "factory.yaml",
        START_EDGES,
        "      - { stage: ticket,  when: \"No ticket key.\", x-when: { ticket: \"no\" } }\n      - { stage: prepare, when: \"A ticket key.\" }\n",
    );
    let d = single(&dir);
    assert_eq!(d.rule, Rule::FactorySchema, "{d}");
}

#[test]
fn a_ticket_condition_after_a_gate_follows_no_answer() {
    let dir = fixture("ticket-after-gate");
    edit(
        &dir,
        "factory.yaml",
        "x-when: { gate: merge, answer: merge } }\n",
        "x-when: { gate: merge, answer: merge } }\n        - { stage: end, when: \"A ticket run.\", x-when: { ticket: true } }\n",
    );
    assert_eq!(
        found(&dir),
        [(
            Rule::EdgeWithoutGateAnswer,
            Some(177),
            "/blueprint/stages/merge/to/2/x-when".into()
        )]
    );
}
