//! `factory init`: the files doctor looks for, from templates compiled into the binary.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

const ADR_README: &str = include_str!("../templates/adr-README.md");
const GLOSSARY: &str = include_str!("../templates/GLOSSARY.md");
const PRODUCT_BRIEF: &str = include_str!("../templates/product-brief.md");
const AGENTS: &str = include_str!("../templates/AGENTS.md");
const CODEOWNERS_HEAD: &str = include_str!("../templates/CODEOWNERS");

/// What `init` did with one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    /// Written now.
    Wrote(String),
    /// Already there, left as it was.
    Kept(String),
}

/// The text of each file `init` writes, by repository-relative path, in the order written.
/// `protected` holds the paths the synced factory denies to every worker, when there is one.
pub fn templates(protected: Option<&[String]>) -> Vec<(&'static str, String)> {
    vec![
        ("docs/adr/README.md", ADR_README.to_string()),
        ("GLOSSARY.md", GLOSSARY.to_string()),
        ("docs/product-brief.md", PRODUCT_BRIEF.to_string()),
        ("AGENTS.md", AGENTS.to_string()),
        (".github/CODEOWNERS", codeowners(protected)),
    ]
}

/// The lines of a template a person must fill in: those with a `<…>` placeholder, outside
/// fenced code, where the ADR format shows its own. Trimmed, as doctor compares them.
pub fn placeholders(template: &str) -> Vec<&str> {
    let mut fenced = false;
    template
        .lines()
        .map(str::trim)
        .filter(|line| {
            if line.starts_with("```") {
                fenced = !fenced;
                return false;
            }
            !fenced && line.find('<').is_some_and(|at| line[at..].contains('>'))
        })
        .collect()
}

fn codeowners(protected: Option<&[String]>) -> String {
    let mut text = CODEOWNERS_HEAD.to_string();
    match protected {
        Some(paths) if !paths.is_empty() => {
            text.push_str(
                "#\n# The factory denies these paths to every worker; give each an owner:\n",
            );
            for path in paths {
                text.push_str(&format!("# {} @your-team\n", owner_pattern(path)));
            }
        }
        _ => {
            text.push_str("#\n# For example:\n# /docs/adr/ @your-team\n");
        }
    }
    text
}

/// A Claude Code path rule as a CODEOWNERS pattern: both read a slash as anchoring at the root,
/// but CODEOWNERS spells that with a leading `/`.
fn owner_pattern(pattern: &str) -> String {
    let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
    // GitHub documents `**/name` for any depth; a `/` in front of it would mean the same.
    if pattern.starts_with('/') || pattern.starts_with("**/") || !pattern.contains('/') {
        pattern.to_string()
    } else {
        format!("/{pattern}")
    }
}

/// Writes every template whose file is missing; an existing file, also an empty one, is kept.
pub fn init(repo: &Path, protected: Option<&[String]>) -> io::Result<Vec<Written>> {
    let mut done = Vec::new();
    for (relative, text) in templates(protected) {
        let path = repo.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // `create_new` so a file that appears meanwhile is still never overwritten.
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(text.as_bytes())?;
                done.push(Written::Wrote(relative.to_string()));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                done.push(Written::Kept(relative.to_string()));
            }
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("{}: {error}", path.display()),
                ));
            }
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codeowners_lists_each_protected_path_commented() {
        let paths = vec![
            "config/lint/**".to_string(),
            ".github/**".to_string(),
            "secrets.txt".to_string(),
        ];
        let text = codeowners(Some(&paths));
        assert!(text.contains("\n# /config/lint/** @your-team\n"));
        assert!(text.contains("\n# /.github/** @your-team\n"));
        assert!(text.contains("\n# secrets.txt @your-team\n"));
        assert!(text.lines().all(|l| l.starts_with('#')), "{text}");
    }

    #[test]
    fn any_depth_paths_are_written_without_a_leading_slash() {
        let paths = vec![
            "**/detekt.yml".to_string(),
            "**/src/main/resources/db/migration/**".to_string(),
        ];
        let text = codeowners(Some(&paths));
        assert!(text.contains("\n# **/detekt.yml @your-team\n"), "{text}");
        assert!(text.contains("\n# **/src/main/resources/db/migration/** @your-team\n"));
        let text = text.replace("# **", "**");
        for path in &paths {
            assert!(crate::codeowners::owns(&text, path, true), "{path}");
        }
    }

    #[test]
    fn codeowners_without_a_factory_is_generic() {
        let text = codeowners(None);
        assert!(text.contains("# /docs/adr/ @your-team\n"));
        assert!(text.lines().all(|l| l.starts_with('#')), "{text}");
    }

    #[test]
    fn uncommented_example_lines_give_owners() {
        let paths = vec!["config/lint/**".to_string(), ".github/**".to_string()];
        let text = codeowners(Some(&paths)).replace("# /", "/");
        for path in &paths {
            assert!(crate::codeowners::owns(&text, path, true), "{path}");
        }
    }
}
