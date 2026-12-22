//! The product's documents in a run (profile §15): what each start is given and where, what a
//! resumed session and the foreman get, and what the record and the result list. Which
//! documents are whose is tested beside the code that works it out.

mod common;

use common::{World, questions};
use runtime::{DocumentText, Handout, ItemKind, Progress};
use serde_json::json;

fn document(name: &str, text: &str) -> DocumentText {
    DocumentText {
        name: name.into(),
        text: text.into(),
    }
}

fn handout() -> Handout {
    Handout {
        documents: vec![
            document("GLOSSARY.md", "# Words\n\nStore: a shop.\n"),
            document("docs/spec.md#rules", "## Rules\n\n```\ncode\n```"),
        ],
        left_out: vec!["docs/adr/0001-long.md".into()],
    }
}

/// The section of `input` from `## <title>` to the run's input.
fn section<'a>(input: &'a str, title: &str) -> &'a str {
    let start = input
        .find(&format!("\n## {title}\n"))
        .unwrap_or_else(|| panic!("no `{title}` in:\n{input}"));
    let rest = &input[start + 1..];
    &rest[..rest.find("\n## Run input\n").unwrap()]
}

const GIVEN: &str = "## From the product: documents

The product's own documents, word for word, as they are in the commit the run started from. You have them here in full: you need not open them.

`GLOSSARY.md`

```
# Words

Store: a shop.
```

`docs/spec.md#rules`

````
## Rules

```
code
```
````

These are for you too, but too long to give here or not text. You have to open them yourself:

- `docs/adr/0001-long.md`
";

#[test]
fn every_round_is_given_the_documents_word_for_word_before_the_runs_input() {
    let w = World::with_documents("documents-rounds", "builder", handout());
    w.deliver(0.1);
    w.commands.then("./gradlew check", false, "BUILD FAILED\n");
    w.drive();
    let build = w.launcher.stage("build");
    assert_eq!(build.len(), 2, "the failed check sends the run back");
    for start in &build {
        assert_eq!(section(&start.input, "From the product: documents"), GIVEN);
    }
    let started = w.of("stage-started");
    let of = |stage: &str| started.iter().find(|e| e["stage"] == stage).unwrap();
    assert_eq!(
        of("build")["documents"],
        json!({
            "given": ["GLOSSARY.md", "docs/spec.md#rules"],
            "left_out": ["docs/adr/0001-long.md"],
        })
    );
    // Nothing for this worker, and the record says so.
    let prepare = &w.launcher.stage("prepare")[0].input;
    assert!(!prepare.contains("From the product"), "{prepare}");
    assert_eq!(
        of("prepare")["documents"],
        json!({ "given": [], "left_out": [] })
    );
}

#[test]
fn what_is_only_left_out_is_not_said_to_be_given() {
    let w = World::with_documents(
        "documents-left-out",
        "builder",
        Handout {
            left_out: vec!["docs/long.md".into()],
            ..Handout::default()
        },
    );
    w.deliver(0.1);
    w.drive();
    assert_eq!(
        section(
            &w.launcher.stage("build")[0].input,
            "From the product: documents"
        ),
        "## From the product: documents\n\nThese are for you too, but too long to give here or not text. You have to open them yourself:\n\n- `docs/long.md`\n"
    );
}

#[test]
fn a_resumed_session_and_the_foreman_are_given_none_again() {
    let w = World::with_documents("documents-resume", "ticket-writer", handout());
    w.launcher.choose("ticket");
    w.launcher.then("ticket", |_| questions(&["Which stores?"]));
    assert_eq!(w.drive(), Progress::Waiting);
    let item = w.only(ItemKind::Question);
    w.answer(&item.id, "Dutch stores.", None);
    assert_eq!(w.drive(), Progress::Waiting);

    let ticket = w.launcher.stage("ticket");
    assert_eq!(ticket.len(), 2);
    assert_eq!(
        section(&ticket[0].input, "From the product: documents"),
        GIVEN
    );
    assert!(ticket[1].resume.is_some());
    assert!(
        !ticket[1].input.contains("GLOSSARY.md"),
        "{}",
        ticket[1].input
    );
    let resumed = &w.of("stage-started")[1];
    assert_eq!(resumed["mode"], "resume");
    assert_eq!(resumed["documents"], json!({ "given": [], "left_out": [] }));
    let choice = &w.launcher.choices()[0].input;
    assert!(!choice.contains("GLOSSARY.md"), "{choice}");
}

fn result_of(w: &World) -> String {
    w.deliver(0.1);
    assert_eq!(w.drive(), Progress::Waiting);
    w.answer_gate("merge", "merge", None);
    assert_eq!(w.drive(), Progress::Done);
    std::fs::read_to_string(w.store.dir().join("result.md")).unwrap()
}

#[test]
fn the_result_lists_the_documents_of_every_start() {
    let result = result_of(&World::with_documents(
        "documents-result",
        "builder",
        handout(),
    ));
    assert!(
        result.ends_with(
            "\n## Documents\n\n- `build`, round 1: `GLOSSARY.md`, `docs/spec.md#rules`; left out: `docs/adr/0001-long.md`\n"
        ),
        "{result}"
    );
    let none = result_of(&World::with_documents(
        "documents-result-none",
        "builder",
        Handout::default(),
    ));
    assert!(none.ends_with("\n## Documents\n\nNone.\n"), "{none}");
}

#[test]
fn a_run_without_x_documents_says_nothing_of_them() {
    let w = World::new("documents-none");
    let result = result_of(&w);
    assert!(!result.contains("## Documents"), "{result}");
    for started in w.of("stage-started") {
        assert!(started.get("documents").is_none(), "{started}");
    }
    let build = &w.launcher.stage("build")[0].input;
    assert!(!build.contains("From the product"), "{build}");
}
