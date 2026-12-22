//! `factory validate` end to end: the real binary, its output and its exit codes.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

fn validate(args: &[&Path]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_factory"))
        .arg("validate")
        .args(args)
        .output()
        .unwrap();
    Output {
        code: output.status.code().expect("exited, not killed"),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../profile/spec/open-factory-profile/examples/flock-factory")
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A path under cargo's temp dir that does not exist yet, removed when dropped.
fn scratch(name: &str) -> common::Scratch {
    let dir = common::Scratch::new("cli-validate", name);
    fs::remove_dir(&dir).unwrap();
    dir
}

#[test]
fn the_example_tree_exits_0_with_a_summary() {
    let out = validate(&[&example()]);
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (
            0,
            "flock-factory 2.0.0: 11 stages, 9 workers\n",
            "note: not run by these tools: 4 automations, 1 runner\n\
             note: builder may never open: diagnosing-bugs, implement, \
             kotlin-backend-jpa-entity-mapping, receiving-code-review, systematic-debugging, tdd, \
             verification-before-completion (not in its x-required-skills)\n\
             note: retro may never open: retro (not in its x-required-skills)\n\
             note: reviewer may never open: code-review (not in its x-required-skills)\n\
             note: ticket-writer may never open: domain-modeling, grill-with-docs, \
             ticket-with-examples, to-tickets (not in its x-required-skills)\n"
        )
    );
}

#[test]
fn a_tree_without_automations_or_runners_has_no_note_on_them() {
    let dir = scratch("nothing-not-run");
    copy_tree(&example(), &dir);
    fs::remove_dir_all(dir.join("automations")).unwrap();
    fs::remove_dir_all(dir.join("runners")).unwrap();
    let file = dir.join("factory.yaml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replacen("  runner: linux-docker\n", "", 1)).unwrap();
    let out = validate(&[&dir]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(!out.stderr.contains("not run by"), "{}", out.stderr);
}

#[test]
fn a_mutated_tree_exits_1_naming_rule_file_and_line() {
    let dir = scratch("mutated");
    copy_tree(&example(), &dir);
    let file = dir.join("factory.yaml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        text.replacen("worker: builder", "worker: build-bot", 1),
    )
    .unwrap();
    let out = validate(&[&dir]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "error[missing-worker] factory.yaml:104 /blueprint/stages/build/worker: \
         worker `build-bot` has no workers/build-bot/worker.md\n"
    );
}

#[test]
fn a_directory_without_factory_yaml_exits_1() {
    let dir = scratch("empty");
    fs::create_dir_all(&dir).unwrap();
    let out = validate(&[&dir]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert!(
        out.stderr
            .starts_with("error[missing-factory-yaml] factory.yaml: "),
        "{}",
        out.stderr
    );
}

#[test]
fn a_missing_directory_or_no_argument_exits_2() {
    let missing = scratch("missing");
    let out = validate(&[&missing]);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert!(out.stderr.contains("missing"), "{}", out.stderr);

    let out = validate(&[]);
    assert_eq!(out.code, 2, "{}", out.stderr);

    let file = example().join("factory.yaml");
    assert_eq!(
        validate(&[&file]).code,
        2,
        "a file is not a factory directory"
    );
}

/// The example tree with its guard folder's `settings.json` replaced: every worker uses it.
fn with_guard_settings(name: &str, settings: &str) -> Output {
    let dir = scratch(name);
    copy_tree(&example(), &dir);
    fs::write(dir.join("hooks/claude-code/guard/settings.json"), settings).unwrap();
    validate(&[&dir])
}

const EVERY_WORKER: &str = "worker builder, foreman, ops, qa, retro, reviewer, risk, ticket-writer, verifier, hooks/claude-code/guard/settings.json";

fn settings_error(out: &Output, problem: &str) {
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        format!("error[claude-code-settings] {EVERY_WORKER}: {problem}\n")
    );
}

#[test]
fn an_ask_rule_exits_1() {
    let out = with_guard_settings("ask", r#"{ "permissions": { "ask": ["Bash(rm:*)"] } }"#);
    settings_error(
        &out,
        "`permissions.ask`: nobody can be asked in a headless run; use allow or deny",
    );
}

#[test]
fn an_unknown_top_level_key_exits_1() {
    let out = with_guard_settings(
        "top-level",
        r#"{ "permissions": { "deny": [] }, "env": { "A": "1" } }"#,
    );
    settings_error(
        &out,
        "`env`: a hook folder's settings may hold only `hooks` and `permissions`",
    );
}

#[test]
fn an_absolute_path_in_a_rule_exits_1() {
    let out = with_guard_settings(
        "absolute",
        r#"{ "permissions": { "deny": ["Edit(/etc/**)"] } }"#,
    );
    settings_error(
        &out,
        "`permissions.deny[0]` `Edit(/etc/**)`: a path pattern must be relative to the workspace root: no leading `/`, `//` or `~`, no `..`",
    );
}

#[test]
fn the_real_flock_factory_tree_exits_0() {
    let tree = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../flock-factory");
    if !tree.join("factory.yaml").exists() {
        eprintln!("note: ../flock-factory not found, skipping");
        return;
    }
    let out = validate(&[&tree]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    assert!(
        out.stderr.lines().all(|l| l.starts_with("note: ")),
        "only notes: {}",
        out.stderr
    );
    assert!(out.stdout.starts_with("flock-factory "), "{}", out.stdout);
}

#[test]
fn a_rule_on_the_files_around_the_blueprint_exits_1() {
    let dir = scratch("runner");
    copy_tree(&example(), &dir);
    fs::remove_file(dir.join("runners/linux-docker.yaml")).unwrap();
    let out = validate(&[&dir]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "error[missing-runner] factory.yaml:26 /workerDefaults/runner: \
         runner `linux-docker` has no runners/linux-docker.yaml\n"
    );
}

#[test]
fn a_bad_add_on_path_exits_1_and_the_route_target_addon_passes() {
    let dir = scratch("addons");
    copy_tree(&example(), &dir);
    let file = dir.join("factory.yaml");
    let text = fs::read_to_string(&file).unwrap();
    let with = |addons: &str| {
        let text = text
            .replacen(
                "x-version: \"2.0.0\"\n",
                &format!("x-version: \"2.0.0\"\n{addons}\n"),
                1,
            )
            .replacen(
                "    agent-misbehaved: worker-prompt\n",
                "    agent-misbehaved: worker-prompt\n    stage-lesson: addon\n",
                1,
            );
        fs::write(&file, text).unwrap();
        validate(&[&dir])
    };
    let out = with("x-addons: { path: factory }");
    assert_eq!(out.code, 0, "{}", out.stderr);
    let out = with("x-addons: { path: ../elsewhere }");
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert!(
        out.stderr
            .starts_with("error[factory-schema] factory.yaml:7 /x-addons/path: "),
        "{}",
        out.stderr
    );
}
