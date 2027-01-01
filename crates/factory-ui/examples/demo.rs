//! Writes made-up products in every state into a folder, to see the page with something in it:
//! `cargo run -p factory-ui --example demo -- <new folder> [<factory folder>...]`.
//!
//! It stays on until Ctrl-C, since it is also who "works" there: without it the runs stand still.

#[path = "../tests/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};

use common::{Shop, example_factory, ticket};
use runtime::{End, QueueFile, Ticket};
use serde_json::json;

const PULL: &str = "https://github.com/example/webshop/pull";

fn main() {
    let mut args = std::env::args().skip(1).map(PathBuf::from);
    let Some(dir) = args.next() else {
        eprintln!("usage: demo <new folder> [<factory folder>...]");
        std::process::exit(2);
    };
    if dir.exists() {
        eprintln!("{} is there already; name a new folder", dir.display());
        std::process::exit(2);
    }
    let factories: Vec<PathBuf> = args.collect();
    let first = factories.first().cloned().unwrap_or_else(example_factory);
    let webshop = webshop(&dir.join("webshop"), &first);
    if let Some(second) = factories.get(1) {
        billing(&dir.join("billing"), second);
    }
    waiting(&dir.join("loyalty"));
    let _held = QueueFile::of(&webshop.repo).take().unwrap();
    println!(
        "made-up products in {}; Ctrl-C ends their work",
        dir.display()
    );
    loop {
        std::thread::park();
    }
}

fn add(shop: &Shop, key: &str, title: &str, after: &[&str], run: Option<&str>, end: Option<End>) {
    shop.add(Ticket {
        run: run.map(str::to_string),
        end,
        ..ticket(key, title, after)
    });
}

fn webshop(repo: &Path, factory: &Path) -> Shop {
    let shop = Shop::new(repo);
    let merged = Some(End::Merged);
    add(&shop, "WS-1", "A price per store", &[], None, merged);
    add(
        &shop,
        "WS-2",
        "The price list is read from a file",
        &["WS-1"],
        None,
        merged,
    );
    add(
        &shop,
        "WS-3",
        "A price has a currency",
        &["WS-2"],
        None,
        merged,
    );
    add(
        &shop,
        "WS-4",
        "A price is rounded per line, not per receipt",
        &["WS-3"],
        Some("20261230-010000"),
        None,
    );
    add(
        &shop,
        "WS-5",
        "Discounts are taken off before tax",
        &["WS-3"],
        Some("20261230-030000"),
        None,
    );
    add(
        &shop,
        "WS-6",
        "Prices are imported every night",
        &["WS-3"],
        Some("20261230-020000"),
        None,
    );
    shop.add(Ticket {
        refines: true,
        run: Some("20261230-040000".to_string()),
        ..ticket("idea-1", "Customers can save points", &[])
    });
    add(
        &shop,
        "WS-7",
        "A receipt shows the discount on each line",
        &["WS-5"],
        None,
        None,
    );
    add(
        &shop,
        "WS-8",
        "A returned article gives its discount back",
        &["WS-7"],
        None,
        None,
    );
    whole(&shop, factory);
    failed(&shop, factory);
    in_rework(&shop, factory);
    asks(&shop, factory);
    shop
}

const CHECK: &str = "run: ./gradlew check";
const OPEN: &str = "orf: no-open-blocking";

/// All the way, with the full review and one finding fixed.
fn whole(shop: &Shop, factory: &Path) {
    let input = "# WS-4. A price is rounded per line, not per receipt\n\n**Goal:** the total of a receipt is the sum of what its lines show.\n\n**Examples**\n1. Given two lines of 1.005, when printed, then the total is 2.02.";
    let mut run = shop.run("20261230-010000", factory, Some("WS-4"), input, 400);
    run.goes(None, 0, &["prepare"])
        .works(
            "prepare",
            "foreman",
            1,
            1.5,
            0.12,
            "Rounds each line half up and adds the rounded lines.",
        )
        .goes(Some("prepare"), 1, &["build", "acceptance-tests"])
        .starts("build", "builder", 1)
        .works(
            "acceptance-tests",
            "qa",
            1,
            8.0,
            0.74,
            "Four tests, one per example.",
        )
        .later(9.0)
        .exits(
            "build",
            1,
            17.0,
            3.10,
            json!({ "status": "done", "summary": "`Receipt.total` adds the rounded lines." }),
        )
        .goes(Some("build"), 1, &["verify-build"])
        .goes(Some("acceptance-tests"), 1, &["verify-build"])
        .works(
            "verify-build",
            "foreman",
            1,
            1.0,
            0.06,
            "The code and four acceptance tests are in.",
        )
        .later(4.0)
        .checks("verify-build", 1, &[(CHECK, true, "")])
        .goes(Some("verify-build"), 1, &["qa-run"])
        .works(
            "qa-run",
            "qa",
            1,
            6.0,
            0.55,
            "Tried every example through the till. All as written.",
        )
        .checks("qa-run", 1, &[("orf: no-own-open-blocking", true, "")])
        .goes(Some("qa-run"), 1, &["risk"])
        .works(
            "risk",
            "risk",
            1,
            2.0,
            0.21,
            "0.45: it changes every total.",
        )
        .checks("risk", 1, &[("orf: every-hunk risk", true, "")])
        .goes(Some("risk"), 1, &["review-full"])
        .works(
            "review-full",
            "reviewer",
            1,
            9.0,
            1.30,
            "One blocking finding: a refund is still rounded per receipt.",
        )
        .goes(Some("review-full"), 1, &["verify-findings"])
        .works(
            "verify-findings",
            "verifier",
            1,
            5.0,
            0.62,
            "The finding is real: a test shows it.",
        )
        .sent_back(
            "verify-findings",
            1,
            "build",
            OPEN,
            "Refund.kt:41 a refund rounds the whole receipt",
        )
        .works(
            "build",
            "builder",
            2,
            7.0,
            1.15,
            "A refund rounds per line too, with a test.",
        )
        .goes(Some("build"), 2, &["verify-build"])
        .works(
            "verify-build",
            "foreman",
            2,
            1.0,
            0.06,
            "The refund follows the same rule.",
        )
        .later(4.0)
        .checks("verify-build", 2, &[(CHECK, true, "")])
        .goes(Some("verify-build"), 2, &["qa-run"])
        .works("qa-run", "qa", 2, 3.0, 0.30, "Refunds are right too.")
        .checks("qa-run", 2, &[("orf: no-own-open-blocking", true, "")])
        .goes(Some("qa-run"), 2, &["risk"])
        .works("risk", "risk", 2, 2.0, 0.20, "0.45, as before.")
        .checks("risk", 2, &[("orf: every-hunk risk", true, "")])
        .goes(Some("risk"), 2, &["review-full"])
        .works(
            "review-full",
            "reviewer",
            2,
            4.0,
            0.60,
            "The finding is fixed. Nothing new.",
        )
        .goes(Some("review-full"), 2, &["retro"])
        .works(
            "retro",
            "retro",
            1,
            1.0,
            0.09,
            "A test could have caught it.",
        )
        .goes(Some("retro"), 1, &["handover"])
        .works(
            "handover",
            "foreman",
            1,
            1.0,
            0.08,
            "A receipt's total is now the sum of its lines. Read `Receipt.kt` first.",
        )
        .goes(Some("handover"), 1, &["end"])
        .done(&format!("{PULL}/41"));
}

fn failed(shop: &Shop, factory: &Path) {
    let input = "# WS-6. Prices are imported every night\n\n**Examples**\n1. Given a new list at 02:00, when the import has run, then the till has its prices.";
    let mut run = shop.run("20261230-020000", factory, Some("WS-6"), input, 260);
    run.goes(None, 0, &["prepare"])
        .works("prepare", "foreman", 1, 1.0, 0.10, "An import that runs at night.")
        .goes(Some("prepare"), 1, &["build", "acceptance-tests"])
        .starts("build", "builder", 1)
        .works("acceptance-tests", "qa", 1, 7.0, 0.61, "Three tests.")
        .later(53.0)
        .exits("build", 1, 60.0, 9.80, json!({ "status": "failed", "reason": "it ran longer than 3600 seconds and was stopped" }))
        .event(json!({ "type": "run-failed", "reason": "build ran past the time limit: the ticket is too big for one run", "outgrown": "build" }));
}

/// Came back once, and builds again.
fn in_rework(shop: &Shop, factory: &Path) {
    let input = "# WS-5. Discounts are taken off before tax\n\n**Goal:** tax is only paid on what the customer pays.\n\n**Examples**\n1. Given 10.00 with 10% off and 21% tax, when paid, then the tax is 1.89.";
    let output = "> Task :core:test FAILED\n\nDiscountTest > a discount of half a cent rounds down FAILED\n    expected: 9.99\n     but was: 10.00\n        at DiscountTest.kt:58\n\n214 tests completed, 1 failed";
    let mut run = shop.run("20261230-030000", factory, Some("WS-5"), input, 42);
    run.goes(None, 0, &["prepare"])
        .works(
            "prepare",
            "foreman",
            1,
            1.0,
            0.11,
            "Takes the discount off each line and then counts the tax.",
        )
        .goes(Some("prepare"), 1, &["build", "acceptance-tests"])
        .starts("build", "builder", 1)
        .works(
            "acceptance-tests",
            "qa",
            1,
            6.0,
            0.58,
            "Five tests, one per example.",
        )
        .later(12.0)
        .exits(
            "build",
            1,
            18.0,
            3.42,
            json!({ "status": "done", "summary": "Discounts come before tax, in `PriceService`." }),
        )
        .goes(Some("build"), 1, &["verify-build"])
        .goes(Some("acceptance-tests"), 1, &["verify-build"])
        .works(
            "verify-build",
            "foreman",
            1,
            1.0,
            0.06,
            "Both sides are in.",
        )
        .later(4.0)
        .sent_back("verify-build", 1, "prepare", CHECK, output)
        .works(
            "prepare",
            "foreman",
            2,
            1.0,
            0.09,
            "The failing test is right: half a cent rounds down. The code is the side to change.",
        )
        .goes(Some("prepare"), 2, &["build", "acceptance-tests"])
        .starts("build", "builder", 2)
        .starts("acceptance-tests", "qa", 2)
        .driven();
}

fn asks(shop: &Shop, factory: &Path) {
    let mut run = shop.run(
        "20261230-040000",
        factory,
        None,
        "Customers can save points",
        50,
    );
    run.goes(None, 0, &["ticket"])
        .works("ticket", "ticket-writer", 1, 11.0, 1.44, "Three tickets: earning points, seeing them, spending them.")
        .checks("ticket", 1, &[("tickets: sized", true, "")])
        .asks(json!({
            "id": "20261230-040000.1", "kind": "gate", "stage": "ticket", "round": 1, "launch": 1, "gate": "approve",
            "prompt": "Read the tickets in docs/tickets and the proposed ADRs in docs/adr, on the run's branch. Approve, or answer 'revise' with what is wrong or missing.",
            "answers": ["approved", "revise"],
            "evidence": "WS-9 Points are earned per whole euro\nWS-10 A customer sees their points\nWS-11 Points pay for a part of a receipt",
        }));
}

/// Two stages at the same time, of which one has ended; nobody works through the queue.
fn billing(repo: &Path, factory: &Path) {
    let shop = Shop::new(repo);
    add(
        &shop,
        "BL-1",
        "An invoice has a number without gaps",
        &[],
        None,
        Some(End::Merged),
    );
    add(
        &shop,
        "BL-2",
        "An invoice is sent once",
        &["BL-1"],
        Some("20261230-050000"),
        None,
    );
    add(
        &shop,
        "BL-3",
        "A reminder after fourteen days",
        &["BL-2"],
        None,
        None,
    );
    let input = "# BL-2. An invoice is sent once\n\n**Examples**\n1. Given a sent invoice, when it is sent again, then nothing goes out.";
    let mut run = shop.run("20261230-050000", factory, Some("BL-2"), input, 35);
    run.goes(None, 0, &["build"])
        .works(
            "build",
            "builder",
            1,
            16.0,
            2.85,
            "A sent invoice is marked before it goes out.",
        )
        .later(3.0)
        .checks(
            "build",
            1,
            &[
                ("run: cargo fmt --all --check", true, ""),
                (
                    "run: cargo clippy --workspace --all-targets --locked -- -D warnings",
                    true,
                    "",
                ),
                (
                    "run: cargo test --workspace --locked --no-fail-fast",
                    true,
                    "",
                ),
            ],
        )
        .goes(Some("build"), 1, &["qa-run", "review"])
        .starts("qa-run", "qa", 1)
        .starts("review", "reviewer", 1)
        .driven();
}

fn waiting(repo: &Path) {
    let shop = Shop::new(repo);
    add(
        &shop,
        "LY-1",
        "A card has one owner",
        &[],
        Some("20261201-090000"),
        Some(End::Merged),
    );
    add(
        &shop,
        "LY-2",
        "A lost card is blocked",
        &["LY-1"],
        None,
        None,
    );
    add(
        &shop,
        "LY-3",
        "A new card keeps the points",
        &["LY-2"],
        None,
        None,
    );
}
