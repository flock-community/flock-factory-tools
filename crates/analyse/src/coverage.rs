//! `untested`: the share of a hunk's added lines that no test ran, read from coverage reports.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::hunks::{Hunk, Input};
use crate::report::{Claim, Format, claims, read};

const ALL_RAN: &str = "tests ran every added line the report counts";

/// Reads the hunks of an analyser's `input` against the coverage reports in `dir` that `globs`
/// match, and gives the analyser's output. Only lines a report counts are judged; what it
/// doesn't list gets no claim, and the diff's tag says how many files that were.
pub fn coverage(
    input: &str,
    dir: &Path,
    format: Format,
    globs: &[String],
) -> Result<Value, String> {
    let input: Input = serde_json::from_str(input)
        .map_err(|e| format!("stdin is not an analyser's input (profile §13): {e}"))?;
    let entries = read(dir, format, globs)?;

    let mut files: BTreeMap<&str, Vec<&Hunk>> = BTreeMap::new();
    for hunk in &input.hunks {
        files.entry(&hunk.path).or_default().push(hunk);
    }
    // Every file that is still there, also without added lines: an entry may be about it.
    files.retain(|_, hunks| !hunks.iter().all(|hunk| hunk.leaves_nothing()));
    let paths: Vec<&str> = files.keys().copied().collect();
    let claims = claims(dir, format, &entries, &paths);
    let claims: BTreeMap<&str, Claim> = paths.into_iter().zip(claims).collect();

    let uncounted = files
        .iter()
        .filter(|(_, hunks)| hunks.iter().any(|hunk| !hunk.added().is_empty()))
        .filter(|(path, _)| !matches!(claims[*path], Claim::Counted(_)))
        .count();
    let (mut counted, mut missed) = (0, 0);
    let mut tagged = Vec::new();
    for hunk in &input.hunks {
        let Some(Claim::Counted(lines)) = claims.get(hunk.path.as_str()) else {
            continue;
        };
        let added: Vec<(u64, bool)> = hunk
            .added()
            .into_iter()
            .filter_map(|line| lines.get(&line).map(|ran| (line, *ran)))
            .collect();
        if added.is_empty() {
            continue;
        }
        let untested: Vec<u64> = added
            .iter()
            .filter(|(_, ran)| !ran)
            .map(|(line, _)| *line)
            .collect();
        counted += added.len();
        missed += untested.len();
        let reason = match untested.len() {
            0 => ALL_RAN.to_string(),
            _ => format!("no test ran {}", ranges(&untested)),
        };
        let tag = tag(untested.len(), added.len(), &reason);
        tagged.push(json!({ "id": hunk.id, "tags": [tag] }));
    }

    let mut reason = match (missed, counted) {
        (_, 0) => "the report counts none of the added lines".to_string(),
        (0, _) => ALL_RAN.to_string(),
        _ => format!("no test ran {missed} of the {counted} added lines the report counts"),
    };
    if uncounted > 0 {
        let files = match uncounted {
            1 => "1 changed file with added lines is".to_string(),
            _ => format!("{uncounted} changed files with added lines are"),
        };
        reason.push_str(&format!(
            "; {files} not in it, or can't be told from another"
        ));
    }
    let mut on_diff = tag(missed, counted, &reason);
    on_diff["x_uncounted"] = json!(uncounted);
    Ok(json!({ "hunks": tagged, "diff": [on_diff] }))
}

fn tag(uncovered: usize, counted: usize, reason: &str) -> Value {
    let value = match counted {
        0 => 0.0,
        _ => uncovered as f64 / counted as f64,
    };
    json!({
        "id": "untested",
        "value": value,
        "reason": reason,
        "x_lines": counted,
        "x_uncovered": uncovered,
    })
}

/// `line 20`, or `lines 12-14, 20`. A range holds only lines that are in the list: one the
/// report doesn't count between two others is not claimed.
fn ranges(lines: &[u64]) -> String {
    let mut spans: Vec<(u64, u64)> = Vec::new();
    for line in lines {
        match spans.last_mut() {
            Some((_, end)) if *end + 1 == *line => *end = *line,
            _ => spans.push((*line, *line)),
        }
    }
    let spans: Vec<String> = spans
        .iter()
        .map(|(start, end)| match start == end {
            true => start.to_string(),
            false => format!("{start}-{end}"),
        })
        .collect();
    let word = if lines.len() == 1 { "line" } else { "lines" };
    format!("{word} {}", spans.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_hold_only_the_lines_given() {
        assert_eq!(ranges(&[20]), "line 20");
        assert_eq!(ranges(&[12, 13, 14, 20]), "lines 12-14, 20");
        assert_eq!(ranges(&[12, 14]), "lines 12, 14");
    }

    #[test]
    fn a_hunks_added_lines_have_their_new_numbers() {
        let hunk: Hunk = serde_json::from_value(json!({
            "id": "h1", "path": "a", "old": { "start": 9, "lines": 3 },
            "new": { "start": 10, "lines": 4 },
            "text": " a\n-b\n\\ No newline at end of file\n+c\n+d\n e",
        }))
        .unwrap();
        assert_eq!(hunk.added(), [11, 12]);
    }
}
