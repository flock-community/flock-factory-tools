//! The vendored specs: pinned, complete for what the profile schemas reach, and not drifted.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

fn spec() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("spec")
}

fn source(name: &str) -> (String, String) {
    let text = fs::read_to_string(spec().join(name).join("SOURCE")).unwrap();
    let mut lines = text.lines();
    (
        lines.next().unwrap().to_string(),
        lines.next().unwrap().to_string(),
    )
}

#[test]
fn sources_name_the_pinned_commits() {
    assert_eq!(
        source("open-factory-spec"),
        (
            "https://github.com/warpdotdev/open-factory-spec".into(),
            "b1eb020dfc8de1c475c6bfdc8d2a9b6274370785".into()
        )
    );
    assert_eq!(
        source("open-factory-profile"),
        (
            "https://github.com/flock-community/open-factory-profile".into(),
            "edcd08593e36c4a478b200163436a5326dd97b47".into()
        )
    );
}

fn refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, v) in map {
                if key == "$ref" {
                    out.push(v.as_str().unwrap().to_string());
                }
                refs(v, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|v| refs(v, out)),
        _ => {}
    }
}

fn file_refs(path: &Path) -> Vec<String> {
    let value: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let mut out = Vec::new();
    refs(&value, &mut out);
    out
}

/// Every OFS file the profile's schemas reach, following `$ref`s.
#[test]
fn exactly_the_reachable_ofs_schemas_are_vendored() {
    let (_, commit) = source("open-factory-spec");
    let ofs_prefix =
        format!("https://raw.githubusercontent.com/warpdotdev/open-factory-spec/{commit}/schemas/");
    let mut pending: Vec<PathBuf> = ["factory", "worker", "benchmark-task", "skill"]
        .iter()
        .map(|n| spec().join(format!("open-factory-profile/schema/{n}.schema.json")))
        .collect();
    let mut seen = BTreeSet::new();
    let mut ofs = BTreeSet::new();
    // The profile has no schema of its own for these files; each is held to OFS's directly.
    for name in [
        "benchmark-suite",
        "automation",
        "runner",
        "webhook",
        "scorer",
    ] {
        let file = format!("{name}.schema.json");
        pending.push(spec().join("open-factory-spec/schemas").join(&file));
        ofs.insert(file);
    }
    while let Some(path) = pending.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let in_ofs = path.starts_with(spec().join("open-factory-spec"));
        for r in file_refs(&path) {
            let file = r.split('#').next().unwrap();
            if file.is_empty() {
                continue;
            }
            let target = if let Some(name) = file.strip_prefix(&ofs_prefix) {
                spec().join("open-factory-spec/schemas").join(name)
            } else {
                assert!(!file.contains("://"), "unexpected absolute $ref {r}");
                path.parent().unwrap().join(file)
            };
            assert!(target.exists(), "{r} in {} is not vendored", path.display());
            if in_ofs || target.starts_with(spec().join("open-factory-spec")) {
                ofs.insert(target.file_name().unwrap().to_str().unwrap().to_string());
            }
            pending.push(target);
        }
    }
    let vendored: BTreeSet<String> = fs::read_dir(spec().join("open-factory-spec/schemas"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_str().unwrap().to_string())
        .collect();
    assert_eq!(ofs, vendored);
}

/// The OFS objects that take `x-` keys, and every `$ref` through which one is used.
#[derive(Default)]
struct Extensible {
    levels: Vec<String>,
    refs: Vec<(String, String)>,
}

impl Extensible {
    fn walk(&mut self, file: &str, value: &Value, at: &str) {
        match value {
            Value::Object(map) => {
                if let Some(patterns) = map.get("patternProperties") {
                    assert_eq!(*patterns, serde_json::json!({ "^x-": {} }), "{file}#{at}");
                    self.levels.push(format!("{file}#{at}"));
                }
                if let Some(Value::String(target)) = map.get("$ref") {
                    let (other, pointer) = target.split_once('#').unwrap();
                    let other = other.strip_suffix(".schema.json").unwrap_or(file);
                    self.refs
                        .push((format!("{file}#{at}"), format!("{other}#{pointer}")));
                }
                for (key, v) in map {
                    self.walk(file, v, &format!("{at}/{key}"));
                }
            }
            Value::Array(items) => {
                for (i, v) in items.iter().enumerate() {
                    self.walk(file, v, &format!("{at}/{i}"));
                }
            }
            _ => {}
        }
    }

    /// The levels, then `from -> target` for each `$ref` whose target holds a level or such a `$ref`.
    fn listing(mut self) -> Vec<String> {
        let inside = |place: &str, target: &str| {
            place
                .strip_prefix(target)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let mut reaching: Vec<(String, String)> = Vec::new();
        loop {
            let (found, rest): (Vec<_>, Vec<_>) = self.refs.into_iter().partition(|(_, target)| {
                self.levels.iter().any(|level| inside(level, target))
                    || reaching.iter().any(|(from, _)| inside(from, target))
            });
            self.refs = rest;
            if found.is_empty() {
                break;
            }
            reaching.extend(found);
        }
        reaching.sort();
        self.levels.sort();
        self.levels
            .into_iter()
            .chain(reaching.iter().map(|(from, to)| format!("{from} -> {to}")))
            .collect()
    }
}

/// The profile schemas close extension keys by path in `factory.yaml` and `worker.md`; they cannot
/// follow OFS. A later OFS that adds an object taking `x-` keys, or uses one in a new place, would
/// again accept a misplaced profile key without an error. This test fails first: extend the
/// profile's factory and worker schemas and `LEVELS` in `boundary.rs`, then this list.
#[test]
fn the_ofs_levels_that_allow_extension_keys_are_the_ones_the_profile_closes() {
    let mut found = Extensible::default();
    for file in ["factory", "worker", "common"] {
        let path = spec().join(format!("open-factory-spec/schemas/{file}.schema.json"));
        let schema: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        found.walk(file, &schema, "");
    }
    let found = found.listing();
    assert_eq!(found, EXTENSIBLE, "OFS now has {found:#?}");
}

const EXTENSIBLE: &[&str] = &[
    "common#/$defs/harnessAuth",
    "common#/$defs/harnessCommon",
    "common#/$defs/hookSource",
    "common#/$defs/mcpServerEntry",
    "common#/$defs/networkPolicy",
    "common#/$defs/requiredRepos/items",
    "factory#",
    "factory#/$defs/blueprint",
    "factory#/$defs/blueprintEdges/oneOf/1/items",
    "factory#/$defs/blueprintGate",
    "factory#/$defs/blueprintStage",
    "factory#/$defs/blueprintStage/properties/prompt/oneOf/1",
    "factory#/$defs/blueprintStart",
    "factory#/$defs/cloudProviders",
    "factory#/$defs/cloudProviders/properties/aws",
    "factory#/$defs/cloudProviders/properties/gcp",
    "factory#/properties/integrations/items",
    "factory#/properties/repositories/items",
    "factory#/properties/scorerDefaults",
    "factory#/properties/workerDefaults",
    "worker#",
    "common#/$defs/harnessCommon/properties/auth -> common#/$defs/harnessAuth",
    "common#/$defs/harnessDefault/allOf/0 -> common#/$defs/harnessCommon",
    "common#/$defs/harnessOverride/allOf/0 -> common#/$defs/harnessCommon",
    "common#/$defs/hookSource/properties/repository -> common#/$defs/requiredRepos/items",
    "common#/$defs/hooks/items -> common#/$defs/hookSource",
    "common#/$defs/mcpServers/additionalProperties -> common#/$defs/mcpServerEntry",
    "factory#/$defs/blueprint/properties/stages -> factory#/$defs/blueprintStages",
    "factory#/$defs/blueprint/properties/start -> factory#/$defs/blueprintStart",
    "factory#/$defs/blueprintStage/properties/gates/additionalProperties -> factory#/$defs/blueprintGate",
    "factory#/$defs/blueprintStage/properties/stages -> factory#/$defs/blueprintStages",
    "factory#/$defs/blueprintStage/properties/start -> factory#/$defs/blueprintStart",
    "factory#/$defs/blueprintStage/properties/to -> factory#/$defs/blueprintEdges",
    "factory#/$defs/blueprintStages/additionalProperties -> factory#/$defs/blueprintStage",
    "factory#/$defs/blueprintStart/properties/to -> factory#/$defs/blueprintEdges",
    "factory#/properties/blueprint -> factory#/$defs/blueprint",
    "factory#/properties/cloudProviders -> factory#/$defs/cloudProviders",
    "factory#/properties/hooks -> common#/$defs/hooks",
    "factory#/properties/mcpServers -> common#/$defs/mcpServers",
    "factory#/properties/networkPolicy -> common#/$defs/networkPolicy",
    "factory#/properties/scorerDefaults/properties/mcpServers -> common#/$defs/mcpServers",
    "factory#/properties/workerDefaults/properties/harness -> common#/$defs/harnessDefault",
    "factory#/properties/workerDefaults/properties/hooks -> common#/$defs/hooks",
    "factory#/properties/workerDefaults/properties/mcpServers -> common#/$defs/mcpServers",
    "worker#/properties/harness -> common#/$defs/harnessOverride",
    "worker#/properties/hooks -> common#/$defs/hooks",
    "worker#/properties/mcpServers -> common#/$defs/mcpServers",
    "worker#/properties/networkPolicy -> common#/$defs/networkPolicy",
    "worker#/properties/requiredRepos -> common#/$defs/requiredRepos",
];

#[test]
fn every_vendored_schema_is_draft_2020_12() {
    for dir in ["open-factory-spec/schemas", "open-factory-profile/schema"] {
        for entry in fs::read_dir(spec().join(dir)).unwrap() {
            let path = entry.unwrap().path();
            let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(
                value["$schema"],
                "https://json-schema.org/draft/2020-12/schema",
                "{}",
                path.display()
            );
        }
    }
}

/// Every file below `root`, relative to it, sorted.
fn files_under(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    let mut relative: Vec<PathBuf> = out
        .iter()
        .map(|p| p.strip_prefix(root).unwrap().to_path_buf())
        .collect();
    relative.sort();
    relative
}

fn assert_same_bytes(ours: &Path, theirs: &Path, files: &[PathBuf]) {
    for file in files {
        assert_eq!(
            fs::read(ours.join(file)).unwrap(),
            fs::read(theirs.join(file)).unwrap_or_else(|e| panic!("{}: {e}", file.display())),
            "{} drifted",
            file.display()
        );
    }
}

fn sibling(path: &str) -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join(path);
    if dir.exists() {
        Some(dir)
    } else {
        eprintln!("note: {} not found, skipping drift check", dir.display());
        None
    }
}

#[test]
fn vendored_ofs_matches_the_sibling_checkout() {
    let Some(theirs) = sibling("warpdotdev/open-factory-spec") else {
        return;
    };
    let ours = spec().join("open-factory-spec");
    assert_same_bytes(
        &ours,
        &theirs,
        &files_under(&ours.join("schemas"))
            .iter()
            .map(|f| Path::new("schemas").join(f))
            .collect::<Vec<_>>(),
    );
}

#[test]
fn vendored_profile_matches_the_sibling_checkout() {
    let Some(theirs) = sibling("open-factory-profile") else {
        return;
    };
    let ours = spec().join("open-factory-profile");
    let mut files: Vec<PathBuf> = files_under(&ours.join("schema"))
        .iter()
        .map(|f| Path::new("schema").join(f))
        .collect();
    files.push("PROFILE.md".into());
    assert_same_bytes(&ours, &theirs, &files);
    let example = Path::new("examples/flock-factory");
    assert_eq!(
        files_under(&ours.join(example)),
        files_under(&theirs.join(example)),
        "the example tree's file list drifted"
    );
    let files: Vec<PathBuf> = files_under(&ours.join(example))
        .iter()
        .map(|f| example.join(f))
        .collect();
    assert_same_bytes(&ours, &theirs, &files);
}
