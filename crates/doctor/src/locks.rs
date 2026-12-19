//! A lock file next to every dependency manifest the doctor knows.

use std::collections::BTreeSet;

/// One problem per manifest without a lock file, for the tracked `files` (repository-relative,
/// `/`-separated). `read` gives a tracked file's text.
pub fn missing(files: &[String], read: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let tracked: BTreeSet<&str> = files.iter().map(String::as_str).collect();
    let has = |dir: &str, name: &str| tracked.contains(join(dir, name).as_str());
    // A workspace keeps one lock at its root, so a member's lock may be in a parent directory.
    let here_or_above =
        |dir: &str, names: &[&str]| ancestors(dir).any(|d| names.iter().any(|name| has(d, name)));
    let gradle_roots: BTreeSet<&str> = {
        let roots: BTreeSet<&str> = files
            .iter()
            .filter(|f| matches!(name(f), "settings.gradle.kts" | "settings.gradle"))
            .map(|f| dir(f))
            .collect();
        if roots.is_empty() {
            BTreeSet::from([""])
        } else {
            roots
        }
    };

    let mut problems = Vec::new();
    for file in files {
        let (dir, name) = (dir(file), name(file));
        if file.split('/').any(|s| s == "node_modules") {
            continue;
        }
        let wanted: &[&str] = match name {
            "build.gradle.kts" | "build.gradle" if gradle_roots.contains(dir) => {
                if has(dir, "gradle.lockfile") || has(dir, "gradle/verification-metadata.xml") {
                    continue;
                }
                &["gradle.lockfile", "gradle/verification-metadata.xml"]
            }
            "package.json" => {
                let locks = &["package-lock.json", "pnpm-lock.yaml", "yarn.lock"];
                if here_or_above(dir, locks) {
                    continue;
                }
                locks
            }
            "Cargo.toml" => {
                if here_or_above(dir, &["Cargo.lock"]) {
                    continue;
                }
                &["Cargo.lock"]
            }
            "go.mod" => {
                // A module without requirements has nothing to lock, and Go writes no go.sum.
                let requires = read(file).is_some_and(|text| {
                    text.lines().any(|l| l.trim_start().starts_with("require"))
                });
                if !requires || has(dir, "go.sum") {
                    continue;
                }
                &["go.sum"]
            }
            "pyproject.toml" => {
                let locks = &["uv.lock", "poetry.lock"];
                if here_or_above(dir, locks) {
                    continue;
                }
                locks
            }
            _ => continue,
        };
        problems.push(format!("{file}: no {} next to it", either(wanted)));
    }
    problems
}

fn either(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    match quoted.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

fn dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// `a/b` → `a/b`, `a`, ``.
fn ancestors(dir: &str) -> impl Iterator<Item = &str> {
    let mut next = Some(dir);
    std::iter::from_fn(move || {
        let current = next?;
        next = if current.is_empty() {
            None
        } else {
            Some(self::dir(current))
        };
        Some(current)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(files: &[&str]) -> Vec<String> {
        let files: Vec<String> = files.iter().map(|f| f.to_string()).collect();
        missing(&files, &|_| Some("require example.com/x v1.0.0\n".into()))
    }

    #[test]
    fn no_manifest_is_fine() {
        assert!(check(&["README.md", "src/main.c"]).is_empty());
    }

    #[test]
    fn gradle_root_project_needs_a_lock() {
        assert_eq!(
            check(&[
                "settings.gradle.kts",
                "build.gradle.kts",
                "app/build.gradle.kts"
            ]),
            vec![
                "build.gradle.kts: no `gradle.lockfile` or `gradle/verification-metadata.xml` next to it"
            ]
        );
        assert!(check(&["build.gradle.kts", "gradle.lockfile"]).is_empty());
        assert!(check(&["build.gradle", "gradle/verification-metadata.xml"]).is_empty());
    }

    #[test]
    fn npm_lock_may_be_at_the_workspace_root() {
        assert_eq!(
            check(&["web/package.json"]),
            vec![
                "web/package.json: no `package-lock.json`, `pnpm-lock.yaml` or `yarn.lock` next to it"
            ]
        );
        assert!(check(&["package.json", "packages/a/package.json", "pnpm-lock.yaml"]).is_empty());
        assert!(check(&["node_modules/x/package.json", "package.json", "yarn.lock"]).is_empty());
    }

    #[test]
    fn cargo_go_and_python() {
        assert_eq!(
            check(&["Cargo.toml", "go.mod", "pyproject.toml"]),
            vec![
                "Cargo.toml: no `Cargo.lock` next to it",
                "go.mod: no `go.sum` next to it",
                "pyproject.toml: no `uv.lock` or `poetry.lock` next to it",
            ]
        );
        assert!(
            check(&[
                "Cargo.toml",
                "crates/a/Cargo.toml",
                "Cargo.lock",
                "go.mod",
                "go.sum"
            ])
            .is_empty()
        );
    }

    #[test]
    fn a_go_module_without_requirements_needs_no_go_sum() {
        let files = vec!["go.mod".to_string()];
        assert!(missing(&files, &|_| Some("module x\n\ngo 1.23\n".into())).is_empty());
    }
}
