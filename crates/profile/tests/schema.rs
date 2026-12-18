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
            "d0c25baacf126568604ab0e322db780a140d83ea".into()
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

/// Every OFS file the profile's factory and worker schemas reach, following `$ref`s.
#[test]
fn exactly_the_reachable_ofs_schemas_are_vendored() {
    let (_, commit) = source("open-factory-spec");
    let ofs_prefix =
        format!("https://raw.githubusercontent.com/warpdotdev/open-factory-spec/{commit}/schemas/");
    let mut pending: Vec<PathBuf> = ["factory", "worker"]
        .iter()
        .map(|n| spec().join(format!("open-factory-profile/schema/{n}.schema.json")))
        .collect();
    let mut seen = BTreeSet::new();
    let mut ofs = BTreeSet::new();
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
    let schemas: Vec<PathBuf> = files_under(&ours.join("schema"))
        .iter()
        .map(|f| Path::new("schema").join(f))
        .collect();
    assert_same_bytes(&ours, &theirs, &schemas);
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
