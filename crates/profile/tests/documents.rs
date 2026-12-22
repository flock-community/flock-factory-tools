//! `x-documents` (profile §15) and `x-addons.guides` (§9), as the loader reads and refuses them.

mod common;

use common::{edit, fixture};
use profile::{Document, Given, Loaded, Rule};

/// The example factory with `keys` after `x-version`, from line 7.
fn with(name: &str, keys: &str) -> Loaded {
    let dir = fixture(name);
    edit(
        &dir,
        "factory.yaml",
        "x-version: \"2.0.0\"\n",
        &format!("x-version: \"2.0.0\"\n{keys}"),
    );
    profile::load(&dir)
}

#[test]
fn documents_and_shared_guides_load_in_the_order_written() {
    let loaded = with(
        "documents",
        "x-addons: { path: factory, guides: { review: [builder, qa], implement: [reviewer] } }
x-documents:
  - { file: GLOSSARY.md, given: always, workers: [builder, reviewer] }
  - { file: \"docs/adr/*.md\", given: linked, workers: [qa] }
",
    );
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
    let factory = loaded.factory.unwrap();
    assert_eq!(factory.addons.as_deref(), Some("factory"));
    assert_eq!(
        factory.shared_guides,
        [
            ("review".into(), vec!["builder".into(), "qa".into()]),
            ("implement".into(), vec!["reviewer".into()]),
        ]
    );
    assert_eq!(
        factory.documents,
        [
            Document {
                file: "GLOSSARY.md".into(),
                given: Given::Always,
                workers: vec!["builder".into(), "reviewer".into()],
            },
            Document {
                file: "docs/adr/*.md".into(),
                given: Given::Linked,
                workers: vec!["qa".into()],
            },
        ]
    );
}

#[test]
fn a_factory_without_either_key_has_none() {
    let factory = with("documents-none", "x-addons: { path: factory }\n")
        .factory
        .unwrap();
    assert!(factory.shared_guides.is_empty());
    assert!(factory.documents.is_empty());
}

#[test]
fn a_worker_the_factory_lacks_is_an_error_in_both_keys() {
    let loaded = with(
        "documents-worker",
        "x-addons:
  path: factory
  guides:
    review: [builder, tester]
x-documents:
  - { file: GLOSSARY.md, given: always, workers: [builder] }
  - { file: README.md, given: linked, workers: [scribe] }
",
    );
    let found: Vec<_> = loaded
        .diagnostics
        .iter()
        .map(|d| (d.rule, d.line, d.path.as_str(), d.message.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (
                Rule::MissingWorker,
                Some(10),
                "/x-addons/guides/review/1",
                "worker `tester` has no workers/tester/worker.md"
            ),
            (
                Rule::MissingWorker,
                Some(13),
                "/x-documents/1/workers/0",
                "worker `scribe` has no workers/scribe/worker.md"
            ),
        ]
    );
}
