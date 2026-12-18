//! Fixtures: a copy of the profile's example factory, local git repositories standing in for
//! GitHub, and empty product repositories, all under the target's temp dir.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use claude_code::Options;
use serde_json::Value;

pub fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../profile/spec/open-factory-profile/examples/flock-factory")
}

/// A fresh, empty directory.
pub fn temp(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "claude-code-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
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

pub fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

pub fn read(dir: &Path, file: &str) -> String {
    fs::read_to_string(dir.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

pub fn json(dir: &Path, file: &str) -> Value {
    serde_json::from_str(&read(dir, file)).unwrap()
}

/// Replace every occurrence of `from` in `file`, which must hold at least one.
pub fn edit(dir: &Path, file: &str, from: &str, to: &str) {
    let text = read(dir, file);
    assert!(text.contains(from), "`{from}` must occur in {file}");
    fs::write(dir.join(file), text.replace(from, to)).unwrap();
}

/// The example factory without `x-skill-sources`, so it needs no repository at all.
pub fn factory_without_sources() -> PathBuf {
    let dir = temp("factory");
    copy_tree(&example(), &dir);
    let text = read(&dir, "factory.yaml");
    let start = text.find("# Downloaded skills").unwrap();
    let end = text.find("x-learning:").unwrap();
    fs::write(
        dir.join("factory.yaml"),
        format!("{}{}", &text[..start], &text[end..]),
    )
    .unwrap();
    dir
}

pub fn load(dir: &Path) -> profile::Factory {
    let loaded = profile::load(dir);
    let rendered: Vec<String> = loaded.diagnostics.iter().map(|d| d.to_string()).collect();
    assert_eq!(rendered, Vec::<String>::new());
    loaded.factory.unwrap()
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A git repository standing in for a skill source.
pub struct SourceRepo {
    pub dir: PathBuf,
}

impl SourceRepo {
    pub fn new(name: &str) -> Self {
        let dir = temp(name);
        git(&dir, &["init", "-q"]);
        SourceRepo { dir }
    }

    /// Writes a skill (its `SKILL.md` with this description, plus one extra file) at `path`.
    pub fn skill(&self, path: &str, description: &str) -> &Self {
        let name = path.rsplit('/').next().unwrap();
        write(
            &self.dir,
            &format!("{path}/SKILL.md"),
            &format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n"),
        );
        write(
            &self.dir,
            &format!("{path}/reference/notes.md"),
            &format!("notes for {name}\n"),
        );
        self
    }

    pub fn commit(&self, message: &str) -> String {
        git(&self.dir, &["add", "-A"]);
        git(&self.dir, &["commit", "-q", "--allow-empty", "-m", message]);
        git(&self.dir, &["rev-parse", "HEAD"])
    }
}

/// Options with a fresh cache and `github:<owner>/<name>` mapped to local repositories.
pub fn options(repos: BTreeMap<String, PathBuf>) -> Options {
    Options {
        cache_dir: temp("cache"),
        locate: Box::new(move |repo: &str| {
            repos
                .get(repo)
                .map(|p| p.display().to_string())
                .ok_or_else(|| format!("no test repository for {repo}"))
        }),
        claude_code: None,
    }
}

pub fn no_sources() -> Options {
    options(BTreeMap::new())
}

/// The fixture's three skill sources, served locally: every included skill, at a first commit
/// (which the factory pins), then a second commit that changes every description.
pub struct FixtureSources {
    pub factory: PathBuf,
    pub repos: BTreeMap<String, PathBuf>,
}

pub fn fixture_with_sources() -> FixtureSources {
    let factory = temp("factory");
    copy_tree(&example(), &factory);
    let sources: [(&str, &str, &[&str], bool); 3] = [
        (
            "github:mattpocock/skills",
            "61703f8f71d668e40369940cc95e0d758d02e67b",
            &[
                "engineering/grill-with-docs",
                "engineering/to-tickets",
                "engineering/domain-modeling",
                "engineering/tdd",
                "engineering/implement",
                "engineering/diagnosing-bugs",
                "engineering/code-review",
                "engineering/retro",
            ],
            true,
        ),
        (
            "github:obra/superpowers",
            "522986dabe61efd8bee711a6ffe30df679cf6195",
            &[
                "verification-before-completion",
                "systematic-debugging",
                "receiving-code-review",
            ],
            false,
        ),
        (
            "github:Kotlin/kotlin-agent-skills",
            "698af2dc51df8052a29284f14e6494805c23989d",
            &["kotlin-backend-jpa-entity-mapping"],
            true,
        ),
    ];
    let mut repos = BTreeMap::new();
    for (repo, pinned, includes, under_skills) in sources {
        let source = SourceRepo::new("source");
        let root = if under_skills { "skills/" } else { "" };
        for include in includes {
            source.skill(&format!("{root}{include}"), &format!("{include}, first"));
        }
        let first = source.commit("first");
        for include in includes {
            source.skill(&format!("{root}{include}"), &format!("{include}, second"));
        }
        source.commit("second");
        edit(&factory, "factory.yaml", pinned, &first);
        repos.insert(repo.to_string(), source.dir.clone());
    }
    FixtureSources { factory, repos }
}

/// Every file under `dir`, relative, with its bytes.
pub fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    walk(dir, dir, &mut files);
    files
}

fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(root, &path, files);
        } else {
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            files.insert(relative, fs::read(&path).unwrap());
        }
    }
}
