//! Skills: the factory's own, each worker's, and `x-skill-sources` (profile §6) fetched with git
//! at their pinned commit into a cache.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use profile::Factory;

use crate::Options;
use crate::error::{Error, io};
use crate::lock::sha256_hex;

/// Where a skill belongs: listed in every worker's prompt, or in one worker's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Scope {
    Shared,
    Worker(String),
}

/// One skill directory, read into memory.
pub(crate) struct Skill {
    pub name: String,
    /// Relative to the skill directory, `/`-separated, sorted.
    pub files: Vec<(String, Vec<u8>)>,
}

impl Skill {
    pub fn description(&self) -> String {
        self.files
            .iter()
            .find(|(path, _)| path == "SKILL.md")
            .map(|(_, bytes)| description(&String::from_utf8_lossy(bytes)))
            .unwrap_or_default()
    }

    /// `SKILL.md` without its frontmatter: what a worker that requires the skill reads.
    pub fn text(&self) -> String {
        let all = self
            .files
            .iter()
            .find(|(path, _)| path == "SKILL.md")
            .map(|(_, bytes)| String::from_utf8_lossy(bytes).replace("\r\n", "\n"))
            .unwrap_or_default();
        let body = all
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---\n"))
            .map_or(all.as_str(), |(_, body)| body);
        body.trim().to_string()
    }
}

/// One checked `x-skill-sources` entry.
pub(crate) struct Source {
    pub index: usize,
    pub repo: String,
    pub commit: String,
    pub include: Vec<String>,
    pub scope: Scope,
}

impl Source {
    fn label(&self) -> String {
        format!(
            "x-skill-sources[{}] ({}@{})",
            self.index, self.repo, self.commit
        )
    }
}

/// The skills that will be written, and which names each worker's prompt lists: its own, then
/// the shared ones.
pub(crate) struct Plan {
    pub skills: BTreeMap<String, Skill>,
    pub by_worker: BTreeMap<String, Vec<String>>,
    pub shared: Vec<String>,
}

impl Plan {
    /// The names a worker's prompt lists, its own first, each once.
    pub fn listed(&self, worker: &str) -> Vec<String> {
        let mut names: Vec<String> = self.by_worker.get(worker).cloned().unwrap_or_default();
        for name in &self.shared {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }
}

/// Checks `x-skill-sources`, which the loader passes on unchecked.
pub(crate) fn sources(factory: &Factory, problems: &mut Vec<String>) -> Vec<Source> {
    let mut sources = Vec::new();
    let Some(value) = &factory.skill_sources else {
        return sources;
    };
    let Some(entries) = value.as_array() else {
        problems.push("x-skill-sources: must be a list".to_string());
        return sources;
    };
    for (index, entry) in entries.iter().enumerate() {
        let at = format!("x-skill-sources[{index}]");
        let before = problems.len();
        let repo = entry["repo"].as_str().unwrap_or_default();
        if repo.is_empty() {
            problems.push(format!(
                "{at}: `repo` must be a string like github:<owner>/<name>"
            ));
        }
        let commit = entry["commit"].as_str().unwrap_or_default();
        let full_sha = commit.len() == 40
            && commit
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !full_sha {
            problems.push(format!(
                "{at}: `commit` must be a full 40-character lowercase SHA, not `{commit}`"
            ));
        }
        let include: Vec<String> = match entry["include"].as_array() {
            Some(list) if !list.is_empty() => list
                .iter()
                .map(|v| v.as_str().unwrap_or_default().to_string())
                .collect(),
            _ => {
                problems.push(format!("{at}: `include` must be a non-empty list of paths"));
                Vec::new()
            }
        };
        for path in &include {
            let ok = !path.is_empty()
                && !path.starts_with('/')
                && !path
                    .split('/')
                    .any(|s| s == ".." || s == "." || s.is_empty());
            if !ok {
                problems.push(format!(
                    "{at}: include `{path}` must be a relative path to a skill directory"
                ));
            }
        }
        let scope = match entry["into"].as_str() {
            Some("shared") => Some(Scope::Shared),
            Some(into) => match into.strip_prefix("worker:") {
                Some(name) if factory.workers.contains_key(name) => {
                    Some(Scope::Worker(name.to_string()))
                }
                _ => None,
            },
            None => None,
        };
        if scope.is_none() {
            problems.push(format!(
                "{at}: `into` must be `shared` or `worker:<name>` naming a worker of this factory"
            ));
        }
        if problems.len() == before
            && let Some(scope) = scope
        {
            sources.push(Source {
                index,
                repo: repo.to_string(),
                commit: commit.to_string(),
                include,
                scope,
            });
        }
    }
    sources
}

/// The factory's own skills: `skills/*` (shared) and `workers/<name>/skills/*`.
pub(crate) fn local(
    factory: &Factory,
    problems: &mut Vec<String>,
) -> Result<Vec<(Scope, Skill)>, Error> {
    let mut found = Vec::new();
    let mut places = vec![(Scope::Shared, factory.root.join("skills"))];
    for name in factory.workers.keys() {
        places.push((
            Scope::Worker(name.clone()),
            factory.root.join("workers").join(name).join("skills"),
        ));
    }
    for (scope, place) in places {
        if !place.is_dir() {
            continue;
        }
        for dir in sorted_entries(&place)? {
            if !dir.is_dir() {
                continue;
            }
            let shown = dir
                .strip_prefix(&factory.root)
                .unwrap_or(&dir)
                .display()
                .to_string();
            if !dir.join("SKILL.md").is_file() {
                problems.push(format!("{shown}: a skill directory needs a SKILL.md"));
                continue;
            }
            match read_skill(&dir) {
                Ok(skill) => found.push((scope.clone(), skill)),
                Err(problem) => problems.push(format!("{shown}: {problem}")),
            }
        }
    }
    let mut seen: BTreeMap<String, &Scope> = BTreeMap::new();
    for (scope, skill) in &found {
        if let Some(other) = seen.insert(skill.name.clone(), scope) {
            // Valid OFS, refused for what this tool writes: one directory per repository.
            let ofs = match other {
                Scope::Shared => "gives the worker's copy precedence for that worker",
                Scope::Worker(_) => "gives each worker its own",
            };
            problems.push(format!(
                "skill `{}` is in {} and in {}: OFS {ofs}, but these tools write every skill to the one .claude/skills/ all workers share, so they cannot; rename one of the two",
                skill.name,
                place_name(other),
                place_name(scope)
            ));
        }
    }
    Ok(found)
}

/// Two sources providing the same name would overwrite each other in `.claude/skills/`.
pub(crate) fn source_clashes(sources: &[Source], problems: &mut Vec<String>) {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for source in sources {
        for include in &source.include {
            let name = skill_name(include);
            match seen.get(name) {
                Some(&other) if other != source.index => problems.push(format!(
                    "skill `{name}` comes from both x-skill-sources[{other}] and x-skill-sources[{}]",
                    source.index
                )),
                Some(_) => problems.push(format!(
                    "x-skill-sources[{}]: skill `{name}` is included twice",
                    source.index
                )),
                None => {
                    seen.insert(name, source.index);
                }
            }
        }
    }
}

pub(crate) fn skill_name(include: &str) -> &str {
    include.rsplit('/').next().unwrap_or(include)
}

/// Every source's skills, fetched if they aren't cached yet; then the local ones on top.
pub(crate) fn plan(
    local: Vec<(Scope, Skill)>,
    sources: &[Source],
    options: &Options,
    fetched: &mut Vec<String>,
) -> Result<Plan, Error> {
    let mut skills = BTreeMap::new();
    let mut by_worker: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut shared = Vec::new();
    for source in sources {
        let tree = fetch(source, options, fetched)?;
        // Profile §6: the source's skill root is `skills/` when present, else the repo root.
        let root = if tree.join("skills").is_dir() {
            tree.join("skills")
        } else {
            tree
        };
        for include in &source.include {
            let dir = root.join(include);
            if !dir.join("SKILL.md").is_file() {
                return Err(Error::Source(format!(
                    "{}: include `{include}` has no SKILL.md at that commit",
                    source.label()
                )));
            }
            let skill = read_skill(&dir)
                .map_err(|p| Error::Source(format!("{}: {include}: {p}", source.label())))?;
            match &source.scope {
                Scope::Worker(worker) => by_worker
                    .entry(worker.clone())
                    .or_default()
                    .push(skill.name.clone()),
                Scope::Shared => shared.push(skill.name.clone()),
            }
            skills.insert(skill.name.clone(), skill);
        }
    }
    // A local skill with the same name wins (profile §6); a downloaded skill's place in a worker's
    // prompt stays, because the source put it there.
    for (scope, skill) in local {
        match &scope {
            Scope::Worker(worker) => by_worker
                .entry(worker.clone())
                .or_default()
                .push(skill.name.clone()),
            Scope::Shared => shared.push(skill.name.clone()),
        }
        skills.insert(skill.name.clone(), skill);
    }
    for names in by_worker.values_mut().chain([&mut shared]) {
        names.sort();
        names.dedup();
    }
    Ok(Plan {
        skills,
        by_worker,
        shared,
    })
}

fn place_name(scope: &Scope) -> String {
    match scope {
        Scope::Shared => "skills/".to_string(),
        Scope::Worker(name) => format!("workers/{name}/skills/"),
    }
}

fn read_skill(dir: &Path) -> Result<Skill, String> {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut files = Vec::new();
    collect(dir, "", &mut files)?;
    files.sort();
    Ok(Skill { name, files })
}

fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = format!("{prefix}{name}");
        let kind = entry.file_type().map_err(|e| format!("{relative}: {e}"))?;
        if kind.is_symlink() {
            // A link could point anywhere on this machine; its target would land in the repo.
            return Err(format!(
                "{relative} is a symbolic link; skills hold plain files only"
            ));
        } else if kind.is_dir() {
            collect(&entry.path(), &format!("{relative}/"), files)?;
        } else {
            let bytes = fs::read(entry.path()).map_err(|e| format!("{relative}: {e}"))?;
            files.push((relative, bytes));
        }
    }
    Ok(())
}

fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| io(dir, e))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    Ok(entries)
}

/// The source's tree at its commit, from the cache or fetched into it. The cache holds plain
/// files, keyed by repo and commit; a commit is immutable, so a cached one is never fetched again.
fn fetch(source: &Source, options: &Options, fetched: &mut Vec<String>) -> Result<PathBuf, Error> {
    let repo_dir = options.cache_dir.join(cache_key(&source.repo));
    let tree = repo_dir.join(&source.commit);
    if tree.is_dir() {
        return Ok(tree);
    }
    let fail = |detail: String| Error::Source(format!("{}: {detail}", source.label()));
    let location = (options.locate)(&source.repo).map_err(fail)?;
    // Fetched under a temporary name and renamed when complete, so an interrupted fetch never
    // looks cached.
    let partial = repo_dir.join(format!("{}.partial-{}", source.commit, std::process::id()));
    let _ = fs::remove_dir_all(&partial);
    fs::create_dir_all(&partial).map_err(|e| io(&partial, e))?;
    let result = (|| {
        git(&partial, &["init", "-q"])?;
        git(
            &partial,
            &[
                "fetch",
                "-q",
                "--depth",
                "1",
                "--no-tags",
                &location,
                &source.commit,
            ],
        )
        .map_err(|e| format!("cannot fetch commit {} from {location}: {e}", source.commit))?;
        git(&partial, &["checkout", "-q", "--detach", "FETCH_HEAD"])?;
        let head = git(&partial, &["rev-parse", "HEAD"])?;
        if head.trim() != source.commit {
            return Err(format!("fetched {} instead", head.trim()));
        }
        fs::remove_dir_all(partial.join(".git")).map_err(|e| e.to_string())
    })();
    if let Err(detail) = result {
        let _ = fs::remove_dir_all(&partial);
        return Err(fail(detail));
    }
    if fs::rename(&partial, &tree).is_err() {
        // Another sync finished the same commit first; its tree is identical.
        let _ = fs::remove_dir_all(&partial);
        if !tree.is_dir() {
            return Err(fail(format!(
                "cannot move the fetched tree to {}",
                tree.display()
            )));
        }
    }
    fetched.push(format!("{}@{}", source.repo, source.commit));
    Ok(tree)
}

fn cache_key(repo: &str) -> String {
    let readable: String = repo
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    // The readable part alone could map two repos to one directory.
    format!("{readable}-{}", &sha256_hex(repo.as_bytes())[..12])
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        // A missing or private repository must fail, not wait for a password.
        .env("GIT_TERMINAL_PROMPT", "0");
    // An outer git (a hook, say) may have set these; the fetch must use its own directory.
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
    ] {
        command.env_remove(variable);
    }
    let output = command
        .output()
        .map_err(|e| format!("cannot run `git` ({e}); install git or put it on the PATH"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `description` from a `SKILL.md` frontmatter, on one line. Only the shapes skills use: a plain,
/// quoted or block scalar at the top level.
pub(crate) fn description(text: &str) -> String {
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return String::new();
    }
    let front: Vec<&str> = lines.take_while(|l| l.trim_end() != "---").collect();
    let Some(start) = front.iter().position(|l| l.starts_with("description:")) else {
        return String::new();
    };
    let value = front[start]["description:".len()..].trim();
    let text = if value.is_empty() || value.starts_with('>') || value.starts_with('|') {
        front[start + 1..]
            .iter()
            .take_while(|l| l.is_empty() || l.starts_with(' ') || l.starts_with('\t'))
            .map(|l| l.trim())
            .collect::<Vec<_>>()
            .join(" ")
    } else if value.starts_with('"') {
        serde_json::from_str::<Value>(value)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| value.trim_matches('"').to_string())
    } else if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        inner.replace("''", "'")
    } else {
        value.to_string()
    };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
