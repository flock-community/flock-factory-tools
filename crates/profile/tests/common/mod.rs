//! Fixture helpers: copy the vendored example tree, mutate one thing, load it.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use profile::{Diagnostic, Loaded, Severity};

pub fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("spec/open-factory-profile/examples/flock-factory")
}

/// The sibling checkout of the real factory, when it is there.
pub fn real_tree() -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../flock-factory");
    path.join("factory.yaml").exists().then_some(path)
}

pub fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A fresh copy of the example tree under the target's temp dir.
pub fn fixture(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "profile-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    copy_tree(&example(), &dir);
    dir
}

/// Replace exactly one occurrence of `from` in `file`.
pub fn edit(dir: &Path, file: &str, from: &str, to: &str) {
    let path = dir.join(file);
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(
        text.matches(from).count(),
        1,
        "`{from}` must occur once in {file}"
    );
    fs::write(&path, text.replacen(from, to, 1)).unwrap();
}

pub fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

pub fn remove(dir: &Path, file: &str) {
    let path = dir.join(file);
    if path.is_dir() {
        fs::remove_dir_all(path).unwrap();
    } else {
        fs::remove_file(path).unwrap();
    }
}

pub fn render(diagnostics: &[Diagnostic]) -> Vec<String> {
    diagnostics.iter().map(ToString::to_string).collect()
}

pub fn errors(loaded: &Loaded) -> Vec<&Diagnostic> {
    loaded
        .diagnostics
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect()
}

/// Load a tree that must be clean, returning the factory.
pub fn clean(dir: &Path) -> profile::Factory {
    let loaded = profile::load(dir);
    assert_eq!(render(&loaded.diagnostics), Vec::<String>::new());
    loaded.factory.expect("a clean tree yields a factory")
}

/// Load a tree that must fail with exactly one diagnostic; returns it rendered.
pub fn single(dir: &Path) -> Diagnostic {
    let loaded = profile::load(dir);
    assert!(loaded.factory.is_none(), "errors mean no factory");
    assert_eq!(
        loaded.diagnostics.len(),
        1,
        "{:#?}",
        render(&loaded.diagnostics)
    );
    loaded.diagnostics[0].clone()
}
