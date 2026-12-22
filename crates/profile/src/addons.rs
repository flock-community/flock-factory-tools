//! Product add-ons (Open Factory Profile §9): the files a product adds to the factory's prompts,
//! read from a list of paths and bytes so that a commit, a worktree and a run's own copy are
//! read alike.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::{Map, Value};

use crate::codeowners::owns;
use crate::model::Factory;
use crate::schema;
use crate::yaml;

/// OFS's role names; a worker without a role is `custom`.
pub const ROLES: [&str; 7] = [
    "foreman",
    "triage",
    "spec",
    "implement",
    "review",
    "verify",
    "custom",
];

/// Characters of a lesson's or a guide's text.
pub const TEXT_CAP: usize = 600;
/// Characters of an example's text.
pub const EXAMPLE_CAP: usize = 3000;
/// Accepted add-ons in one place.
pub const PLACE_CAP: usize = 10;

/// The closed set of kinds, in the order a place gives them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Standing guidance a person writes.
    Guide,
    /// Learned from a run.
    Lesson,
    /// Something to show, not to obey.
    Example,
}

impl Kind {
    /// The kind as a file name starts with it.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Guide => "guide",
            Kind::Lesson => "lesson",
            Kind::Example => "example",
        }
    }

    fn from_word(word: &str) -> Option<Kind> {
        [Kind::Guide, Kind::Lesson, Kind::Example]
            .into_iter()
            .find(|kind| kind.word() == word)
    }

    fn cap(self) -> usize {
        match self {
            Kind::Example => EXAMPLE_CAP,
            Kind::Guide | Kind::Lesson => TEXT_CAP,
        }
    }
}

/// `status` in an add-on's header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Proposed in a run; not loaded.
    Proposed,
    /// Loaded at every stage start it applies to.
    Accepted,
    /// Kept as a file so its number is never reused; not loaded.
    Retired,
}

/// Where an add-on applies, broad to narrow.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Place {
    /// `roles/<workerRole>/`.
    Role(String),
    /// `workers/<worker>/`.
    Worker(String),
    /// `stages/<stage>/`, or `stages/<scope>/<stage>/` in a nested scope.
    Stage(String),
}

impl Place {
    /// The place's folder under the add-on folder `root`.
    pub fn folder(&self, root: &str) -> String {
        match self {
            Place::Role(name) => format!("{root}/roles/{name}"),
            Place::Worker(name) => format!("{root}/workers/{name}"),
            Place::Stage(name) => format!("{root}/stages/{name}"),
        }
    }
}

/// One add-on file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addon {
    /// From the product repository's root.
    pub path: String,
    /// Its place.
    pub place: Place,
    /// Its kind, from the file name.
    pub kind: Kind,
    /// Its number, from the file name.
    pub number: u64,
    /// `status`.
    pub status: Status,
    /// `run`: a lesson's source run.
    pub run: Option<String>,
    /// `ticket`: that run's ticket, when it had one.
    pub ticket: Option<String>,
    /// The text after the header, trimmed.
    pub text: String,
}

/// A rule an add-on folder breaks: the file or folder, and the rule in words.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Break {
    /// From the product repository's root.
    pub path: String,
    /// What is wrong.
    pub rule: String,
}

impl Break {
    fn new(path: &str, rule: impl Into<String>) -> Break {
        Break {
            path: path.to_string(),
            rule: rule.into(),
        }
    }
}

impl fmt::Display for Break {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.rule)
    }
}

/// The add-on folder of `factory` read from `files` (paths from the repository root, with their
/// bytes; paths outside the folder are left alone), by every rule of profile §9. `codeowners`
/// is the text of the `CODEOWNERS` file that counts, if any. Every break is returned, sorted;
/// none is skipped, since an add-on skipped without a word looks the same as one that didn't
/// help. A factory without `x-addons` has none.
pub fn read(
    factory: &Factory,
    files: &[(String, Vec<u8>)],
    codeowners: Option<&str>,
) -> Result<Vec<Addon>, Vec<Break>> {
    read_with(factory, files, Some(codeowners))
}

/// A run's own copy of its accepted add-ons, which `run start` read by every rule: only the
/// rules of each file and its place are applied again, since `CODEOWNERS` isn't kept.
pub fn read_kept(factory: &Factory, files: &[(String, Vec<u8>)]) -> Result<Vec<Addon>, Vec<Break>> {
    read_with(factory, files, None)
}

/// The accepted add-ons a start of `stage`, run by `worker` with `role`, is given: its role's,
/// the worker's, then the stage's; in each place guides, lessons, then examples, by number.
/// After those the guides of the other roles `shared` names the worker for (`x-addons.guides`).
pub fn for_start<'a>(
    addons: &'a [Addon],
    shared: &[(String, Vec<String>)],
    role: &str,
    worker: &str,
    stage: &str,
) -> Vec<&'a Addon> {
    let mut places = vec![
        Place::Role(role.to_string()),
        Place::Worker(worker.to_string()),
        Place::Stage(stage.to_string()),
    ];
    let own = places.len();
    places.extend(
        shared
            .iter()
            .filter(|(_, workers)| workers.iter().any(|w| w == worker))
            .map(|(role, _)| Place::Role(role.clone())),
    );
    let mut given: Vec<(usize, &Addon)> = addons
        .iter()
        .filter(|addon| addon.status == Status::Accepted)
        .filter_map(|addon| {
            places
                .iter()
                .position(|place| *place == addon.place)
                .filter(|at| *at < own || addon.kind == Kind::Guide)
                .map(|at| (at, addon))
        })
        .collect();
    given.sort_by_key(|(at, addon)| (*at, addon.kind, addon.number));
    given.into_iter().map(|(_, addon)| addon).collect()
}

/// The folder and its places of one path under the add-on folder: what it is, as far as the
/// factory's names go.
enum Found {
    Readme,
    File(Place),
}

fn read_with(
    factory: &Factory,
    files: &[(String, Vec<u8>)],
    codeowners: Option<Option<&str>>,
) -> Result<Vec<Addon>, Vec<Break>> {
    let Some(root) = factory.addons.as_deref() else {
        return Ok(Vec::new());
    };
    let prefix = format!("{root}/");
    let mut breaks = BTreeSet::new();
    let mut addons = Vec::new();
    for (path, bytes) in files {
        if !path.starts_with(&prefix) {
            continue;
        }
        match file(factory, path, bytes) {
            Ok(Some(addon)) => addons.push(addon),
            Ok(None) => {}
            Err(found) => breaks.extend(found),
        }
    }
    if let Some(codeowners) = codeowners {
        folder_rules(factory, root, &addons, codeowners, &mut breaks);
    }
    if breaks.is_empty() {
        addons.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(addons)
    } else {
        Err(breaks.into_iter().collect())
    }
}

/// One file under the add-on folder by the rules of its name, its place, its header and its
/// text: the add-on, `None` for the root's `README.md`, or what it breaks.
pub fn file(factory: &Factory, path: &str, bytes: &[u8]) -> Result<Option<Addon>, Vec<Break>> {
    let root = factory.addons.as_deref().unwrap_or_default();
    let relative = path
        .strip_prefix(root)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(path);
    let place = match place(factory, root, relative) {
        Ok(Found::Readme) => return Ok(None),
        Ok(Found::File(place)) => place,
        Err(broken) => return Err(vec![broken]),
    };
    let name = relative.rsplit('/').next().unwrap_or(relative);
    let (kind, number) = name_parts(name).map_err(|rule| vec![Break::new(path, rule)])?;
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Err(vec![Break::new(path, "is not UTF-8")]);
    };
    let text = yaml::normalize_newlines(text);
    let front = yaml::split_frontmatter(&text).map_err(|message| {
        vec![Break::new(
            path,
            format!("the header: {message}; a header is YAML between `---` lines at the top"),
        )]
    })?;
    let mut header = match yaml::parse(front.yaml, front.first_line) {
        Ok(doc) => doc.value,
        Err(yaml::YamlError::Invalid { line, message })
        | Err(yaml::YamlError::Unsupported { line, message }) => {
            return Err(vec![Break::new(
                path,
                format!("the header is not valid YAML at line {line}: {message}"),
            )]);
        }
    };
    if header.is_null() {
        header = Value::Object(Map::new());
    }
    let mut broken: Vec<Break> = schema::validate_addon(&header, kind == Kind::Lesson)
        .into_iter()
        .map(|e| {
            let at = if e.pointer.is_empty() {
                String::new()
            } else {
                format!(" {}", e.pointer)
            };
            Break::new(
                path,
                format!(
                    "the header{at} breaks the {} header rule ({})",
                    kind.word(),
                    e.message
                ),
            )
        })
        .collect();
    let body = front.body.trim();
    let length = body.chars().count();
    if length > kind.cap() {
        broken.push(Break::new(
            path,
            format!(
                "the text has {length} characters; the cap for {} {} is {}",
                if kind == Kind::Example { "an" } else { "a" },
                kind.word(),
                kind.cap()
            ),
        ));
    }
    if !broken.is_empty() {
        return Err(broken);
    }
    let field = |key: &str| header.get(key).and_then(Value::as_str).map(str::to_string);
    let status = match field("status").as_deref() {
        Some("proposed") => Status::Proposed,
        Some("accepted") => Status::Accepted,
        _ => Status::Retired,
    };
    Ok(Some(Addon {
        path: path.to_string(),
        place,
        kind,
        number,
        status,
        run: field("run"),
        ticket: field("ticket"),
        text: body.to_string(),
    }))
}

/// The kind and number of `<kind>-<number>-<name>.md`.
fn name_parts(name: &str) -> Result<(Kind, u64), String> {
    const SHAPE: &str = "the name is not `<kind>-<number>-<name>.md`, with a number of two digits or more and a name of lowercase letters, digits and hyphens";
    let Some((word, rest)) = name.split_once('-') else {
        return Err(SHAPE.into());
    };
    let Some(kind) = Kind::from_word(word) else {
        return Err(format!(
            "unknown kind `{word}`: the kinds are lesson, guide and example"
        ));
    };
    let shaped = rest.strip_suffix(".md").and_then(|rest| {
        let (number, tail) = rest.split_once('-')?;
        let digits = number.len() >= 2 && number.bytes().all(|b| b.is_ascii_digit());
        let named = !tail.is_empty()
            && tail
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        (digits && named).then(|| number.parse::<u64>().ok())?
    });
    shaped
        .map(|number| (kind, number))
        .ok_or_else(|| SHAPE.into())
}

/// The place a path under the folder is in, or why it is in none.
fn place(factory: &Factory, root: &str, relative: &str) -> Result<Found, Break> {
    let at = |rest: &str| format!("{root}/{rest}");
    let outside = |rule: &str| Err(Break::new(&at(relative), rule));
    let segments: Vec<&str> = relative.split('/').collect();
    let (folders, _) = segments.split_at(segments.len() - 1);
    let Some((level, names)) = folders.split_first() else {
        if relative == "README.md" {
            return Ok(Found::Readme);
        }
        return outside("a file outside a place: only a README.md may be at the folder's root");
    };
    let no_name = |what: &str| {
        Err(Break::new(
            &at(&format!("{level}/{}", names[0])),
            format!("a folder that names no {what}"),
        ))
    };
    match *level {
        "roles" | "workers" if names.is_empty() => {
            outside("a file outside a place: a place is a folder under roles/, workers/ or stages/")
        }
        "roles" if !ROLES.contains(&names[0]) => no_name(
            "role: the roles are foreman, triage, spec, implement, review, verify and custom",
        ),
        "workers" if !factory.workers.contains_key(names[0]) => no_name("worker of the factory"),
        "roles" | "workers" if names.len() > 1 => {
            outside("a file outside a place: a place holds add-on files, not folders")
        }
        "roles" => Ok(Found::File(Place::Role(names[0].to_string()))),
        "workers" => Ok(Found::File(Place::Worker(names[0].to_string()))),
        "stages" => stage_place(factory, root, relative, names),
        _ => Err(Break::new(
            &at(level),
            "a folder that names no role, worker or stage: places are under roles/, workers/ and stages/",
        )),
    }
}

/// `stages/<stage>/` or, in a nested scope, `stages/<scope>/<stage>/`.
fn stage_place(
    factory: &Factory,
    root: &str,
    relative: &str,
    names: &[&str],
) -> Result<Found, Break> {
    // The loader keeps the root scope's stages; a nested scope would add `<scope>/<stage>`.
    let stages: BTreeSet<&str> = factory
        .blueprint
        .stages
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    let scopes: BTreeSet<String> = stages
        .iter()
        .flat_map(|stage| {
            let parts: Vec<&str> = stage.split('/').collect();
            (1..parts.len())
                .map(|n| parts[..n].join("/"))
                .collect::<Vec<_>>()
        })
        .collect();
    let outside = |rule: &str| Err(Break::new(&format!("{root}/{relative}"), rule));
    for n in 1..=names.len() {
        let joined = names[..n].join("/");
        if stages.contains(joined.as_str()) {
            if n == names.len() {
                return Ok(Found::File(Place::Stage(joined)));
            }
            return outside("a file outside a place: a place holds add-on files, not folders");
        }
        if !scopes.contains(&joined) {
            return Err(Break::new(
                &format!("{root}/stages/{joined}"),
                "a folder that names no stage of the factory",
            ));
        }
    }
    outside("a file outside a place: a place is a folder under roles/, workers/ or stages/")
}

/// The rules over the whole folder: the cap per place, numbers, the same text twice, and the
/// owners of the review places.
fn folder_rules(
    factory: &Factory,
    root: &str,
    addons: &[Addon],
    codeowners: Option<&str>,
    breaks: &mut BTreeSet<Break>,
) {
    let mut places: BTreeMap<&Place, Vec<&Addon>> = BTreeMap::new();
    for addon in addons {
        places.entry(&addon.place).or_default().push(addon);
    }
    for (place, held) in &places {
        let accepted = held.iter().filter(|a| a.status == Status::Accepted).count();
        if accepted > PLACE_CAP {
            breaks.insert(Break::new(
                &place.folder(root),
                format!("{accepted} accepted add-ons; a place holds at most {PLACE_CAP}"),
            ));
        }
        let mut numbers: BTreeMap<(Kind, u64), Vec<&str>> = BTreeMap::new();
        for addon in held {
            numbers
                .entry((addon.kind, addon.number))
                .or_default()
                .push(&addon.path);
        }
        for ((kind, number), paths) in numbers.iter().filter(|(_, paths)| paths.len() > 1) {
            for path in paths {
                let others: Vec<String> = paths
                    .iter()
                    .filter(|other| *other != path)
                    .map(|other| format!("`{other}`"))
                    .collect();
                breaks.insert(Break::new(
                    path,
                    format!(
                        "number {number:02} of kind {} is also used by {} in this place; a number is never reused, retired files included",
                        kind.word(),
                        others.join(", ")
                    ),
                ));
            }
        }
        if review_place(factory, place)
            && !codeowners
                .is_some_and(|text| owns(text, &format!("{}/**", place.folder(root)), true))
        {
            breaks.insert(Break::new(
                &place.folder(root),
                "a review place without an owner in CODEOWNERS",
            ));
        }
    }
    let mut texts: BTreeMap<String, Vec<&Addon>> = BTreeMap::new();
    for addon in addons.iter().filter(|a| a.status != Status::Retired) {
        let collapsed = addon.text.split_whitespace().collect::<Vec<_>>().join(" ");
        texts.entry(collapsed).or_default().push(addon);
    }
    for same in texts.values() {
        let places: BTreeSet<&Place> = same.iter().map(|a| &a.place).collect();
        if places.len() < 2 {
            continue;
        }
        for addon in same {
            let others: Vec<String> = same
                .iter()
                .filter(|other| other.place != addon.place)
                .map(|other| format!("`{}`", other.path))
                .collect();
            breaks.insert(Break::new(
                &addon.path,
                format!(
                    "the same text as {} in another place; file it once, one level up",
                    others.join(", ")
                ),
            ));
        }
    }
}

/// The places of a worker whose role is `review`: the role's, the worker's, and those of the
/// stages it runs.
fn review_place(factory: &Factory, place: &Place) -> bool {
    let reviews = |worker: &str| {
        factory
            .workers
            .get(worker)
            .is_some_and(|w| w.role == "review")
    };
    match place {
        Place::Role(role) => role == "review",
        Place::Worker(worker) => reviews(worker),
        Place::Stage(stage) => factory
            .blueprint
            .stage(stage)
            .is_some_and(|s| reviews(&s.worker)),
    }
}
