//! What the pages get for products as `factory` leaves them.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use common::{MINUTE, Shop, example_factory, ticket};
use factory_ui::{Board, Roots, http};
use runtime::{End, Ticket};
use serde_json::{Value, json};

const PORT: u16 = 4177;

/// An empty directory of a test's own. Outside this repository: in `target` the products beside
/// this repository would be found, not the test's.
fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("factory-ui-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn board(here: &Path) -> Mutex<Board> {
    Mutex::new(Board::new(Roots::new(here, &[]).unwrap()))
}

fn ask(board: &Mutex<Board>, method: &str, path: &str, headers: &str) -> (u16, String, String) {
    let head = format!("{method} {path} HTTP/1.1\r\n{headers}\r\n");
    let answer = String::from_utf8(http::respond(&head, PORT, board)).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_string(), body.to_string())
}

fn get(board: &Mutex<Board>, path: &str) -> Value {
    let (status, _, body) = ask(board, "GET", path, "Host: 127.0.0.1:4177\r\n");
    assert_eq!(status, 200, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

fn status(board: &Mutex<Board>, method: &str, path: &str, headers: &str) -> u16 {
    ask(board, method, path, headers).0
}

/// A run that came back once and builds again.
fn in_rework(shop: &Shop) {
    let check = "run: ./gradlew check";
    let input = "# SR-2. Discounts on a price";
    let mut run = shop.run(
        "20261230-080000",
        &example_factory(),
        Some("SR-2"),
        input,
        60,
    );
    run.goes(None, 0, &["prepare"])
        .works("prepare", "foreman", 1, 2.0, 0.10, "Builds the discount.")
        .goes(Some("prepare"), 1, &["build", "acceptance-tests"])
        .starts("build", "builder", 1)
        .works("acceptance-tests", "qa", 1, 5.0, 0.40, "Three tests.")
        .exits(
            "build",
            1,
            5.0,
            1.25,
            json!({ "status": "done", "summary": "<b>Discounts</b> ghp_abcdefghijklmnopqrstuvwx" }),
        )
        .goes(Some("build"), 1, &["verify-build"])
        .goes(Some("acceptance-tests"), 1, &["verify-build"])
        .works(
            "verify-build",
            "foreman",
            1,
            1.0,
            0.05,
            "Both sides are in.",
        )
        .sent_back(
            "verify-build",
            1,
            "build",
            check,
            "DiscountTest > half FAILED",
        )
        .starts("build", "builder", 2)
        .driven();
    shop.with("SR-2", |ticket| {
        ticket.run = Some("20261230-080000".to_string())
    });
}

fn shops(name: &str) -> PathBuf {
    let dir = temp(name);
    let shop = Shop::new(&dir.join("shop"));
    shop.add(ticket("SR-1", "A price per store", &[]));
    shop.with("SR-1", |ticket| ticket.end = Some(End::Merged));
    shop.add(ticket("SR-2", "Discounts on a price", &["SR-1"]));
    shop.add(ticket("SR-3", "Prices in euros", &["SR-2"]));
    in_rework(&shop);
    dir
}

#[test]
fn products_are_found_beside_the_one_you_are_in_and_named_ones_are_the_only_ones() {
    let dir = temp("discover");
    for name in ["shop", "till", "notes"] {
        fs::create_dir_all(dir.join(name)).unwrap();
    }
    for name in ["shop", "till"] {
        fs::create_dir_all(dir.join(name).join(".factory")).unwrap();
        let made = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.join(name))
            .status();
        assert!(made.unwrap().success());
    }
    let names = |roots: Roots| {
        roots
            .products()
            .into_iter()
            .map(|p| p.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(Roots::new(&dir.join("shop"), &[]).unwrap()),
        ["shop", "till"]
    );
    assert_eq!(
        names(Roots::new(&dir.join("till"), &["../shop".into()]).unwrap()),
        ["shop"]
    );
    // Also one where no factory has worked yet: a person asked for it.
    assert_eq!(
        names(Roots::new(&dir, &["notes".into(), "till".into()]).unwrap()).len(),
        2
    );
    assert!(Roots::new(&dir, &["nowhere".into()]).is_err());
}

#[test]
fn a_queue_without_runs_has_a_whole_page() {
    let dir = temp("queue");
    let shop = Shop::new(&dir.join("shop"));
    shop.add(ticket("SR-1", "A price per store", &[]));
    // Merged on another machine: its run is not here.
    shop.with("SR-1", |ticket| {
        ticket.run = Some("20261201-080000".to_string());
        ticket.end = Some(End::Merged);
    });
    shop.add(ticket("SR-2", "Discounts", &["SR-1"]));
    shop.add(ticket("SR-3", "Euros", &["SR-2"]));
    let board = board(&dir);
    let card = &get(&board, "/api/overview")["products"][0];
    assert_eq!(
        card["counts"],
        json!({ "merged": 1, "next": 1, "waits": 1 })
    );
    assert_eq!(
        (&card["worked"], &card["runs"], &card["costUsd"]),
        (&json!(false), &json!(0), &Value::Null)
    );
    let page = get(&board, "/api/products/shop");
    assert_eq!(page["tickets"][2]["waitsFor"], json!(["SR-2"]));
    assert_eq!(page["tickets"][2]["title"], "Euros");
    assert_eq!(page["history"], json!([]));
}

#[test]
fn a_run_shows_where_it_is_and_what_sent_it_back() {
    let dir = shops("run");
    let board = board(&dir);
    let card = &get(&board, "/api/overview")["products"][0];
    assert_eq!(
        card["now"][0]["stages"],
        json!([{ "name": "build", "round": 2 }])
    );
    assert_eq!(card["counts"]["building"], 1);

    let page = get(&board, "/api/products/shop/runs/20261230-080000");
    assert_eq!(
        (&page["state"], &page["trouble"]),
        (&json!("running"), &Value::Null)
    );
    assert_eq!(page["tracks"].as_array().unwrap().len(), 1);
    let stage = |name: &str| {
        let mut stages = page["stages"].as_array().unwrap().iter();
        stages.find(|stage| stage["name"] == name).unwrap()
    };
    let build = &stage("build")["live"];
    assert_eq!(
        (&build["mark"], &build["round"]),
        (&json!("running"), &json!(2))
    );
    assert_eq!(build["spent"], 5 * MINUTE);
    assert!(build["since"].as_u64().unwrap() > 0);
    assert_eq!(build["rounds"][1]["because"][0]["stage"], "verify-build");
    let verify = &stage("verify-build")["live"];
    assert_eq!(verify["mark"], "failed");
    let round = &verify["rounds"][0];
    assert_eq!(
        (&round["sentTo"], &round["checks"][0]["passed"]),
        (&json!("build"), &json!(false))
    );
    assert_eq!(round["checks"][0]["says"], "`./gradlew check` succeeds");
    assert!(
        round["checks"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("DiscountTest")
    );
    assert_eq!(stage("risk")["live"]["mark"], "waiting");
    assert!(
        page["followed"]
            .as_array()
            .unwrap()
            .contains(&json!(["build", "verify-build"]))
    );
}

#[test]
fn why_work_came_back_is_told_one_stage_on_and_no_further() {
    let dir = temp("because");
    let shop = Shop::new(&dir.join("shop"));
    let input = "# SR-9. Prices";
    shop.run(
        "20261230-070000",
        &example_factory(),
        Some("SR-9"),
        input,
        60,
    )
    .works("prepare", "foreman", 1, 1.0, 0.1, "Prices.")
    .sent_back(
        "verify-build",
        1,
        "prepare",
        "run: ./gradlew check",
        "FAILED",
    )
    .works("prepare", "foreman", 2, 1.0, 0.1, "The code is wrong.")
    .goes(Some("prepare"), 2, &["build"])
    .works("build", "builder", 1, 1.0, 0.1, "Fixed.")
    .goes(Some("build"), 1, &["verify-build"])
    .works("verify-build", "foreman", 2, 1.0, 0.1, "In.");
    let page = get(&board(&dir), "/api/products/shop/runs/20261230-070000");
    let because = |name: &str| {
        let stages = page["stages"].as_array().unwrap();
        let stage = stages.iter().find(|stage| stage["name"] == name).unwrap();
        stage["live"]["rounds"].as_array().unwrap().last().unwrap()["because"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(
        (
            because("prepare"),
            because("build"),
            because("verify-build")
        ),
        (1, 1, 0)
    );
}

#[test]
fn a_run_that_failed_never_reached_the_rest_and_one_that_is_done_went_another_way() {
    let dir = temp("rest");
    let shop = Shop::new(&dir.join("shop"));
    let ends = [
        (
            "20261230-070000",
            json!({ "type": "run-failed", "reason": "It broke." }),
            "waiting",
        ),
        ("20261230-060000", json!({ "type": "run-done" }), "off"),
    ];
    for (id, end, _) in &ends {
        shop.run(id, &example_factory(), Some("SR-9"), "# SR-9. Prices", 60)
            .works("prepare", "foreman", 1, 1.0, 0.1, "Prices.")
            .event(end.clone());
    }
    let board = board(&dir);
    for (id, _, mark) in ends {
        let page = get(&board, &format!("/api/products/shop/runs/{id}"));
        let stages = page["stages"].as_array().unwrap();
        let risk = stages.iter().find(|stage| stage["name"] == "risk").unwrap();
        assert_eq!(risk["live"]["mark"], mark, "{id}");
    }
}

#[test]
fn tokens_and_command_lines_stay_inside_and_texts_stay_texts() {
    let dir = shops("secrets");
    let board = board(&dir);
    let page = get(&board, "/api/products/shop/runs/20261230-080000").to_string();
    assert!(!page.contains("ghp_") && !page.contains("secret-of-the-command-line"));
    assert!(!page.contains("a-session"));
    // The page puts it in as text; here it is only kept whole.
    assert!(page.contains("<b>Discounts</b> [hidden]"));
}

#[test]
fn a_question_comes_first_with_how_to_answer_it() {
    let dir = temp("asks");
    let shop = Shop::new(&dir.join("shop"));
    shop.add(Ticket {
        refines: true,
        run: Some("20261230-090000".to_string()),
        ..ticket("idea-1", "Loyalty points", &[])
    });
    shop.run("20261230-090000", &example_factory(), None, "Loyalty points", 30)
        .goes(None, 0, &["ticket"])
        .works("ticket", "ticket-writer", 1, 6.0, 0.9, "Two tickets.")
        .checks("ticket", 1, &[])
        .asks(json!({
            "id": "20261230-090000.1", "kind": "gate", "stage": "ticket", "round": 1, "launch": 1,
            "gate": "approve", "prompt": "Read the tickets.", "answers": ["approved", "revise"], "evidence": "SR-4",
        }));
    let board = board(&dir);
    let need = &get(&board, "/api/overview")["products"][0]["needs"][0];
    assert_eq!(
        (&need["kind"], &need["stage"]),
        (&json!("gate"), &json!("ticket"))
    );
    assert_eq!(
        need["command"],
        "factory run answer 20261230-090000.1 <approved|revise>"
    );
    // Answered, and the driver has not seen it: nothing waits any more.
    fs::write(
        shop.repo
            .join(".factory/runs/20261230-090000/answers/20261230-090000.1.json"),
        "{}",
    )
    .unwrap();
    assert_eq!(
        get(&board, "/api/overview")["products"][0]["needs"][0]["kind"],
        "stuck"
    );
}

#[test]
fn half_a_line_is_left_out_and_a_broken_file_says_so() {
    let dir = shops("broken");
    let board = board(&dir);
    let events = dir.join("shop/.factory/runs/20261230-080000/events.jsonl");
    let whole = fs::read_to_string(&events).unwrap();
    fs::write(&events, format!("{whole}{{\"at\":\"2026-12-30T08")).unwrap();
    let path = "/api/products/shop/runs/20261230-080000";
    assert_eq!(get(&board, path)["state"], "running");
    fs::write(&events, format!("{whole}no event\n")).unwrap();
    let page = get(&board, path);
    assert_eq!(page["state"], "broken");
    assert!(page["trouble"].as_str().unwrap().contains("line"));
    // The rest of the product is still there.
    assert_eq!(
        get(&board, "/api/products/shop")["tickets"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    fs::write(dir.join("shop/.factory/queue.json"), "{ half").unwrap();
    assert!(get(&board, "/api/products/shop")["trouble"].is_string());
}

#[test]
fn only_a_get_with_our_own_host_is_answered() {
    let dir = shops("http");
    let board = board(&dir);
    let ours = "Host: 127.0.0.1:4177\r\n";
    assert_eq!(status(&board, "GET", "/", ours), 200);
    assert_eq!(status(&board, "GET", "/", "host: localhost:4177\r\n"), 200);
    for host in [
        "",
        "Host: evil.example\r\n",
        "Host: 127.0.0.1\r\n",
        "Host: 127.0.0.1:4177.evil.example\r\n",
    ] {
        assert_eq!(status(&board, "GET", "/api/overview", host), 400, "{host}");
    }
    let two = format!("{ours}Host: evil.example\r\n");
    assert_eq!(status(&board, "GET", "/api/overview", &two), 400);
    for method in ["POST", "PUT", "DELETE", "HEAD", "OPTIONS"] {
        assert_eq!(
            status(&board, method, "/api/overview", ours),
            405,
            "{method}"
        );
    }
}

#[test]
fn no_address_leads_to_a_file() {
    let dir = shops("paths");
    fs::write(dir.join("shop/.factory/runs/secret"), "no run").unwrap();
    let board = board(&dir);
    for path in [
        "/../Cargo.toml",
        "/api/products/..",
        "/api/products/shop/runs/..",
        "/api/products/shop/runs/../../queue.json",
        "/api/products/shop/runs/%2e%2e",
        "/api/products/shop/runs/secret",
        "/api/factories/..%2f..",
        "/etc/passwd",
        "//etc/passwd",
    ] {
        assert_eq!(
            status(&board, "GET", path, "Host: 127.0.0.1:4177\r\n"),
            404,
            "{path}"
        );
    }
}

#[test]
fn what_has_not_changed_is_not_sent_again() {
    let dir = shops("same");
    let board = board(&dir);
    let path = "/api/products/shop/runs/20261230-080000";
    let (_, head, _) = ask(&board, "GET", path, "Host: 127.0.0.1:4177\r\n");
    let tag = head
        .lines()
        .find_map(|line| line.strip_prefix("ETag: "))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let again = format!("Host: 127.0.0.1:4177\r\nIf-None-Match: {tag}\r\n");
    let (status, _, body) = ask(&board, "GET", path, &again);
    assert_eq!((status, body.as_str()), (304, ""));
}

#[test]
fn a_factory_beside_the_products_has_a_page_without_a_run() {
    let dir = temp("factory");
    Shop::new(&dir.join("shop"));
    std::os::unix::fs::symlink(example_factory(), dir.join("a-factory")).unwrap();
    let board = board(&dir);
    let link = &get(&board, "/api/overview")["factories"][0];
    let page = get(
        &board,
        &format!("/api/factories/{}", link["page"].as_str().unwrap()),
    );
    assert_eq!(page["name"], "flock-factory");
    assert_eq!(page["tracks"].as_array().unwrap().len(), 2);
    let stages = page["stages"].as_array().unwrap();
    let verify = stages
        .iter()
        .find(|stage| stage["name"] == "verify-build")
        .unwrap();
    assert_eq!(verify["spec"]["checksBack"], "build");
    assert_eq!(verify["live"], Value::Null);
}
