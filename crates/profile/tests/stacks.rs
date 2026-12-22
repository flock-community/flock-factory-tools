//! `x-stacks` (profile §12): the gate a stack owes, as the loader reads and refuses it.

mod common;

use common::{edit, fixture};
use profile::{Checker, Kind, Requirement, Stack};

/// The example factory with `stacks` after `x-version`, from line 7.
fn with_stacks(name: &str, stacks: &str) -> profile::Loaded {
    let dir = fixture(name);
    edit(
        &dir,
        "factory.yaml",
        "x-version: \"2.0.0\"\n",
        &format!("x-version: \"2.0.0\"\n{stacks}"),
    );
    profile::load(&dir)
}

const TWO: &str = "x-stacks:
  kotlin-gradle:
    when: gradlew
    gate:
      - { kind: lint, name: detekt fails the build, run: ./gradlew detekt, timeout: 900 }
      - { kind: architecture-test, name: konsist, run: \"sh $FACTORY_DIR/gate/konsist.sh\" }
  node:
    when: \"**/package.json\"
    gate:
      - { kind: coverage, name: a threshold, run: npm test }
      - { kind: dependencies, name: no known vulnerability, run: npm audit }
";

#[test]
fn stacks_load_in_the_order_written() {
    let loaded = with_stacks("stacks", TWO);
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
    let stacks = loaded.factory.unwrap().stacks.unwrap();
    assert_eq!(
        stacks[0],
        Stack {
            name: "kotlin-gradle".into(),
            when: "gradlew".into(),
            gate: vec![
                Requirement {
                    kind: Kind::Checker(Checker::Lint),
                    name: "detekt fails the build".into(),
                    run: "./gradlew detekt".into(),
                    timeout: Some(900),
                },
                Requirement {
                    kind: Kind::Checker(Checker::ArchitectureTest),
                    name: "konsist".into(),
                    run: "sh $FACTORY_DIR/gate/konsist.sh".into(),
                    timeout: None,
                },
            ],
        }
    );
    assert_eq!(stacks[1].name, "node");
    assert_eq!(
        stacks[0].not_required(),
        [
            Kind::Checker(Checker::StaticAnalysis),
            Kind::Checker(Checker::Coverage),
            Kind::Dependencies
        ]
    );
    assert_eq!(
        stacks[1].not_required(),
        [
            Kind::Checker(Checker::Lint),
            Kind::Checker(Checker::StaticAnalysis),
            Kind::Checker(Checker::ArchitectureTest),
        ]
    );
}

#[test]
fn a_factory_without_x_stacks_has_none() {
    let loaded = profile::load(&fixture("no-stacks"));
    assert_eq!(loaded.factory.unwrap().stacks, None);
}

/// What the schema says: each mutation is one `factory-schema` error at `pointer`.
#[test]
fn the_schema_refuses_a_gate_it_cannot_run() {
    let stack = |when: &str, gate: &str| {
        format!("x-stacks:\n  shell:\n    when: {when}\n    gate: {gate}\n")
    };
    let lint = "[{ kind: lint, name: shellcheck, run: shellcheck }]";
    for (what, stacks, pointer) in [
        (
            "an unknown kind",
            stack(
                "\"*.sh\"",
                "[{ kind: style, name: shellcheck, run: shellcheck }]",
            ),
            "/x-stacks/shell/gate/0/kind",
        ),
        (
            "an empty gate",
            stack("\"*.sh\"", "[]"),
            "/x-stacks/shell/gate",
        ),
        (
            "an empty run",
            stack("\"*.sh\"", "[{ kind: lint, name: shellcheck, run: \"\" }]"),
            "/x-stacks/shell/gate/0/run",
        ),
        (
            "no run",
            stack("\"*.sh\"", "[{ kind: lint, name: shellcheck }]"),
            "/x-stacks/shell/gate/0",
        ),
        (
            "a timeout of 0",
            stack(
                "\"*.sh\"",
                "[{ kind: lint, name: shellcheck, run: shellcheck, timeout: 0 }]",
            ),
            "/x-stacks/shell/gate/0/timeout",
        ),
        ("an empty when", stack("\"\"", lint), "/x-stacks/shell/when"),
        (
            "an absolute when",
            stack("/src/x.sh", lint),
            "/x-stacks/shell/when",
        ),
        (
            "a when from home",
            stack("\"~/x.sh\"", lint),
            "/x-stacks/shell/when",
        ),
        (
            "a when with ..",
            stack("a/../x.sh", lint),
            "/x-stacks/shell/when",
        ),
        (
            "a when on a folder",
            stack("src/", lint),
            "/x-stacks/shell/when",
        ),
        (
            "a when with //",
            stack("src//x.sh", lint),
            "/x-stacks/shell/when",
        ),
        ("no stack", "x-stacks: {}\n".to_string(), "/x-stacks"),
        (
            "a name that is not a slug",
            format!("x-stacks:\n  Shell Scripts:\n    when: \"*.sh\"\n    gate: {lint}\n"),
            "/x-stacks/Shell Scripts",
        ),
    ] {
        let loaded = with_stacks("stacks-schema", &stacks);
        let errors: Vec<String> = loaded.diagnostics.iter().map(ToString::to_string).collect();
        assert_eq!(errors.len(), 1, "{what}: {errors:#?}");
        assert!(
            errors[0].starts_with("error[factory-schema] factory.yaml:"),
            "{what}: {errors:#?}"
        );
        assert!(
            errors[0].contains(&format!(" {pointer}: ")),
            "{what}: {errors:#?}"
        );
    }
}

#[test]
fn a_name_may_repeat_in_two_stacks() {
    let loaded = with_stacks(
        "stacks-two-names",
        "x-stacks:
  a:
    when: a
    gate: [{ kind: lint, name: same, run: \"true\" }]
  b:
    when: b
    gate: [{ kind: lint, name: same, run: \"true\" }]
",
    );
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
}
