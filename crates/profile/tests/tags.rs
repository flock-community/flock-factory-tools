//! `x-tags`: the factory's ORF tag definitions, held to ORF's rules for definitions.

mod common;

use common::{clean, edit, errors, fixture, real_tree, render};
use profile::Rule;
use serde_json::json;

fn with_tags(name: &str, tags: &str) -> std::path::PathBuf {
    let dir = fixture(name);
    edit(
        &dir,
        "factory.yaml",
        "x-version: \"2.0.0\"\n",
        &format!("x-version: \"2.0.0\"\n{tags}"),
    );
    dir
}

const RISK: &str = "x-tags:
  - id: risk
    description: How carefully to read.
    bands:
      - { min: 0.0, max: 0.3, meaning: Skim }
      - { min: 0.3, max: 0.6, meaning: Read }
      - { min: 0.6, max: 1.0, meaning: Read carefully }
  - id: assumption
    description: The worker filled a gap.
";

#[test]
fn a_factory_without_x_tags_has_none() {
    assert!(clean(&common::example()).tags.is_empty());
}

#[test]
fn the_definitions_are_loaded_in_order_and_kept_as_written() {
    let factory = clean(&with_tags("tags-loaded", RISK));
    let ids: Vec<&str> = factory.tags.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["risk", "assumption"]);
    let risk = &factory.tags[0];
    assert_eq!(risk.description, "How carefully to read.");
    let bands: Vec<(f64, f64, &str)> = risk
        .bands
        .iter()
        .map(|b| (b.min, b.max, b.meaning.as_str()))
        .collect();
    assert_eq!(
        bands,
        [
            (0.0, 0.3, "Skim"),
            (0.3, 0.6, "Read"),
            (0.6, 1.0, "Read carefully")
        ]
    );
    assert!(factory.tags[1].bands.is_empty());
    assert_eq!(
        factory.tags[1].raw,
        json!({ "id": "assumption", "description": "The worker filled a gap." })
    );
}

fn band_errors(name: &str, tags: &str) -> Vec<String> {
    let loaded = profile::load(&with_tags(name, tags));
    let errors = errors(&loaded);
    assert!(
        errors.iter().all(|d| d.rule == Rule::TagBands),
        "{:#?}",
        render(&loaded.diagnostics)
    );
    errors.iter().map(|d| d.to_string()).collect()
}

#[test]
fn a_band_whose_min_is_not_below_its_max_is_refused() {
    let found = band_errors(
        "tags-empty-band",
        &RISK.replace("min: 0.3, max: 0.6", "min: 0.3, max: 0.3"),
    );
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("/x-tags/0/bands/1"), "{}", found[0]);
    assert!(found[0].contains("not below max"), "{}", found[0]);
}

#[test]
fn unsorted_bands_are_refused() {
    let tags = "x-tags:
  - id: risk
    description: How carefully to read.
    bands:
      - { min: 0.5, max: 1.0, meaning: Read }
      - { min: 0.0, max: 0.5, meaning: Skim }
";
    let found = band_errors("tags-unsorted", tags);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("/x-tags/0/bands/1"), "{}", found[0]);
}

#[test]
fn overlapping_bands_are_refused() {
    let found = band_errors(
        "tags-overlap",
        &RISK.replace("min: 0.6, max: 1.0", "min: 0.5, max: 1.0"),
    );
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("/x-tags/0/bands/2"), "{}", found[0]);
}

/// ORF only warns about a gap between bands; the profile asks for sorted and not overlapping.
#[test]
fn a_gap_between_bands_is_allowed() {
    clean(&with_tags(
        "tags-gap",
        &RISK.replace("min: 0.3, max: 0.6", "min: 0.4, max: 0.6"),
    ));
}

#[test]
fn a_band_outside_zero_to_one_fails_the_schema() {
    let loaded = profile::load(&with_tags(
        "tags-above-one",
        &RISK.replace("min: 0.6, max: 1.0", "min: 0.6, max: 1.5"),
    ));
    let errors = errors(&loaded);
    assert!(!errors.is_empty());
    assert!(
        errors.iter().all(|d| d.rule == Rule::FactorySchema),
        "{:#?}",
        render(&loaded.diagnostics)
    );
}

#[test]
fn a_tag_id_orf_would_refuse_is_refused() {
    let loaded = profile::load(&with_tags(
        "tags-id",
        &RISK.replace("id: assumption", "id: \"my tag\""),
    ));
    let rendered = render(&loaded.diagnostics);
    assert_eq!(rendered.len(), 1, "{rendered:#?}");
    assert_eq!(loaded.diagnostics[0].rule, Rule::FactorySchema);
    assert!(rendered[0].contains("/x-tags/1/id"), "{}", rendered[0]);
}

#[test]
fn the_real_factory_defines_risk_with_three_bands() {
    let Some(tree) = real_tree() else {
        return;
    };
    let loaded = profile::load(&tree);
    let Some(factory) = loaded.factory else {
        panic!("{:#?}", render(&loaded.diagnostics));
    };
    if factory.tags.is_empty() {
        eprintln!("note: the sibling flock-factory has no x-tags yet");
        return;
    }
    let risk = factory.tags.iter().find(|t| t.id == "risk").unwrap();
    let meanings: Vec<&str> = risk.bands.iter().map(|b| b.meaning.as_str()).collect();
    assert_eq!(meanings, ["Skim", "Read", "Read carefully"]);
}
