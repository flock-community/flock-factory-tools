//! `factory validate` end to end: the real binary, its output and its exit codes.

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

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cli-validate-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn the_example_tree_exits_0_with_a_summary() {
    let out = validate(&[&example()]);
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (0, "flock-factory 2.0.0: 11 stages, 9 workers\n", "")
    );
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
