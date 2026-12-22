//! `x-tickets` and the check `{ tickets: sized }` (profile §16), as the loader reads and refuses
//! them.

mod common;

use common::{edit, fixture};
use profile::{Check, Loaded, Rule, Tickets};

const TICKETS: &str = "x-tickets: { files: \"docs/tickets/*.md\", maxExamples: 10 }\n";

/// The example factory with `keys` after `x-version`, from line 7, and the check in every place
/// that takes one: the `ticket` stage's own, `risk`'s `require`, and the edge from `start`.
fn with(name: &str, keys: &str) -> Loaded {
    let dir = fixture(name);
    for (from, to) in [
        (
            "x-version: \"2.0.0\"\n",
            format!("x-version: \"2.0.0\"\n{keys}"),
        ),
        (
            "      x-questions: true\n",
            "      x-questions: true\n      x-check: { checks: [{ run: \"true\" }, { tickets: sized }] }\n".into(),
        ),
        (
            "      prompt: { file: stages/risk.md }\n",
            "      prompt: { file: stages/risk.md }\n      x-analyse: { analysers: [none], require: { checks: [{ tickets: sized }] } }\n".into(),
        ),
        (
            "when: \"The run starts from an approved ticket.\" }\n",
            "when: \"The run starts from an approved ticket.\", x-when: { tickets: sized } }\n".into(),
        ),
    ] {
        edit(&dir, "factory.yaml", from, &to);
    }
    profile::load(&dir)
}

const ANALYSER: &str = "x-analysers: [{ id: none, run: \"true\", tags: [risk] }]\n";

#[test]
fn the_size_of_a_ticket_and_its_check_load() {
    let loaded = with("tickets", &format!("{TICKETS}{ANALYSER}"));
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
    let factory = loaded.factory.unwrap();
    assert_eq!(
        factory.tickets,
        Some(Tickets {
            files: "docs/tickets/*.md".into(),
            max_examples: 10,
        })
    );
    let ticket = factory.blueprint.stage("ticket").unwrap();
    assert_eq!(
        ticket.check.as_ref().unwrap().checks[1],
        Check::TicketsSized
    );
}

#[test]
fn a_factory_without_the_key_has_no_limit() {
    let loaded = profile::load(&fixture("tickets-none"));
    assert_eq!(loaded.factory.unwrap().tickets, None);
}

#[test]
fn the_check_without_the_key_is_an_error_wherever_it_stands() {
    let loaded = with("tickets-missing", ANALYSER);
    let mut found: Vec<_> = loaded
        .diagnostics
        .iter()
        .map(|d| (d.rule, d.path.as_str()))
        .collect();
    found.sort_by_key(|(_, path)| *path);
    assert_eq!(
        found,
        [
            "/blueprint/stages/risk/x-analyse/require/checks/0",
            "/blueprint/stages/ticket/x-check/checks/1",
            "/blueprint/start/to/1/x-when",
        ]
        .map(|path| (Rule::MissingXTickets, path)),
        "{:?}",
        loaded.diagnostics
    );
}

#[test]
fn a_limit_below_one_and_a_path_outside_the_product_are_refused() {
    for (name, keys) in [
        (
            "tickets-zero",
            "x-tickets: { files: \"docs/*.md\", maxExamples: 0 }\n",
        ),
        (
            "tickets-outside",
            "x-tickets: { files: \"../docs/*.md\", maxExamples: 10 }\n",
        ),
    ] {
        let loaded = with(name, &format!("{keys}{ANALYSER}"));
        assert_eq!(loaded.diagnostics[0].rule, Rule::FactorySchema, "{name}");
        assert!(loaded.factory.is_none(), "{name}");
    }
}
