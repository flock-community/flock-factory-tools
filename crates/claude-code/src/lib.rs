//! Claude Code integration (DESIGN §4): `sync` turns a factory into the files headless workers
//! and the control room need in a product repository, and [`ClaudeLauncher`] starts each worker
//! from them.

mod control;
mod error;
mod launcher;
mod lock;
mod pattern;
mod sign_in;
mod skills;
mod validate;
mod worker;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use profile::Factory;

pub use control::{CONTROL_HOOKS, protected_paths};
pub use error::Error;
pub use launcher::{
    ClaudeLauncher, Installed, Limits, SIGN_IN, SyncedWriteRules, WORKER_ENV, check_version,
    provider_hosts, read_result,
};
pub use lock::{
    SyncLock, lay_over, locked_files, read_lock, recorded_factory_path, run_files, verify,
    verify_worker,
};
pub use pattern::{WritePolicy, matches, write_pattern};
pub use sign_in::{Keychain, SignIn};
pub use worker::{RUNTIME_DENY, WORK_RM_ALLOW};

use error::io;

/// The Claude Code version the generated files were checked against (DESIGN §4).
pub const CLAUDE_CODE_VERSION: &str = "2.1.352";

/// What `sync` would refuse in the factory's hook folders and worker models, one message each.
/// `factory validate` reports them too, so a factory fails before any sync.
pub fn validate(factory: &Factory) -> Vec<String> {
    validate::factory(factory)
}

/// Where repo `x` of `x-skill-sources` is fetched from: a git URL or a local path.
pub type Locate = Box<dyn Fn(&str) -> Result<String, String>>;

/// How `sync` reaches skill sources.
pub struct Options {
    /// Fetched source trees, by repo and commit.
    pub cache_dir: PathBuf,
    /// Maps a `repo` value to something `git fetch` accepts; tests point it at local repositories.
    pub locate: Locate,
    /// The Claude Code version `check_version` found, for the lock; `None` records
    /// [`CLAUDE_CODE_VERSION`].
    pub claude_code: Option<String>,
}

impl Options {
    /// The default cache (`$XDG_CACHE_HOME/flock-factory/skills`, else
    /// `~/.cache/flock-factory/skills`) and GitHub.
    pub fn from_env() -> Result<Self, Error> {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|home| PathBuf::from(home).join(".cache"))
            })
            .ok_or_else(|| {
                Error::Io(
                    "neither XDG_CACHE_HOME nor HOME is set; no place for the skill cache".into(),
                )
            })?;
        Ok(Options {
            cache_dir: base.join("flock-factory").join("skills"),
            locate: Box::new(github),
            claude_code: None,
        })
    }
}

/// `github:<owner>/<name>` → its HTTPS clone URL.
pub fn github(repo: &str) -> Result<String, String> {
    let path = repo
        .strip_prefix("github:")
        .ok_or_else(|| format!("`{repo}`: only github:<owner>/<name> sources are supported"))?;
    let mut parts = path.split('/');
    let valid = |s: Option<&str>| {
        s.is_some_and(|s| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
    };
    if !(valid(parts.next()) && valid(parts.next()) && parts.next().is_none()) {
        return Err(format!("`{repo}` is not github:<owner>/<name>"));
    }
    Ok(format!("https://github.com/{path}.git"))
}

/// Each worker's own skills that it doesn't require, by worker: from the tree alone, so nothing is
/// fetched. The shared ones are left out, as they are not given to one worker on purpose.
pub fn on_offer(factory: &Factory) -> Vec<(String, Vec<String>)> {
    let mut ignored = Vec::new();
    let sources = skills::sources(factory, &mut ignored);
    let local = skills::local(factory, &mut ignored).unwrap_or_default();
    let mut found = Vec::new();
    for worker in factory.workers.values() {
        let own = skills::Scope::Worker(worker.name.clone());
        let downloaded = sources
            .iter()
            .filter(|s| s.scope == own)
            .flat_map(|s| s.include.iter().map(|i| skills::skill_name(i).to_string()));
        let written = local
            .iter()
            .filter(|(scope, _)| *scope == own)
            .map(|(_, skill)| skill.name.clone());
        let names: BTreeSet<String> = downloaded
            .chain(written)
            .filter(|name| !worker.required_skills.contains(name))
            .collect();
        if !names.is_empty() {
            found.push((worker.name.clone(), names.into_iter().collect()));
        }
    }
    found
}

/// What a sync did, as paths relative to the product repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Every file sync wrote (or found already correct, for `.claude/settings.json`), sorted.
    pub written: Vec<String>,
    /// The files whose bytes this sync changed or created, the committed record too, sorted:
    /// what a person has to look at and commit. Empty when nothing changed.
    pub changed: Vec<String>,
    /// Files an earlier sync wrote that the factory no longer has.
    pub removed: Vec<String>,
    /// Skill sources fetched now, as `repo@commit`; cached ones aren't listed.
    pub fetched: Vec<String>,
}

const SETTINGS: &str = ".claude/settings.json";

/// Writes every worker's files, the skills, the control room and the two records,
/// `.claude/factory.json` and `.factory/sync.lock`, into `product_repo`. Nothing is written
/// when the factory is invalid or a source can't be fetched.
pub fn sync(factory: &Factory, product_repo: &Path, options: &Options) -> Result<Report, Error> {
    if !product_repo.is_dir() {
        return Err(Error::Io(format!(
            "{}: not a directory",
            product_repo.display()
        )));
    }
    let factory_root = fs::canonicalize(&factory.root).map_err(|e| io(&factory.root, e))?;

    let mut problems = validate::factory(factory);
    let sources = skills::sources(factory, &mut problems);
    skills::source_clashes(&sources, &mut problems);
    let local = skills::local(factory, &mut problems)?;
    let owned = lock::owned(product_repo);
    let mut names: BTreeSet<String> = local.iter().map(|(_, s)| s.name.clone()).collect();
    for source in &sources {
        names.extend(
            source
                .include
                .iter()
                .map(|i| skills::skill_name(i).to_string()),
        );
    }
    for name in &names {
        let dir = format!(".claude/skills/{name}/");
        if product_repo.join(&dir).exists() && !owned.iter().any(|p| p.starts_with(&dir)) {
            problems.push(format!(
                "{dir} exists and wasn't written by sync; remove or rename it, or the factory's skill `{name}`"
            ));
        }
    }
    let settings_path = product_repo.join(SETTINGS);
    let existing = match fs::read_to_string(&settings_path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(io(&settings_path, error)),
    };
    let deny = control::deny_rules(&protected_paths(factory));
    let control_settings =
        control::settings(existing.as_deref(), &deny, &lock::owned_deny(product_repo))
            .map_err(|problem| problems.push(format!("{SETTINGS}: {problem}")))
            .ok();
    if !problems.is_empty() {
        return Err(Error::Invalid(problems));
    }

    let mut fetched = Vec::new();
    let plan = skills::plan(local, &sources, options, &mut fetched)?;

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for worker in factory.workers.values() {
        let dir = format!(".factory/workers/{}", worker.name);
        let settings = worker::settings(factory, worker);
        let launch = worker::launch(worker, &settings);
        let listed: Vec<worker::Listed> = plan
            .listed(&worker.name)
            .into_iter()
            .filter(|name| !worker.required_skills.contains(name))
            .map(|name| worker::Listed {
                description: plan.skills[&name].description(),
                name,
            })
            .collect();
        let required: Vec<(String, String)> = worker
            .required_skills
            .iter()
            .map(|name| (name.clone(), plan.skills[name].text()))
            .collect();
        files.insert(format!("{dir}/settings.json"), canonical_json(&settings));
        files.insert(format!("{dir}/worker.json"), canonical_json(&launch));
        files.insert(
            format!("{dir}/mcp.json"),
            canonical_json(&worker::mcp(factory, worker)),
        );
        files.insert(
            format!("{dir}/prompt.md"),
            worker::prompt(worker, &required, &listed).into_bytes(),
        );
    }
    for skill in plan.skills.values() {
        for (path, bytes) in &skill.files {
            files.insert(
                format!(".claude/skills/{}/{path}", skill.name),
                bytes.clone(),
            );
        }
    }
    files.insert(
        ".claude/commands/factory.md".to_string(),
        control::FACTORY_COMMAND.as_bytes().to_vec(),
    );
    files.insert(
        ".claude/commands/factory-doctor.md".to_string(),
        control::DOCTOR_COMMAND.as_bytes().to_vec(),
    );
    files.insert(
        ".claude/commands/gate.md".to_string(),
        control::GATE_COMMAND.as_bytes().to_vec(),
    );

    let mut hashes: Map<String, Value> = files
        .iter()
        .map(|(path, bytes)| (path.clone(), Value::String(lock::sha256_hex(bytes))))
        .collect();
    let control_settings = control_settings.expect("a refused settings file is a problem above");
    hashes.insert(
        SETTINGS.to_string(),
        lock::sha256_hex(control_settings.text.as_bytes()).into(),
    );

    let mut source_commits: Vec<Value> = Vec::new();
    for source in &sources {
        let entry = json!({ "repo": source.repo, "commit": source.commit });
        if !source_commits.contains(&entry) {
            source_commits.push(entry);
        }
    }
    // Committed, so nothing in it may differ between machines: no path, no installed version.
    let (claude, local): (Map<String, Value>, Map<String, Value>) = hashes
        .into_iter()
        .partition(|(path, _)| path.starts_with(".claude/"));
    let record = json!({
        "factory": { "name": factory.name, "version": factory.version },
        "skillSources": source_commits,
        "settingsDeny": control_settings.owned_deny,
        "files": claude,
    });
    let lock = json!({
        "factory": {
            "name": factory.name,
            "version": factory.version,
            "path": factory_root.to_string_lossy(),
        },
        "claudeCode": options.claude_code.as_deref().unwrap_or(CLAUDE_CODE_VERSION),
        "claudeCodeCheckedAgainst": CLAUDE_CODE_VERSION,
        "files": local,
    });

    // From here on the tree changes. The pending list goes first and away last, so a sync that
    // stops halfway leaves nothing `verify` accepts; the old records stay until the new ones are
    // written, so the next sync still knows which files and deny rules were sync's.
    let pending: Vec<&String> = owned.iter().chain(files.keys()).collect();
    write(
        product_repo,
        lock::PENDING,
        &canonical_json(&json!(pending)),
    )?;
    let mut removed = Vec::new();
    for path in &owned {
        if !files.contains_key(path) && product_repo.join(path).is_file() {
            remove_file(product_repo, path)?;
            prune(product_repo, path);
            removed.push(path.clone());
        }
    }
    let mut changed = Vec::new();
    let differs =
        |path: &str, bytes: &[u8]| fs::read(product_repo.join(path)).ok().as_deref() != Some(bytes);
    for (path, bytes) in &files {
        if differs(path, bytes) {
            changed.push(path.clone());
        }
        write(product_repo, path, bytes)?;
    }
    if control_settings.changed {
        changed.push(SETTINGS.to_string());
        write(product_repo, SETTINGS, control_settings.text.as_bytes())?;
    }
    let record = canonical_json(&record);
    if differs(lock::RECORD, &record) {
        changed.push(lock::RECORD.to_string());
    }
    write(product_repo, lock::RECORD, &record)?;
    write(product_repo, lock::LOCK, &canonical_json(&lock))?;
    remove_file(product_repo, lock::PENDING)?;

    let mut written: Vec<String> = files.into_keys().collect();
    written.push(SETTINGS.to_string());
    written.sort();
    changed.sort();
    Ok(Report {
        written,
        changed,
        removed,
        fetched,
    })
}

/// A worker's synced directory: `<product-repo>/.factory/workers/<name>`.
pub fn worker_dir(product_repo: &Path, worker: &str) -> PathBuf {
    product_repo.join(".factory/workers").join(worker)
}

/// Pretty JSON with every object's keys sorted and a trailing newline, so the same input always
/// gives the same bytes.
fn canonical_json(value: &Value) -> Vec<u8> {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                Value::Object(
                    keys.into_iter()
                        .map(|k| (k.clone(), sorted(&map[k])))
                        .collect(),
                )
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    let mut text = serde_json::to_string_pretty(&sorted(value)).expect("a Value always serializes");
    text.push('\n');
    text.into_bytes()
}

fn write(root: &Path, relative: &str, bytes: &[u8]) -> Result<(), Error> {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
    }
    fs::write(&path, bytes).map_err(|e| io(&path, e))
}

fn remove_file(root: &Path, relative: &str) -> Result<(), Error> {
    let path = root.join(relative);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io(&path, error)),
    }
}

/// Removes the directories a removed file leaves empty, up to sync's own top directories.
fn prune(root: &Path, relative: &str) {
    let stops = [".claude/skills", ".claude/commands", ".factory/workers"];
    let mut dir = Path::new(relative).parent();
    while let Some(d) = dir {
        let shown = d.to_string_lossy();
        if shown.is_empty() || stops.contains(&shown.as_ref()) {
            break;
        }
        if fs::remove_dir(root.join(d)).is_err() {
            break;
        }
        dir = d.parent();
    }
}
