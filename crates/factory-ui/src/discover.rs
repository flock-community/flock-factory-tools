//! Which product repositories and factories there are.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// A repository that a factory works in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Product {
    /// Its name in the page's address: letters, digits, `.`, `_` and `-`.
    pub id: String,
    /// Its directory's name.
    pub name: String,
    /// Its main checkout.
    pub repo: PathBuf,
}

/// Where to look.
#[derive(Debug, Clone)]
pub struct Roots {
    /// Shown whatever they hold: a person named them.
    named: Vec<PathBuf>,
    /// Directories whose children are looked at.
    around: Vec<PathBuf>,
}

impl Roots {
    /// The named repositories, or without any what is found from `here`: its repository and the
    /// ones beside it, or, outside a repository, the ones in it.
    pub fn new(here: &Path, named: &[PathBuf]) -> Result<Roots, String> {
        if named.is_empty() {
            let around = match runtime::product_repo(here) {
                Ok(repo) => repo.parent().map(Path::to_path_buf),
                Err(_) => Some(here.to_path_buf()),
            };
            return Ok(Roots {
                named: Vec::new(),
                around: around.into_iter().collect(),
            });
        }
        let mut repos = Vec::new();
        for path in named {
            let path = here.join(path);
            if !path.is_dir() {
                return Err(format!("{} is no directory", path.display()));
            }
            // Without git a copied `.factory` can still be looked at.
            let repo = runtime::product_repo(&path).or_else(|_| fs::canonicalize(&path));
            repos.push(repo.map_err(|e| format!("{}: {e}", path.display()))?);
        }
        Ok(Roots {
            named: repos,
            around: Vec::new(),
        })
    }

    /// The products there are now.
    pub fn products(&self) -> Vec<Product> {
        let found = self
            .around
            .iter()
            .flat_map(|dir| children(dir))
            .filter(|dir| dir.join(".factory").is_dir());
        let mut repos: Vec<PathBuf> = Vec::new();
        for repo in self.named.iter().cloned().chain(found) {
            if !repos.contains(&repo) {
                repos.push(repo);
            }
        }
        let mut ids = BTreeSet::new();
        repos
            .into_iter()
            .map(|repo| {
                let name = repo.file_name().unwrap_or_default().to_string_lossy();
                let id = unique(slug(&name), &mut ids);
                Product {
                    id,
                    name: name.into_owned(),
                    repo,
                }
            })
            .collect()
    }

    /// The directories beside the products that hold a `factory.yaml`.
    pub fn factories(&self) -> Vec<PathBuf> {
        let beside = self.named.iter().filter_map(|repo| repo.parent());
        let dirs: BTreeSet<&Path> = self
            .around
            .iter()
            .map(PathBuf::as_path)
            .chain(beside)
            .collect();
        dirs.into_iter()
            .flat_map(children)
            .filter(|dir| dir.join("factory.yaml").is_file())
            .collect()
    }
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut found: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
    found.retain(|path| path.is_dir());
    found.sort();
    found
}

/// `name` as a part of the page's address.
pub(crate) fn slug(name: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let text: String = name
        .chars()
        .map(|c| if plain(c) { c } else { '-' })
        .collect();
    if text.is_empty() {
        "-".to_string()
    } else {
        text
    }
}

pub(crate) fn unique(wanted: String, taken: &mut BTreeSet<String>) -> String {
    let mut id = wanted.clone();
    let mut n = 2;
    while !taken.insert(id.clone()) {
        id = format!("{wanted}-{n}");
        n += 1;
    }
    id
}
