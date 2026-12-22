//! The product's documents in a worker's context (Open Factory Profile §15): what each worker is
//! given, worked out once at `run start` from the commit the run starts from, so every round
//! gets the same and nothing the run changes can touch it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;
use std::path::Path;

use percent_encoding::percent_decode_str;
use profile::{Factory, Given, matches};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::git::{files_at, git};
use crate::seam::SeamResult;

/// Characters of the longest document, or section of one, that is given (profile §15).
pub const DOCUMENT_CHARS: usize = 40_000;
/// Characters of all documents of one start together (profile §15).
pub const DOCUMENTS_CHARS: usize = 120_000;

/// One document, or one section of it, word for word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentText {
    /// Its path from the product repository's root; a section's has `#<fragment>` after it.
    pub name: String,
    /// Its text.
    pub text: String,
}

/// What one worker is given at every start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handout {
    /// In the order given.
    pub documents: Vec<DocumentText>,
    /// The names of those that are too long, or not text: the worker has to open them.
    pub left_out: Vec<String>,
}

/// What the record says of one start: names, not texts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartDocuments {
    /// The documents it was given, by path and fragment, in order.
    pub given: Vec<String>,
    /// Those that were for it and are not in its input.
    pub left_out: Vec<String>,
}

impl Handout {
    /// The names, for the record.
    pub fn names(&self) -> StartDocuments {
        StartDocuments {
            given: self.documents.iter().map(|d| d.name.clone()).collect(),
            left_out: self.left_out.clone(),
        }
    }

    /// Gives `text` when it fits, and says whether it did; `None` is a file that is not text.
    fn give(&mut self, name: String, text: Option<&str>) -> bool {
        let total: usize = self.documents.iter().map(|d| d.text.chars().count()).sum();
        let fits = |text: &&str| {
            let length = text.chars().count();
            length <= DOCUMENT_CHARS && total + length <= DOCUMENTS_CHARS
        };
        match text.filter(fits) {
            Some(text) => {
                let text = text.to_string();
                self.documents.push(DocumentText { name, text });
                true
            }
            None => {
                self.left_out.push(name);
                false
            }
        }
    }
}

/// The documents of every worker of `factory` for a run on `input` that starts at `commit`, or
/// a refusal that names what is missing. Empty without `x-documents`.
pub fn documents_at(
    repo: &Path,
    commit: &str,
    factory: &Factory,
    input: &str,
) -> Result<BTreeMap<String, Handout>, Error> {
    if factory.documents.is_empty() {
        return Ok(BTreeMap::new());
    }
    let seam = |source| Error::Seam {
        seam: "workspace",
        source,
    };
    let tracked = tracked_at(repo, commit).map_err(seam)?;
    let missing = missing_documents(factory, &tracked);
    if !missing.is_empty() {
        let list: Vec<String> = missing.iter().map(|file| format!("`{file}`")).collect();
        return Err(Error::Refused(format!(
            "the factory gives its workers {} at every start (x-documents, profile §15), and commit {} does not have it; add and commit it, then start again",
            list.join(", "),
            &commit[..commit.len().min(12)],
        )));
    }
    let paths: Vec<&str> = tracked
        .iter()
        .filter(|path| factory.documents.iter().any(|d| matches(&d.file, path)))
        .map(String::as_str)
        .collect();
    // Without a path git would list every file.
    let files = if paths.is_empty() {
        Vec::new()
    } else {
        files_at(repo, commit, &paths).map_err(seam)?
    };
    Ok(handouts(factory, &tracked, &files, input))
}

/// The path of every file in `commit`. Not of a symbolic link: git holds the path it leads to
/// as its text, and a worker would get that for the document.
pub fn tracked_at(repo: &Path, commit: &str) -> SeamResult<Vec<String>> {
    let listed = git(repo, &["ls-tree", "-r", "-z", "--full-tree", commit])?;
    Ok(listed
        .split('\0')
        .filter(|entry| !entry.starts_with("120000 "))
        .filter_map(|entry| Some(entry.split_once('\t')?.1.to_string()))
        .collect())
}

/// The `file`s of `factory` that are given `always`, have no wildcard and match none of
/// `tracked`: a run doesn't start without them.
pub fn missing_documents<'a>(factory: &'a Factory, tracked: &[String]) -> Vec<&'a str> {
    factory
        .documents
        .iter()
        .filter(|d| d.given == Given::Always && !d.file.contains(['*', '?']))
        .filter(|d| !tracked.iter().any(|path| matches(&d.file, path)))
        .map(|d| d.file.as_str())
        .collect()
}

/// What each worker is always given and still not in full, whatever the input: too long, or not
/// text. Each with the worker's name.
pub fn always_left_out(
    repo: &Path,
    commit: &str,
    factory: &Factory,
) -> Result<Vec<(String, String)>, Error> {
    let of = documents_at(repo, commit, factory, "")?;
    Ok(of
        .into_iter()
        .flat_map(|(worker, handout)| {
            let left_out = handout.left_out.into_iter();
            left_out.map(move |file| (worker.clone(), file))
        })
        .collect())
}

/// A link to a file, and to the section of it under the heading `fragment` names. As it is
/// written, a `path` from the root starts with a `/`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Link {
    path: String,
    fragment: Option<String>,
}

fn handouts(
    factory: &Factory,
    tracked: &[String],
    files: &[(String, Vec<u8>)],
    input: &str,
) -> BTreeMap<String, Handout> {
    let texts: BTreeMap<&str, Option<&str>> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), std::str::from_utf8(bytes).ok()))
        .collect();
    let linked: Vec<Link> = links(input)
        .into_iter()
        .filter_map(|(_, link)| {
            let path = tracked_file(&link.path, tracked)?;
            Some(Link { path, ..link })
        })
        .collect();
    factory
        .workers
        .keys()
        .map(|worker| (worker.clone(), handout(factory, worker, &texts, &linked)))
        .collect()
}

fn handout(
    factory: &Factory,
    worker: &str,
    texts: &BTreeMap<&str, Option<&str>>,
    linked: &[Link],
) -> Handout {
    let entries = |given: Given| {
        factory
            .documents
            .iter()
            .filter(move |d| d.given == given && d.workers.iter().any(|w| w == worker))
    };
    let mut always: Vec<&str> = Vec::new();
    for entry in entries(Given::Always) {
        for path in texts.keys().filter(|path| matches(&entry.file, path)) {
            if !always.contains(path) {
                always.push(path);
            }
        }
    }
    let may = |link: &Link| {
        texts.contains_key(link.path.as_str())
            && !always.contains(&link.path.as_str())
            && entries(Given::Linked).any(|d| matches(&d.file, &link.path))
    };

    // Linked by a section first and whole later, a document is given whole at its first place:
    // that is known only once the later link is met, so the list is then made anew.
    let mut whole: BTreeSet<String> = BTreeSet::new();
    'anew: loop {
        let mut handout = Handout::default();
        for path in &always {
            handout.give(path.to_string(), texts[path]);
        }
        let mut seen: Vec<Link> = Vec::new();
        let mut queue: VecDeque<Link> = linked.iter().filter(|link| may(link)).cloned().collect();
        while let Some(Link { path, fragment }) = queue.pop_front() {
            let text = texts[path.as_str()];
            let part = fragment
                .filter(|_| !whole.contains(&path))
                .zip(text)
                .and_then(|(fragment, text)| Some((section(text, &fragment)?, fragment)));
            let (range, fragment) = match part {
                Some((range, fragment)) => (range, Some(fragment)),
                None => (0..text.map_or(0, str::len), None),
            };
            let link = Link { path, fragment };
            let mut earlier = seen.iter().filter(|other| other.path == link.path);
            if earlier.any(|other| other.fragment.is_none() || *other == link) {
                continue;
            }
            if link.fragment.is_none() && seen.iter().any(|other| other.path == link.path) {
                whole.insert(link.path);
                continue 'anew;
            }
            let name = match &link.fragment {
                Some(fragment) => format!("{}#{fragment}", link.path),
                None => link.path.clone(),
            };
            if handout.give(name, text.map(|text| &text[range.clone()])) {
                // The whole text is read, for a reference its section only names.
                for (at, to) in links(text.unwrap_or_default()) {
                    if range.contains(&at)
                        && let Some(path) = beside(&link.path, &to.path)
                    {
                        queue.extend(Some(Link { path, ..to }).filter(&may));
                    }
                }
            }
            seen.push(link);
        }
        return handout;
    }
}

/// The one tracked file a link in the run's input names: the input may come from outside the
/// repository, so where it was written says nothing.
fn tracked_file(link: &str, tracked: &[String]) -> Option<String> {
    if let Some(path) = link.strip_prefix('/') {
        return tracked.iter().find(|tracked| *tracked == path).cloned();
    }
    let mut name = link;
    while let Some(rest) = name.strip_prefix("./").or_else(|| name.strip_prefix("../")) {
        name = rest;
    }
    if name.is_empty() {
        return None;
    }
    let mut fits = tracked.iter().filter(|path| {
        path.strip_suffix(name)
            .is_some_and(|before| before.is_empty() || before.ends_with('/'))
    });
    match (fits.next(), fits.next()) {
        (Some(path), None) => Some(path.clone()),
        _ => None,
    }
}

/// The path from the root that `link` in the document at `from` leads to.
fn beside(from: &str, link: &str) -> Option<String> {
    if let Some(path) = link.strip_prefix('/') {
        return Some(path.to_string());
    }
    let mut path: Vec<&str> = from.split('/').collect();
    path.pop();
    for segment in link.split('/') {
        match segment {
            "" => return None,
            "." => {}
            ".." => {
                path.pop()?;
            }
            name => path.push(name),
        }
    }
    Some(path.join("/"))
}

/// As GitHub reads a file: links in a table are links.
pub(crate) fn parser(text: &str) -> Parser<'_> {
    Parser::new_ext(text, Options::ENABLE_TABLES)
}

/// Every Markdown link in `text`, with where it starts, and all inline code, which is a link
/// when it is the path of a file from the root. What names no file comes along: an address on
/// the web, any other code.
fn links(text: &str) -> Vec<(usize, Link)> {
    let decoded = |text: &str| percent_decode_str(text).decode_utf8_lossy().into_owned();
    parser(text)
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                let (path, fragment) = match dest_url.split_once('#') {
                    Some((path, fragment)) => (path, Some(decoded(fragment).to_lowercase())),
                    None => (&*dest_url, None),
                };
                let path = decoded(path);
                Some((range.start, Link { path, fragment }))
            }
            Event::Code(code) => {
                let path = format!("/{code}");
                let fragment = None;
                Some((range.start, Link { path, fragment }))
            }
            _ => None,
        })
        .collect()
}

/// The section under the heading `fragment` names, up to the next heading of the same or a
/// higher level.
fn section(text: &str, fragment: &str) -> Option<Range<usize>> {
    let headings = headings(text);
    let at = headings.iter().position(|(_, _, slug)| slug == fragment)?;
    let (level, start, _) = headings[at];
    let end = headings[at + 1..]
        .iter()
        .find(|(next, _, _)| *next <= level)
        .map_or(text.len(), |(_, start, _)| *start);
    Some(start..end)
}

/// The headings of `text`: level, where it starts, and the fragment GitHub gives it.
fn headings(text: &str) -> Vec<(HeadingLevel, usize, String)> {
    let mut found = Vec::new();
    let mut used: BTreeMap<String, usize> = BTreeMap::new();
    let mut title = String::new();
    for (event, range) in parser(text).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { .. }) => title.clear(),
            Event::Text(part) | Event::Code(part) => title.push_str(&part),
            Event::SoftBreak | Event::HardBreak => title.push(' '),
            Event::End(TagEnd::Heading(level)) => {
                let base = slug(&title);
                let mut own = base.clone();
                while used.contains_key(&own) {
                    let count = used.entry(base.clone()).or_default();
                    *count += 1;
                    own = format!("{base}-{count}");
                }
                used.insert(own.clone(), 0);
                found.push((level, range.start, own));
            }
            _ => {}
        }
    }
    found
}

fn slug(title: &str) -> String {
    title
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use profile::Document;

    fn factory(documents: &[(&str, Given, &[&str])]) -> Factory {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../profile/spec/open-factory-profile/examples/flock-factory");
        let mut factory = profile::load(&dir).factory.unwrap();
        factory.documents = documents
            .iter()
            .map(|(file, given, workers)| Document {
                file: file.to_string(),
                given: *given,
                workers: workers.iter().map(|w| w.to_string()).collect(),
            })
            .collect();
        factory
    }

    /// What `builder` is given of `files`, which are all the repository has.
    fn builder(
        documents: &[(&str, Given, &[&str])],
        files: &[(&str, &str)],
        input: &str,
    ) -> Handout {
        let files: Vec<(String, Vec<u8>)> = files
            .iter()
            .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
            .collect();
        let tracked: Vec<String> = files.iter().map(|(path, _)| path.clone()).collect();
        handouts(&factory(documents), &tracked, &files, input)["builder"].clone()
    }

    const ADRS: &[(&str, Given, &[&str])] = &[("docs/**", Given::Linked, &["builder"])];

    fn names(files: &[(&str, &str)], input: &str) -> Vec<String> {
        builder(ADRS, files, input).names().given
    }

    #[test]
    fn those_given_always_come_first_in_the_order_of_the_list_then_of_their_paths() {
        let documents: &[(&str, Given, &[&str])] = &[
            ("docs/adr/*.md", Given::Linked, &["builder"]),
            ("rules/*.md", Given::Always, &["builder"]),
            ("GLOSSARY.md", Given::Always, &["builder", "qa"]),
            // Matched twice, given once; and not the builder's.
            ("rules/b.md", Given::Always, &["builder"]),
            ("SECRET.md", Given::Always, &["qa"]),
        ];
        let files = [
            ("GLOSSARY.md", "# Words\r\n\r\nStore: a shop.\n\n"),
            ("SECRET.md", "QA's."),
            ("docs/adr/1.md", "One."),
            ("docs/adr/2.md", "Two."),
            ("rules/b.md", "b"),
            ("rules/a.md", "a"),
        ];
        let input = "By [two](docs/adr/2.md), [the words](GLOSSARY.md) and [one](docs/adr/1.md).";
        let handout = builder(documents, &files, input);
        assert_eq!(
            handout.names().given,
            [
                "rules/a.md",
                "rules/b.md",
                "GLOSSARY.md",
                "docs/adr/2.md",
                "docs/adr/1.md"
            ]
        );
        assert_eq!(handout.documents[2].text, files[0].1);
        assert!(handout.left_out.is_empty());
    }

    #[test]
    fn a_link_of_the_input_names_the_one_tracked_file_it_fits() {
        let files = [
            ("docs/adr/0001-money.md", "Money."),
            ("docs/adr/0002 two words.md", "Two."),
            ("docs/a/same.md", "a"),
            ("docs/b/same.md", "b"),
            ("other/not-listed.md", "Not a document of the factory."),
        ];
        for (input, expected) in [
            ("[a](docs/adr/0001-money.md)", "docs/adr/0001-money.md"),
            ("[a](../../adr/0001-money.md)", "docs/adr/0001-money.md"),
            ("[a](./0001-money.md \"Money\")", "docs/adr/0001-money.md"),
            ("[a][m]\n\n[m]: 0001-money.md", "docs/adr/0001-money.md"),
            (
                "| a |\n|---|\n| [a](0001-money.md) |",
                "docs/adr/0001-money.md",
            ),
            ("[a](0002%20two%20words.md)", "docs/adr/0002 two words.md"),
            ("[a](<0002 two words.md>)", "docs/adr/0002 two words.md"),
            ("[a](b/same.md)", "docs/b/same.md"),
            ("[a](/docs/b/same.md)", "docs/b/same.md"),
            ("See `docs/a/same.md`.", "docs/a/same.md"),
        ] {
            assert_eq!(names(&files, input), [expected], "{input}");
        }
        for nothing in [
            "[a](same.md)",
            "[a](money.md)",
            "[a](none.md)",
            "[a](not-listed.md)",
            "[a](docs/adr/)",
            "[a](./)",
            "[a](#money)",
            "[a](https://example.com/docs/adr/0001-money.md)",
            "docs/adr/0001-money.md",
            "[a](/0001-money.md)",
            "`0001-money.md`",
            "`cat docs/adr/0001-money.md`",
            "`[a](0001-money.md)`",
            "```\n[a](0001-money.md)\n```",
            "    [a](0001-money.md)",
            "![a](0001-money.md)",
        ] {
            assert!(names(&files, nothing).is_empty(), "{nothing}");
        }
    }

    #[test]
    fn links_are_followed_only_from_what_is_given_because_it_is_linked() {
        let documents: &[(&str, Given, &[&str])] = &[
            ("GLOSSARY.md", Given::Always, &["builder"]),
            ("docs/**", Given::Linked, &["builder"]),
        ];
        let files = [
            ("GLOSSARY.md", "[never](docs/never.md)"),
            ("docs/never.md", ""),
            // Back to where it came from, to a sibling, out of the documents, out of the repo.
            (
                "docs/a/1.md",
                "[2](../b/2.md) [3](3.md) [r](../../README.md) [x](../../../x.md) [s](/never.md) `4.md`\n\n```\n[n](../never.md)\n```\n",
            ),
            ("docs/a/3.md", "[1](./1.md) and `docs/c/5.md`"),
            ("docs/c/5.md", "Five."),
            ("docs/b/2.md", "[4](4.md)"),
            ("docs/b/4.md", "Four."),
            ("README.md", "[never](docs/never.md)"),
        ];
        assert_eq!(
            builder(documents, &files, "[1](1.md)").names().given,
            [
                "GLOSSARY.md",
                "docs/a/1.md",
                "docs/b/2.md",
                "docs/a/3.md",
                "docs/b/4.md",
                "docs/c/5.md"
            ]
        );
    }

    const SPEC: &str = "# Prices

## The *price* of `List<Item>`

Whole cents: [money](money.md).

### Why

Rounding.

```
## Not a heading
```

## Stores

See [stores][s].

## Stores

The second.

[s]: stores.md
";

    #[test]
    fn a_fragment_gives_its_section_to_the_next_heading_of_its_level() {
        let files = [
            ("docs/money.md", "Money."),
            ("docs/spec.md", SPEC),
            ("docs/stores.md", "Stores."),
        ];
        let given = builder(ADRS, &files, "[p](spec.md#the-price-of-listitem)");
        // Only the section's own links are followed.
        assert_eq!(
            given.names().given,
            ["docs/spec.md#the-price-of-listitem", "docs/money.md"]
        );
        let start = SPEC.find("## The").unwrap();
        let end = SPEC.find("## Stores").unwrap();
        assert_eq!(given.documents[0].text, SPEC[start..end]);

        let given = builder(ADRS, &files, "[a](spec.md#Stores-1) [b](spec.md#stores)");
        assert_eq!(
            given.names().given,
            [
                "docs/spec.md#stores-1",
                "docs/spec.md#stores",
                "docs/stores.md"
            ]
        );
        assert!(
            given.documents[0]
                .text
                .starts_with("## Stores\n\nThe second.")
        );

        // No such heading: the whole document, by its path.
        let given = builder(ADRS, &files, "[a](spec.md#nowhere)");
        assert_eq!(given.documents[0].name, "docs/spec.md");
        assert_eq!(given.documents[0].text, SPEC);
    }

    #[test]
    fn a_document_linked_by_section_and_whole_is_given_whole_once() {
        let files = [
            ("docs/money.md", "[back](spec.md)"),
            ("docs/spec.md", SPEC),
            ("docs/stores.md", ""),
        ];
        for (input, expected) in [
            (
                "[a](spec.md#stores) [b](spec.md#why) [c](money.md)",
                ["docs/spec.md", "docs/money.md", "docs/stores.md"],
            ),
            (
                "[c](money.md) [b](spec.md) [a](spec.md#stores)",
                ["docs/money.md", "docs/spec.md", "docs/stores.md"],
            ),
        ] {
            assert_eq!(names(&files, input), expected, "{input}");
        }
    }

    #[test]
    fn slugs_are_githubs() {
        for (title, expected) in [
            ("ADR 0001: Use KMapper?", "adr-0001-use-kmapper"),
            ("Hé, snake_case & more", "hé-snake_case--more"),
            ("1. Rules — and why", "1-rules--and-why"),
        ] {
            assert_eq!(slug(title), expected);
        }
    }

    #[test]
    fn what_is_too_long_is_left_out_by_name() {
        // Characters, not bytes.
        let full = "é".repeat(DOCUMENT_CHARS);
        let over = format!("[next](5.md)\n{full}");
        let section = format!("## Short\n\nA.\n\n## Long\n\n{full}");
        let files = [
            ("docs/1.md", over.as_str()),
            ("docs/2.md", full.as_str()),
            ("docs/3.md", section.as_str()),
            ("docs/4.md", full.as_str()),
            ("docs/5.md", full.as_str()),
            ("docs/6.md", "Six."),
        ];
        // `5.md` would bring it over the total with the section; `6.md` still fits.
        let given = builder(
            ADRS,
            &files,
            "[](1.md) [](2.md) [](3.md#long) [](3.md#short) [](4.md) [](5.md) [](6.md)",
        );
        assert_eq!(
            given.names(),
            StartDocuments {
                given: ["docs/2.md", "docs/3.md#short", "docs/4.md", "docs/6.md"]
                    .map(String::from)
                    .to_vec(),
                left_out: ["docs/1.md", "docs/3.md#long", "docs/5.md"]
                    .map(String::from)
                    .to_vec(),
            }
        );
        // Not given, so what it links to is not either.
        let given = builder(ADRS, &files, "[](1.md)").names();
        assert_eq!((given.given.len(), given.left_out.len()), (0, 1));
        // Exactly the limit is not over it.
        let given = builder(ADRS, &files, "[](2.md) [](4.md) [](5.md)").names();
        assert_eq!((given.given.len(), given.left_out.len()), (3, 0));
    }

    #[test]
    fn a_file_that_is_not_text_is_left_out() {
        let files = [("docs/plan.png".to_string(), vec![0xff, 0xfe])];
        let tracked = ["docs/plan.png".to_string()];
        let given = &handouts(&factory(ADRS), &tracked, &files, "[a](plan.png)")["builder"];
        assert_eq!(given.left_out, ["docs/plan.png"]);
        assert!(given.documents.is_empty());
    }

    #[test]
    fn only_a_file_without_a_wildcard_that_is_always_given_can_be_missing() {
        let factory = factory(&[
            ("GLOSSARY.md", Given::Always, &["builder"]),
            ("docs/SPEC.md", Given::Always, &["builder"]),
            ("rules/*.md", Given::Always, &["builder"]),
            ("docs/brief.md", Given::Linked, &["builder"]),
        ]);
        // Without a `/` a pattern matches at any depth.
        let tracked = ["words/GLOSSARY.md".to_string()];
        assert_eq!(missing_documents(&factory, &tracked), ["docs/SPEC.md"]);
    }
}
