//! Open Factory Profile §5 `x-tags`: the runtime writes the factory's tag definitions to every
//! run's log before any worker starts, once, and no worker can replace them.

mod common;

use std::sync::{Arc, Mutex};

use common::{World, done, fixture};
use profile::{Band, Factory, TagDefinition};
use runtime::{Progress, Review, sign};
use serde_json::{Value, json};

fn tagged() -> Factory {
    let mut factory = fixture();
    factory.tags = vec![
        TagDefinition {
            id: "risk".into(),
            description: "How carefully to read.".into(),
            bands: vec![
                Band {
                    min: 0.0,
                    max: 0.5,
                    meaning: "Skim".into(),
                },
                Band {
                    min: 0.5,
                    max: 1.0,
                    meaning: "Read carefully".into(),
                },
            ],
            raw: json!({ "id": "risk", "description": "How carefully to read.",
                         "bands": [{ "min": 0.0, "max": 0.5, "meaning": "Skim" },
                                   { "min": 0.5, "max": 1.0, "meaning": "Read carefully" }] }),
        },
        TagDefinition {
            id: "assumption".into(),
            description: "A gap the ticket leaves open.".into(),
            bands: Vec::new(),
            raw: json!({ "id": "assumption", "description": "A gap the ticket leaves open." }),
        },
        TagDefinition {
            id: "gap/ticket".into(),
            description: "An id with a namespace.".into(),
            bands: Vec::new(),
            raw: json!({ "id": "gap/ticket", "description": "An id with a namespace." }),
        },
    ];
    factory
}

fn definitions(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|e| e["type"] == "define_tag")
        .collect()
}

#[test]
fn the_factorys_tags_are_in_the_log_before_the_first_worker_starts() {
    let w = World::with("tags-first", tagged(), None);
    w.deliver(0.8);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let review = w.review.clone();
    let first = seen.clone();
    w.launcher.then("prepare", move |_| {
        *first.lock().unwrap() = review.events();
        done("prepared")
    });

    assert_eq!(w.drive(), Progress::Waiting);

    let at_start = seen.lock().unwrap().clone();
    let types: Vec<&str> = at_start
        .iter()
        .map(|e| e["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["diff", "define_tag", "define_tag", "define_tag"]);
    for event in definitions(&at_start) {
        assert_eq!(event["actor"]["name"], "factory");
        assert_eq!(event["tag"]["defined_by"], "flock-factory@2.0.0");
    }
    let view = w.review.view();
    assert_eq!(
        view["definitions"]["tags"],
        json!([
            { "id": "risk", "description": "How carefully to read.",
              "bands": [{ "min": 0.0, "max": 0.5, "meaning": "Skim" },
                        { "min": 0.5, "max": 1.0, "meaning": "Read carefully" }],
              "defined_by": "flock-factory@2.0.0" },
            { "id": "assumption", "description": "A gap the ticket leaves open.",
              "defined_by": "flock-factory@2.0.0" },
            { "id": "gap/ticket", "description": "An id with a namespace.",
              "defined_by": "flock-factory@2.0.0" }
        ])
    );
}

#[test]
fn a_factory_without_tags_writes_no_definitions() {
    let w = World::new("tags-none");
    w.deliver(0.8);
    assert_eq!(w.drive(), Progress::Waiting);
    assert!(definitions(&w.review.events()).is_empty());
}

/// A driver that died after writing some of them: `resume`, or the next `drive`, adds only
/// what is missing.
#[test]
fn a_log_that_has_a_definition_already_does_not_get_it_again() {
    let w = World::with("tags-again", tagged(), None);
    w.deliver(0.8);
    let id = w.state().id;
    // ORF takes nothing before a diff, and the driver writes it first.
    w.review
        .append(&json!({
            "eid": "earlier-diff", "type": "diff", "at": "2026-12-18T00:00:00Z",
            "actor": { "name": "factory", "type": "agent", "role": "runtime" },
            "diff": { "base": "c0", "head": "c0" }
        }))
        .unwrap();
    w.review
        .append(&json!({
            "eid": format!("{id}:tag:risk"), "type": "define_tag", "at": "2026-12-18T00:00:00Z",
            "actor": { "name": "factory", "type": "agent", "role": "runtime" },
            "tag": { "id": "risk", "description": "How carefully to read.",
                     "bands": [{ "min": 0.0, "max": 0.5, "meaning": "Skim" },
                               { "min": 0.5, "max": 1.0, "meaning": "Read carefully" }],
                     "defined_by": "flock-factory@2.0.0" }
        }))
        .unwrap();

    assert_eq!(w.drive(), Progress::Waiting);
    assert_eq!(w.resume(), Progress::Waiting);

    let ids: Vec<String> = definitions(&w.review.events())
        .iter()
        .map(|e| e["tag"]["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, ["risk", "assumption", "gap/ticket"]);
}

/// ORF keeps one definition per id. A worker's own with another meaning is refused; one that
/// repeats the factory's meaning, signed as the worker, is reuse and changes nothing.
#[test]
fn a_worker_cannot_replace_a_tag_the_factory_defined() {
    let w = World::with("tags-worker", tagged(), None);
    w.deliver(0.8);
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    let review = w.review.clone();
    let seen = outcomes.clone();
    w.launcher.then("prepare", move |_| {
        for (n, tag) in [
            json!({ "id": "risk", "description": "Mine.", "bands": [{ "min": 0.0, "max": 1.0, "meaning": "All" }] }),
            json!({ "id": "risk", "description": "How carefully to read.",
                    "bands": [{ "min": 0.0, "max": 0.5, "meaning": "Skim" },
                              { "min": 0.5, "max": 1.0, "meaning": "Read carefully" }] }),
        ]
        .into_iter()
        .enumerate()
        {
            let mut event = json!({ "eid": format!("prepare-define-{n}"), "type": "define_tag", "tag": tag });
            sign(&mut event, "prepare", "1.0.0", "2026-12-18T00:30:00Z").unwrap();
            seen.lock().unwrap().push(review_append(&review, &event));
        }
        done("prepared")
    });

    assert_eq!(w.drive(), Progress::Waiting);

    let outcomes = outcomes.lock().unwrap().clone();
    assert_eq!(outcomes.len(), 2);
    let refused = outcomes[0].as_ref().unwrap_err();
    assert!(refused.contains("tag-redefined"), "{refused}");
    assert!(outcomes[1].is_ok(), "{:?}", outcomes[1]);
    let view = w.review.view();
    let risk = &view["definitions"]["tags"][0];
    assert_eq!(risk["defined_by"], "flock-factory@2.0.0");
    assert_eq!(risk["description"], "How carefully to read.");
}

fn review_append(review: &common::FakeReview, event: &Value) -> Result<(), String> {
    review.append(event).map_err(|e| e.to_string())
}
