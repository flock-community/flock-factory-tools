//! The `orf` binary itself; `factory orf` is tested against the same output in crates/cli.

use std::fs;
use std::path::Path;
use std::process::Command;

fn orf(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_orf"))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn example(file: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../orf/spec/open-review-format/examples")
        .join(file)
        .to_str()
        .unwrap()
        .to_string()
}

#[test]
fn orf_gives_the_same_output_as_factory_orf() {
    let (code, stdout, stderr) = orf(&["check", &example("full.review.jsonl"), "no-open-blocking"]);
    assert_eq!(
        (code, stdout.as_str(), stderr.as_str()),
        (
            1,
            "",
            "no-open-blocking: thread c4 is blocking and open\n\
             no-open-blocking: thread c5 is blocking and open\n"
        )
    );
}

#[test]
fn orf_view_prints_the_example_view() {
    let (code, stdout, stderr) = orf(&["view", &example("rework.review.jsonl")]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        fs::read_to_string(example("rework.review.json")).unwrap()
    );
    assert_eq!(stderr.lines().count(), 2, "{stderr}");
}

#[test]
fn orf_usage_errors_exit_2() {
    assert_eq!(orf(&[]).0, 2);
    assert_eq!(
        orf(&[
            "check",
            &example("full.review.jsonl"),
            "tag-below",
            "risk",
            "2"
        ])
        .0,
        2
    );
}
