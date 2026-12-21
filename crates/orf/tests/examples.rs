//! The four spec examples (minimal, full, rework, graded): log folds to the view byte-for-byte.

use std::fs;
use std::path::Path;

use orf::{Diagnostic, Folded, Severity, fold, instant, parse_log, same_json, to_pretty};
use serde_json::Value;

const NAMES: [&str; 4] = ["minimal", "full", "rework", "graded"];

fn example(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("spec/open-review-format/examples")
        .join(file);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn log(name: &str) -> Vec<Value> {
    let (events, diagnostics) = parse_log(&example(&format!("{name}.review.jsonl")));
    assert_eq!(render(&diagnostics), Vec::<String>::new(), "{name}");
    events
}

fn expected_view(name: &str) -> Value {
    serde_json::from_str(&example(&format!("{name}.review.json"))).unwrap()
}

fn render(diagnostics: &[Diagnostic]) -> Vec<String> {
    diagnostics.iter().map(ToString::to_string).collect()
}

fn errors(folded: &Folded) -> Vec<&Diagnostic> {
    folded
        .diagnostics
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect()
}

fn comment_ids(view: &Value) -> Vec<&str> {
    view["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect()
}

fn comment<'a>(view: &'a Value, id: &str) -> Option<&'a Value> {
    view["comments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
}

#[test]
fn examples_fold_exactly_into_their_views() {
    for name in NAMES {
        let folded = fold(&log(name));
        assert!(errors(&folded).is_empty(), "{name}: {:?}", errors(&folded));
        let view = folded
            .view
            .unwrap_or_else(|| panic!("{name}: the log has a diff event"));
        // By value: the log spells a band end `0.0` where the view writes `0`.
        assert!(
            same_json(&view, &expected_view(name)),
            "{name}: view as a JSON value\n{view:#}"
        );
        assert_eq!(
            to_pretty(&view),
            example(&format!("{name}.review.json")),
            "{name}: view byte for byte"
        );
    }
}

#[test]
fn to_pretty_reproduces_the_example_files_from_their_parsed_values() {
    for name in NAMES {
        assert_eq!(
            to_pretty(&expected_view(name)),
            example(&format!("{name}.review.json")),
            "{name}"
        );
    }
}

/// Without this the deferral tests below would pass on a fold that neither sorts nor defers.
#[test]
fn rework_log_is_not_in_at_order_and_the_fold_sorts_it() {
    let events = log("rework");
    let at = |eid: &str| {
        let event = events.iter().find(|e| e["eid"] == eid).unwrap();
        instant(event["at"].as_str().unwrap()).unwrap()
    };
    let source_order: Vec<&str> = events.iter().map(|e| e["eid"].as_str().unwrap()).collect();
    let position = |eid: &str| source_order.iter().position(|e| *e == eid).unwrap();
    assert!(position("e21") < position("e22") && position("e22") < position("e23"));
    assert!(
        at("e22") < at("e23") && at("e23") < at("e21"),
        "the reply e22 and the status e23 carry an earlier `at` than their target's event e21"
    );

    let folded = fold(&events);
    assert!(errors(&folded).is_empty(), "{:?}", errors(&folded));
    let view = folded.view.unwrap();
    let ids = comment_ids(&view);
    let c6 = ids.iter().position(|id| *id == "c6").unwrap();
    assert_eq!(
        ids.get(c6 + 1),
        Some(&"c7"),
        "c7 applied right after c6: {ids:?}"
    );
    assert_eq!(comment(&view, "c6").unwrap()["status"], "resolved");
}
