//! `{ tickets: sized }` on a stage with a gate (profile §16): nobody is asked to approve a ticket
//! that is too big, and the next start is told what is wrong. How examples are counted is tested
//! beside the code that counts them, and which files are read with git in the command line's tests.

mod common;

use common::{World, done, fixture};
use profile::{Check, StageCheck, Tickets};
use runtime::{ItemKind, Progress};
use serde_json::json;

/// The fixture with the check on its `ticket` stage and at most two examples.
fn sized(name: &str) -> World {
    let mut factory = fixture();
    factory.tickets = Some(Tickets {
        files: "docs/tickets/*.md".into(),
        max_examples: 2,
    });
    let stages = &mut factory.blueprint.stages;
    let ticket = stages.iter_mut().find(|s| s.name == "ticket").unwrap();
    ticket.check = Some(StageCheck {
        checks: vec![Check::TicketsSized],
        on_fail: "ticket".into(),
    });
    let w = World::with(name, factory, None);
    w.launcher.choose("ticket");
    w
}

/// A diff that adds every one of `added` and deletes `docs/tickets/OLD.md`.
fn diff(added: &[&str]) -> String {
    let mut text = String::from(
        "diff --git a/docs/tickets/OLD.md b/docs/tickets/OLD.md\ndeleted file mode 100644\n--- a/docs/tickets/OLD.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n",
    );
    for path in added {
        text.push_str(&format!(
            "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+new\n"
        ));
    }
    text
}

fn ticket(examples: usize) -> String {
    format!(
        "# A ticket\n\n**Examples**\n{}",
        "- One.\n".repeat(examples)
    )
}

#[test]
fn the_gate_opens_only_once_every_ticket_has_the_size() {
    let w = sized("tickets-gate");
    let workspace = w.workspace.clone();
    w.launcher.then("ticket", move |_| {
        workspace.set_diff(&diff(&["README.md"]));
        workspace.set_file("README.md", "Not a ticket.");
        done("no ticket written")
    });
    let workspace = w.workspace.clone();
    w.launcher.then("ticket", move |_| {
        let paths = [
            "README.md",
            "docs/tickets/A.md",
            "docs/tickets/B.md",
            "docs/tickets/C.md",
            // Not in the worktree: a link to nowhere.
            "docs/tickets/D.md",
        ];
        workspace.set_diff(&diff(&paths));
        for (path, examples) in paths[1..].iter().zip([3, 2, 0]) {
            workspace.set_file(path, &ticket(examples));
        }
        done("three tickets")
    });
    let workspace = w.workspace.clone();
    w.launcher.then("ticket", move |_| {
        workspace.set_file("docs/tickets/A.md", &ticket(2));
        workspace.set_file("docs/tickets/C.md", &ticket(1));
        workspace.set_file("docs/tickets/D.md", &ticket(1));
        done("split")
    });

    assert_eq!(w.drive(), Progress::Waiting);
    let gate = w.only(ItemKind::Gate);
    assert_eq!(gate.stage.as_deref(), Some("ticket"));

    let none = "the run added or changed no file `docs/tickets/*.md`: write the ticket there";
    let sizes = "docs/tickets/A.md: 3 examples, at most 2: split it\n\
                 docs/tickets/C.md: 0 examples, at least 1 and at most 2: write each as an item of a list under `**Examples**`\n\
                 docs/tickets/D.md: 0 examples, at least 1 and at most 2: write each as an item of a list under `**Examples**`";
    let checked = w.of("checks-evaluated");
    let results: Vec<_> = checked
        .iter()
        .map(|event| {
            let result = &event["results"][0];
            assert_eq!(result["check"], "tickets: sized");
            (result["passed"].clone(), result["detail"].clone())
        })
        .collect();
    assert_eq!(
        results,
        [
            (json!(false), json!(none)),
            (json!(false), json!(sizes)),
            (json!(true), json!("")),
        ]
    );
    // The gate came after the check that passed, and only that one.
    let types = w.types();
    let opened: Vec<usize> = (0..types.len())
        .filter(|i| types[*i] == "item-opened")
        .collect();
    let last = types.iter().rposition(|t| t == "checks-evaluated").unwrap();
    assert_eq!(opened.len(), 1);
    assert!(opened[0] > last, "{types:?}");

    let starts = w.launcher.stage("ticket");
    assert_eq!(starts.len(), 3);
    // Told before the first start, not by failing it.
    let limit = "- `tickets: sized`: every ticket you add or change has 1 to 2 examples\n";
    assert!(starts[0].input.contains(limit), "{}", starts[0].input);
    for (start, why) in starts[1..].iter().zip([none, sizes]) {
        assert!(start.input.contains(why), "{}", start.input);
    }
}
