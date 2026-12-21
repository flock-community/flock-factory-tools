//! Coverage reports: finding the files, reading them, and saying which changed file each entry
//! is about.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use quick_xml::Reader;
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};

/// The report formats that are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// JaCoCo's XML, which other tools write too.
    Jacoco,
    /// LCOV's tracefile.
    Lcov,
}

/// The lines a report counts in one file, each with whether a test ran it.
pub(crate) type Lines = BTreeMap<u64, bool>;

/// One file of one report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// For JaCoCo the package and the file name, `a/b/Name.kt`; for LCOV the path as written.
    pub(crate) name: String,
    pub(crate) lines: Lines,
}

/// Every entry of every report the globs match, relative to `dir`.
pub(crate) fn read(dir: &Path, format: Format, globs: &[String]) -> Result<Vec<Entry>, String> {
    let files = find(dir, globs)?;
    if files.is_empty() {
        return Err(format!(
            "no coverage report: no file in {} matches {}",
            dir.display(),
            globs.join(", ")
        ));
    }
    let mut entries = Vec::new();
    for file in files {
        let text = fs::read_to_string(dir.join(&file)).map_err(|e| format!("{file}: {e}"))?;
        let read = match format {
            Format::Jacoco => jacoco(&text),
            Format::Lcov => lcov(&text),
        };
        entries.extend(read.map_err(|why| format!("{file}: {why}"))?);
    }
    Ok(entries)
}

/// The files under `dir` that a glob matches, sorted, as paths relative to it.
fn find(dir: &Path, globs: &[String]) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    for glob in globs {
        // A pattern without a slash would match at any depth; from a directory it names a file
        // in that directory.
        let glob = match glob.contains('/') {
            true => glob.clone(),
            false => format!("./{glob}"),
        };
        // Only where the glob can match: a worktree holds far more than its reports.
        let start = profile::literal_path(&glob).unwrap_or_default();
        walk(dir, PathBuf::from(start), &mut |path| {
            if profile::matches(&glob, path) {
                found.push(path.to_string());
            }
        })?;
    }
    found.sort();
    found.dedup();
    Ok(found)
}

fn walk(dir: &Path, at: PathBuf, file: &mut dyn FnMut(&str)) -> Result<(), String> {
    let full = dir.join(&at);
    // Not through links: a link may lead out of the directory or in a circle.
    let Ok(kind) = fs::symlink_metadata(&full) else {
        return Ok(());
    };
    if kind.is_file() {
        if let Some(path) = at.to_str() {
            file(path);
        }
        return Ok(());
    }
    if !kind.is_dir() || at.file_name().is_some_and(|name| name == ".git") {
        return Ok(());
    }
    let failed = |e: std::io::Error| format!("{}: {e}", full.display());
    for entry in fs::read_dir(&full).map_err(failed)? {
        walk(dir, at.join(entry.map_err(failed)?.file_name()), file)?;
    }
    Ok(())
}

/// JaCoCo XML: `<package name="a/b">`, `<sourcefile name="Name.kt">`, `<line nr= ci=>`. A line
/// is covered when at least one of its instructions ran.
fn jacoco(text: &str) -> Result<Vec<Entry>, String> {
    let mut reader = Reader::from_str(text);
    let mut entries: Vec<Entry> = Vec::new();
    let mut package = String::new();
    let mut depth = 0usize;
    let mut in_file = false;
    let mut root = false;
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("not XML at byte {}: {e}", reader.error_position()))?;
        let (tag, empty) = match &event {
            Event::Start(tag) => (tag, false),
            Event::Empty(tag) => (tag, true),
            Event::End(tag) => {
                depth = depth.saturating_sub(1);
                if tag.name().as_ref() == "sourcefile" {
                    in_file = false;
                }
                continue;
            }
            Event::Eof if depth > 0 => return Err("the XML ends too early".into()),
            Event::Eof => break,
            _ => continue,
        };
        let name = tag.name();
        if depth == 0 {
            root |= name.as_ref() == "report";
        }
        match name.as_ref() {
            "package" => package = attribute(tag, "name")?,
            "sourcefile" => {
                let file = attribute(tag, "name")?;
                entries.push(Entry {
                    name: match package.is_empty() {
                        true => file,
                        false => format!("{package}/{file}"),
                    },
                    lines: Lines::new(),
                });
                in_file = !empty;
            }
            "line" if in_file => {
                let number = |key: &str| {
                    let value = attribute(tag, key)?;
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("a <line> has {key}=\"{value}\", not a number"))
                };
                let (line, ran) = (number("nr")?, number("ci")? > 0);
                if let Some(entry) = entries.last_mut() {
                    *entry.lines.entry(line).or_default() |= ran;
                }
            }
            _ => {}
        }
        if !empty {
            depth += 1;
        }
    }
    if !root {
        return Err("not a JaCoCo report: its root element is not <report>".into());
    }
    Ok(entries)
}

fn attribute(tag: &BytesStart<'_>, key: &str) -> Result<String, String> {
    let name = tag.name();
    let element = name.as_ref();
    let found = tag
        .try_get_attribute(key)
        .map_err(|e| format!("<{element}>: {e}"))?
        .ok_or_else(|| format!("a <{element}> has no `{key}`"))?;
    found
        .normalized_value(XmlVersion::Implicit1_0)
        .map(|value| value.into_owned())
        .map_err(|e| format!("<{element}> `{key}`: {e}"))
}

/// LCOV: `SF:<path>`, `DA:<line>,<hits>[,<checksum>]`, `end_of_record`. A line is covered when
/// it was hit.
fn lcov(text: &str) -> Result<Vec<Entry>, String> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut open = false;
    for (index, line) in text.lines().enumerate() {
        let at = index + 1;
        let line = line.trim();
        if let Some(path) = line.strip_prefix("SF:") {
            entries.push(Entry {
                name: path.to_string(),
                lines: Lines::new(),
            });
            open = true;
        } else if line == "end_of_record" {
            open = false;
        } else if let Some(data) = line.strip_prefix("DA:") {
            let mut fields = data.split(',');
            let number = fields.next().and_then(|n| n.parse::<u64>().ok());
            // Some writers give hits past what an integer holds, or as a fraction.
            let hits = fields.next().and_then(|n| n.parse::<f64>().ok());
            let (Some(number), Some(hits), true) = (number, hits, open) else {
                return Err(format!(
                    "line {at}: `{line}` is not a `DA:<line>,<hits>` of an `SF:` record"
                ));
            };
            if let Some(entry) = entries.last_mut() {
                *entry.lines.entry(number).or_default() |= hits > 0.0;
            }
        }
    }
    if open {
        return Err("the last record has no `end_of_record`: the report ends too early".into());
    }
    if entries.is_empty() && !text.trim().is_empty() {
        return Err("not an LCOV report: it has no `SF:` record".into());
    }
    Ok(entries)
}

/// What the reports say about one changed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Claim {
    /// No entry is about it.
    Unlisted,
    /// Entries may be about it or about another file: nothing can be claimed.
    Ambiguous,
    /// The lines the reports count.
    Counted(Lines),
}

/// How well an entry fits a changed file; more is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// One path is the ending of the other, over this many segments.
    Ending(usize),
    /// The entry names the file itself.
    Exact,
}

/// What the entries say about each of `paths`, the changed files that still exist, as paths
/// relative to `dir`.
pub(crate) fn claims(dir: &Path, format: Format, entries: &[Entry], paths: &[&str]) -> Vec<Claim> {
    // Per path: the entries for it, how well each fits, and whether it fits another path too.
    let mut fits: Vec<Vec<(Fit, bool, &Entry)>> = vec![Vec::new(); paths.len()];
    for entry in entries {
        let found: Vec<Option<Fit>> = match format {
            Format::Jacoco => paths
                .iter()
                .map(|path| ends_with(path, &entry.name).then_some(Fit::Ending(0)))
                .collect(),
            Format::Lcov => lcov_fits(dir, &entry.name, paths),
        };
        let best = found.iter().flatten().max().copied();
        let targets: Vec<usize> = (0..paths.len())
            .filter(|at| found[*at].is_some() && found[*at] == best)
            .collect();
        for at in &targets {
            if let Some(fit) = best {
                fits[*at].push((fit, targets.len() > 1, entry));
            }
        }
    }
    fits.into_iter().map(claim).collect()
}

fn claim(fits: Vec<(Fit, bool, &Entry)>) -> Claim {
    let Some(best) = fits.iter().map(|(fit, _, _)| *fit).max() else {
        return Claim::Unlisted;
    };
    let fitting: Vec<_> = fits.iter().filter(|(fit, _, _)| *fit == best).collect();
    let same_lines = |a: &Entry, b: &Entry| a.lines.keys().eq(b.lines.keys());
    let shared = fitting.iter().any(|(_, shared, _)| *shared);
    // Reports of one source count the same lines. Two that don't are about two files of one
    // name, unless both name the file itself.
    let differ = fitting
        .windows(2)
        .any(|pair| !same_lines(pair[0].2, pair[1].2));
    if shared || (differ && best != Fit::Exact) {
        return Claim::Ambiguous;
    }
    let mut lines = Lines::new();
    for (_, _, entry) in fitting {
        for (line, ran) in &entry.lines {
            *lines.entry(*line).or_default() |= ran;
        }
    }
    Claim::Counted(lines)
}

/// Whether `path` is `ending` or ends with it at a segment.
fn ends_with(path: &str, ending: &str) -> bool {
    path.strip_suffix(ending)
        .is_some_and(|before| before.is_empty() || before.ends_with('/'))
}

fn lcov_fits(dir: &Path, name: &str, paths: &[&str]) -> Vec<Option<Fit>> {
    let named = Path::new(name);
    let inside = named.strip_prefix(dir).ok().or_else(|| {
        let real = dir.canonicalize().ok()?;
        named.strip_prefix(real).ok()
    });
    let inside = inside.unwrap_or(named).to_string_lossy();
    let inside = inside.strip_prefix("./").unwrap_or(&inside);
    // A file that is there is that file, however much another path looks like it.
    if paths.contains(&inside) || dir.join(inside).is_file() {
        return paths
            .iter()
            .map(|path| (*path == inside).then_some(Fit::Exact))
            .collect();
    }
    let ending = inside.trim_start_matches('/');
    paths
        .iter()
        .map(|path| {
            (ends_with(path, ending) || ends_with(ending, path))
                .then(|| Fit::Ending(path.split('/').count().min(ending.split('/').count())))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(listed: &[(u64, bool)]) -> Lines {
        listed.iter().copied().collect()
    }

    fn entry(name: &str, listed: &[(u64, bool)]) -> Entry {
        Entry {
            name: name.into(),
            lines: lines(listed),
        }
    }

    fn judge(format: Format, entries: &[Entry], paths: &[&str]) -> Vec<Claim> {
        claims(Path::new("/nowhere/repo"), format, entries, paths)
    }

    #[test]
    fn jacoco_gives_each_source_file_its_lines() {
        let read = jacoco(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<!DOCTYPE report PUBLIC "-//JACOCO//DTD Report 1.1//EN" "report.dtd">
<report name="r">
<sessioninfo id="s" start="1" dump="2"/>
<group name="g">
<package name="a/b">
<class name="a/b/X" sourcefilename="X.kt"><method name="&lt;init&gt;" desc="()V" line="3"/></class>
<sourcefile name="X.kt"><line nr="3" mi="0" ci="2" mb="0" cb="0"/><line nr="4" mi="5" ci="0"/><line nr="5" mi="1" ci="1"/><counter type="LINE" missed="1" covered="2"/></sourcefile>
<sourcefile name="Empty.kt"/>
</package>
</group>
<package name=""><sourcefile name="A&amp;B.kt"><line nr="1" mi="0" ci="1"/></sourcefile></package>
</report>"#,
        );
        assert_eq!(
            read.unwrap(),
            [
                entry("a/b/X.kt", &[(3, true), (4, false), (5, true)]),
                entry("a/b/Empty.kt", &[]),
                entry("A&B.kt", &[(1, true)]),
            ]
        );
    }

    #[test]
    fn a_broken_jacoco_report_is_an_error() {
        for (text, why) in [
            ("", "its root element is not <report>"),
            ("<html></html>", "its root element is not <report>"),
            ("<report><package name=\"a\">", "ends too early"),
            ("<report></package>", "not XML"),
            (
                "<report><package name=\"a\"><sourcefile name=\"X\"><line nr=\"x\" ci=\"1\"/></sourcefile></package></report>",
                "nr=\"x\", not a number",
            ),
            (
                "<report><package name=\"a\"><sourcefile name=\"X\"><line nr=\"1\"/></sourcefile></package></report>",
                "has no `ci`",
            ),
        ] {
            let error = jacoco(text).unwrap_err();
            assert!(error.contains(why), "{text}: {error}");
        }
    }

    #[test]
    fn lcov_gives_each_record_its_lines() {
        let read = lcov(
            "TN:unit\nSF:src/a.ts\nFN:1,f\nDA:1,3\nDA:2,0\nDA:3,1,abc\nLF:3\nLH:2\nend_of_record\n\
             SF:/repo/src/b.ts\r\nend_of_record\r\n",
        );
        assert_eq!(
            read.unwrap(),
            [
                entry("src/a.ts", &[(1, true), (2, false), (3, true)]),
                entry("/repo/src/b.ts", &[]),
            ]
        );
        assert_eq!(lcov("").unwrap(), []);
    }

    #[test]
    fn a_broken_lcov_report_is_an_error() {
        for (text, why) in [
            ("<report/>", "it has no `SF:` record"),
            ("SF:a.ts\nDA:1,1\n", "ends too early"),
            ("SF:a.ts\nDA:one,1\nend_of_record\n", "line 2: `DA:one,1`"),
            ("DA:1,1\n", "line 1"),
        ] {
            let error = lcov(text).unwrap_err();
            assert!(error.contains(why), "{text}: {error}");
        }
    }

    #[test]
    fn a_jacoco_entry_is_the_changed_file_that_ends_with_it() {
        let x = entry("a/b/X.kt", &[(1, true)]);
        assert_eq!(
            judge(
                Format::Jacoco,
                std::slice::from_ref(&x),
                &["src/a/b/X.kt", "a/b/X.kts", "src/aa/b/X.kt", "src/b/X.kt"]
            ),
            [
                Claim::Counted(x.lines.clone()),
                Claim::Unlisted,
                Claim::Unlisted,
                Claim::Unlisted
            ]
        );
        assert_eq!(
            judge(Format::Jacoco, std::slice::from_ref(&x), &["a/b/X.kt"]),
            [Claim::Counted(x.lines.clone())]
        );
        // One entry, two changed files: either may be meant.
        assert_eq!(
            judge(Format::Jacoco, &[x], &["one/a/b/X.kt", "two/a/b/X.kt"]),
            [Claim::Ambiguous, Claim::Ambiguous]
        );
    }

    #[test]
    fn reports_of_one_file_are_merged_and_of_two_files_ambiguous() {
        let unit = entry("a/X.kt", &[(1, true), (2, false), (3, false)]);
        let end_to_end = entry("a/X.kt", &[(1, false), (2, true), (3, false)]);
        let other = entry("a/X.kt", &[(1, true), (9, true)]);
        let paths = ["src/a/X.kt"];
        assert_eq!(
            judge(Format::Jacoco, &[unit.clone(), end_to_end], &paths),
            [Claim::Counted(lines(&[(1, true), (2, true), (3, false)]))]
        );
        assert_eq!(
            judge(Format::Jacoco, &[unit, other], &paths),
            [Claim::Ambiguous]
        );
    }

    #[test]
    fn an_lcov_entry_is_the_file_it_names_else_the_longest_ending() {
        let at = |name: &str| entry(name, &[(1, true)]);
        let counted = Claim::Counted(lines(&[(1, true)]));
        for name in ["src/a.ts", "./src/a.ts", "/nowhere/repo/src/a.ts"] {
            assert_eq!(
                judge(Format::Lcov, &[at(name)], &["src/a.ts", "web/src/a.ts"]),
                [counted.clone(), Claim::Unlisted],
                "{name}"
            );
        }
        // Written on another machine, or from a folder of the repository.
        assert_eq!(
            judge(Format::Lcov, &[at("/ci/src/a.ts")], &["src/a.ts", "a.ts"]),
            [counted.clone(), Claim::Unlisted]
        );
        assert_eq!(
            judge(Format::Lcov, &[at("src/a.ts")], &["web/src/a.ts"]),
            std::slice::from_ref(&counted)
        );
        // The same file name alone says nothing.
        assert_eq!(
            judge(Format::Lcov, &[at("lib/a.ts")], &["src/a.ts"]),
            [Claim::Unlisted]
        );
        assert_eq!(
            judge(
                Format::Lcov,
                &[at("src/a.ts")],
                &["web/src/a.ts", "app/src/a.ts"]
            ),
            [Claim::Ambiguous, Claim::Ambiguous]
        );
        // Two runs may count other lines of the file both name.
        assert_eq!(
            judge(
                Format::Lcov,
                &[at("src/a.ts"), entry("src/a.ts", &[(1, false), (2, false)])],
                &["src/a.ts"]
            ),
            [Claim::Counted(lines(&[(1, true), (2, false)]))]
        );
        // Two folders each with their own src/a.ts: which one changed is not said.
        assert_eq!(
            judge(
                Format::Lcov,
                &[at("src/a.ts"), entry("src/a.ts", &[(7, true)])],
                &["web/src/a.ts"]
            ),
            [Claim::Ambiguous]
        );
    }
}
