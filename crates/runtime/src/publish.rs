//! The end of a run (DESIGN §3 rule 11): its result, which is also the pull request's text, and
//! a publisher that pushes the branch and the review and opens the pull request through
//! `gh api`.

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use serde_json::{Value, json};

use crate::again::own;
use crate::documents::StartDocuments;
use crate::event::{AnalyserRan, CheckPurpose, CheckResult, Event, Record};
use crate::findings::{FindingAt, Findings};
use crate::git::git;
use crate::input::route_text;
use crate::markdown::{closed, code, demote, harmless};
use crate::process::unlocated;
use crate::review;
use crate::seam::{Denial, Missing, Publication, PublishRequest, Publisher, SeamResult};
use crate::state::{Cause, ItemKind, Outcome, RunState, Status, track_route};

/// A title longer than this is cut: GitHub shows titles on one line.
const TITLE_CHARS: usize = 100;

/// Notes longer than this are cut in the pull request; the events keep them whole.
const NOTES_CHARS: usize = 200;

/// The longest text GitHub takes for a pull request is 65 536 characters. Counted in bytes here,
/// which are never fewer, however GitHub counts a character.
const TEXT_BYTES: usize = 65_536;

/// What a text that was cut ends with.
const CUT: &str =
    "\n\nThe rest is left out: GitHub takes no longer text. It is in the run's `result.md`.\n";

/// The pull request's title and its text: the run's result, `result.md`, with what a worker
/// wrote made harmless on GitHub, where an `@name` would notify someone and a tag could hide
/// what follows. A person reads the top: the description, what reviews found, the skills asked
/// for and the answers given. The record of the run is folded away under it.
///
/// The title is the ticket key, when there is one, and the first line of the run's input. The text starts with the summary of the last stage that ended, under `## Summary`,
/// which a factory can make the pull request's description; then what the run's reviews found
/// and the checks that would have caught it, the ticket key, the run id, why a failed run
/// failed, every round of every stage in full, every check that ran with its result, the routes
/// edge conditions chose, every answer with its question and where it came from, the threads a
/// person closed, and a summary of the review. `found` is `None` when the run's factory can't
/// be read, which says whose threads are findings.
///
/// GitHub refuses a longer text than [`TEXT_BYTES`], so the oldest reports are left out until it
/// fits: `result.md` has them, and the newest say how the run ended.
pub fn pull_request(
    state: &RunState,
    records: &[Record],
    review: &str,
    found: Option<&Findings>,
) -> (String, String) {
    let answers = answers(state, records);
    let parts = |left_out: usize| {
        let (mut top, record) = body(state, records, review, found, false, left_out);
        // An answer the reader did not give must be seen before they merge.
        if !answers.is_empty() {
            let _ = writeln!(top, "{}\n", answers.trim());
        }
        (harmless(&top), harmless(&record).trim_end().to_string())
    };
    let folded = |top: &str, record: &str| {
        format!(
            "{top}<details>\n<summary>Everything the run did</summary>\n\n{record}\n\n</details>\n"
        )
    };
    let text = (0..=rounds(records).len())
        .map(|left_out| {
            let (top, record) = parts(left_out);
            folded(&top, &record)
        })
        .find(|text| text.len() <= TEXT_BYTES)
        .unwrap_or_else(|| {
            // Too long without any report: what a person reads gets the room the record leaves.
            let (top, record) = parts(rounds(records).len());
            let record = cut(&record, TEXT_BYTES / 4);
            let top = cut(&top, TEXT_BYTES - folded("", &record).len());
            folded(&top, &record)
        });
    (title(state), text)
}

/// `text` in at most `most` bytes: whole, or cut after a line with [`CUT`] under it. A code block
/// the cut leaves open is closed.
fn cut(text: &str, most: usize) -> String {
    /// Room for the marker that closes a code block.
    const MARKER: usize = 100;
    if text.len() <= most {
        return text.to_string();
    }
    let mut end = most.saturating_sub(CUT.len() + MARKER);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let end = text[..end].rfind('\n').unwrap_or(end);
    closed(&text[..end]) + CUT
}

/// The run's `result.md`: the pull request's text as the workers wrote it, and in `## Run` what
/// the last publication pushed and opened and what it could not.
pub fn result(
    state: &RunState,
    records: &[Record],
    review: &str,
    found: Option<&Findings>,
) -> String {
    let (top, record) = body(state, records, review, found, true, 0);
    top + &record
}

/// The text in two parts: what a person reads, and the record of the run, without the first
/// `left_out` reports.
fn body(
    state: &RunState,
    records: &[Record],
    review: &str,
    found: Option<&Findings>,
    published: bool,
    left_out: usize,
) -> (String, String) {
    let own = own(records);
    let records = own.as_slice();
    let starts = starts(records);
    let numbers = numbers(state, records);

    let mut body = String::new();
    // A rerun that did not end well has no summary: the last one is of a stage before it.
    let last = state.summaries.last().filter(|last| {
        let again = state.again.as_ref();
        again.is_none_or(|again| last.stage == again.stage && last.round == again.round)
    });
    if let Some(last) = last {
        let summary = closed(&demote(last.summary.trim(), 3));
        let _ = writeln!(body, "## Summary\n\n{summary}\n");
    }
    // A rerun's log begins with the other run's findings: they are not its own.
    if state.again.is_none() {
        body.push_str(&findings(review, found));
    }
    body.push_str(&skills_asked(records));
    let top = std::mem::take(&mut body);
    body.push_str("## Run\n\n");
    if let Some(ticket) = &state.ticket {
        let _ = writeln!(body, "Ticket: {ticket}");
    }
    let _ = writeln!(body, "Run: {}", state.id);
    if let Some(again) = &state.again {
        let _ = writeln!(
            body,
            "Rerun of: {}, `{}`, round {}",
            again.run, again.stage, again.round
        );
    }
    let _ = writeln!(body, "Cost: {}", numbers.spent);
    if let Some(failure) = &state.failure {
        let _ = writeln!(body, "Failed: {}", failure.trim().replace('\n', " / "));
    }
    // DESIGN §8: whoever reads the result knows what kept the workers from the machine.
    let _ = writeln!(body, "Isolation: {}", state.isolation.describe());
    if published {
        body.push_str(&publication_text(state, records));
    }

    // The summary on top is not repeated; every other round is, a failed one too.
    let rounds: Vec<Round> = rounds(records)
        .into_iter()
        .filter(|round| {
            !last.is_some_and(|last| {
                last.stage == round.stage && last.round == round.round && round.done
            })
        })
        .collect();
    if rounds.is_empty() && last.is_none() && starts.is_empty() {
        body.push_str("\n## Stages\n\nNone.\n");
    }
    if !rounds.is_empty() || !starts.is_empty() {
        body.push_str("\n## Stages\n\n");
    }
    if !starts.is_empty() {
        body.push_str("| Start | Cost (USD) | Turns | Minutes |\n|---|---|---|---|\n");
        let unknown = || "unknown".to_string();
        for start in &starts {
            let _ = writeln!(
                body,
                "| {} | {} | {} | {} |",
                start.what,
                start.cost_usd.map_or_else(unknown, usd),
                start.turns.map_or_else(unknown, |turns| turns.to_string()),
                start
                    .seconds
                    .map_or_else(unknown, |seconds| format!("{:.1}", seconds / 60.0))
            );
        }
        if !rounds.is_empty() {
            body.push('\n');
        }
    }
    let left_out = left_out.min(rounds.len());
    if left_out > 0 {
        let (reports, are, they) = match left_out {
            1 => ("report".to_string(), "is", "It is"),
            n => (format!("{n} reports"), "are", "They are"),
        };
        let _ = writeln!(
            body,
            "The first {reports} {are} left out: GitHub takes no longer text. {they} in the run's `result.md`.\n"
        );
    }
    // Each one whole: a ticket run's tickets exist nowhere else.
    for (index, round) in rounds.iter().skip(left_out).enumerate() {
        if index > 0 {
            body.push('\n');
        }
        let _ = writeln!(
            body,
            "### `{}`, round {}\n\n{}",
            round.stage,
            round.round,
            closed(&demote(round.text.trim(), 4))
        );
    }

    body.push_str("\n## Checks\n\n");
    let mut any = false;
    for ran in stage_checks(records) {
        for result in &ran.results {
            any = true;
            let verdict = if result.passed { "passed" } else { "failed" };
            let took = result
                .millis
                .map_or(String::new(), |millis| format!(" in {}", duration(millis)));
            let when = if ran.before {
                ", before its worker"
            } else {
                ""
            };
            let _ = writeln!(
                body,
                "- `{}`, round {}{when}: `{}` {verdict}{took}",
                ran.stage, ran.round, result.check
            );
        }
    }
    if !any {
        body.push_str("None ran.\n");
    }

    let mut routes = Vec::new();
    for record in records {
        track_route(&mut routes, &record.event, false);
    }
    if !routes.is_empty() {
        body.push_str("\n## Routes\n\n");
        for route in &routes {
            let _ = writeln!(body, "- {}", route_text(route));
        }
    }

    body.push_str("\n## Denials\n\n");
    let denied: Vec<&Start> = starts.iter().filter(|s| !s.denials.is_empty()).collect();
    if denied.is_empty() {
        body.push_str("None.\n");
    }
    for start in denied {
        let _ = writeln!(body, "- {}:", start.what);
        for denial in &start.denials {
            let _ = writeln!(
                body,
                "  - {}: `{}`",
                denial.tool,
                denied_call(&denial.input)
            );
        }
    }

    if published {
        body.push_str(&answers(state, records));
    }

    body.push_str("\n## Review\n\n");
    body.push_str(&review_summary(review));
    body.push_str(&addons_given(&numbers.addons));
    body.push_str(&documents_given(&numbers.addons));
    (top, body)
}

/// What the workers had to guess for want of a skill, each once: whether the factory or the
/// product gets one is a person's to decide.
fn skills_asked(records: &[Record]) -> String {
    let mut asked: Vec<(&str, Vec<&str>)> = Vec::new();
    for record in records {
        if let Event::WorkerExited { stage, skills, .. } = &record.event {
            for skill in skills {
                match asked.iter_mut().find(|(text, _)| text == skill) {
                    Some((_, stages)) if stages.contains(&stage.as_str()) => {}
                    Some((_, stages)) => stages.push(stage),
                    None => asked.push((skill, vec![stage])),
                }
            }
        }
    }
    if asked.is_empty() {
        return String::new();
    }
    let mut text = String::from("## Skills asked for\n\n");
    for (skill, stages) in asked {
        let stages: Vec<String> = stages.iter().map(|stage| format!("`{stage}`")).collect();
        let _ = writeln!(
            text,
            "- {}: {}",
            stages.join(", "),
            code(skill, SKILL_CHARS)
        );
    }
    text.push('\n');
    text
}

/// Characters of one skill asked for.
const SKILL_CHARS: usize = 300;

/// Characters of one word of a worker's shown among the findings.
const WORD_CHARS: usize = 200;

/// DESIGN §9 item 8 and §11 part 3, under the worker's own description: what the run's reviews
/// found, counted by code, and the checks that would have caught what was fixed. Nothing for a
/// run nobody reviewed.
fn findings(review: &str, found: Option<&Findings>) -> String {
    let mut text = String::from("## Findings\n\n");
    let Some(found) = found else {
        if review.is_empty() {
            return String::new();
        }
        text.push_str("Not counted: the run's factory can't be read.\n\n");
        return text;
    };
    if found.verdicts == 0 && found.raised == 0 {
        return String::new();
    }
    let _ = write!(
        text,
        "Findings during the run: {} raised, {} fixed",
        found.raised, found.fixed
    );
    let files = fixed_files(found);
    if !files.is_empty() {
        let _ = write!(text, " ({})", files.join(", "));
    }
    let _ = write!(text, ", {} open", found.open);
    if found.wontfix > 0 {
        let _ = write!(text, ", {} closed without a fix", found.wontfix);
    }
    text.push_str("\n\n");
    if found.proposed.is_empty() {
        return text;
    }
    text.push_str(
        "Checks that would have caught what was fixed. The run added none of them: a product's \
         checks are a person's to change.\n\n",
    );
    let word = |text: &str| code(text, WORD_CHARS);
    let place = |at: &FindingAt| {
        let id = word(&at.id);
        match (&at.path, at.line) {
            (Some(path), Some(line)) => format!("{id} at {}", word(&format!("{path}:{line}"))),
            (Some(path), None) => format!("{id} at {}", word(path)),
            _ => format!("{id} on the whole change"),
        }
    };
    for check in &found.proposed {
        let caught: Vec<String> = check.findings.iter().map(place).collect();
        let _ = writeln!(
            text,
            "- {}: {} in {}, for {}",
            check.kind,
            word(&check.rule),
            word(&check.file),
            caught.join(", ")
        );
    }
    text.push('\n');
    text
}

/// The files with fixed findings, the most first, by name alone where that says which it is.
fn fixed_files(found: &Findings) -> Vec<String> {
    let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
    let mut files: Vec<(&String, &u64)> = found.files.iter().collect();
    files.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
    let mut shown: Vec<String> = files
        .iter()
        .map(|(path, count)| {
            let same = found.files.keys().filter(|p| name(p) == name(path)).count();
            let short = if same == 1 {
                name(path)
            } else {
                path.to_string()
            };
            format!("{} {count}", code(&short, WORD_CHARS))
        })
        .collect();
    let whole = found.fixed - found.files.values().sum::<u64>();
    if whole > 0 {
        shown.push(format!("the whole change {whole}"));
    }
    shown
}

/// The checks of one event that a stage can fail on.
pub(crate) struct StageChecks<'a> {
    pub(crate) stage: &'a str,
    pub(crate) round: u64,
    /// Before the stage's worker started: its analysers and its `require`.
    pub(crate) before: bool,
    pub(crate) results: Vec<CheckResult>,
}

/// Every check a stage can fail on, in the order they ran. Edge conditions are not among them.
/// An analyser that was not run again is no news.
pub(crate) fn stage_checks(records: &[Record]) -> impl Iterator<Item = StageChecks<'_>> {
    records.iter().filter_map(|record| match &record.event {
        Event::AnalysersRan {
            stage,
            round,
            analysers,
            ..
        } => Some(StageChecks {
            stage,
            round: *round,
            before: true,
            results: analysers
                .iter()
                .filter(|ran| !ran.already)
                .map(AnalyserRan::as_check)
                .collect(),
        }),
        Event::ChecksEvaluated {
            stage: Some(stage),
            round,
            purpose: purpose @ (CheckPurpose::Checks | CheckPurpose::Require),
            results,
        } => Some(StageChecks {
            stage,
            round: *round,
            before: *purpose == CheckPurpose::Require,
            results: results.clone(),
        }),
        _ => None,
    })
}

/// Profile §9: what each start was given, so the eval can tell which add-ons help.
fn addons_given(starts: &[StartAddons]) -> String {
    let mut text = String::from("\n## Add-ons\n\n");
    let mut any = false;
    for start in starts.iter().filter(|start| !start.addons.is_empty()) {
        any = true;
        let _ = writeln!(text, "- {}: {}", start.what(), quoted(&start.addons));
    }
    if !any {
        text.push_str("None.\n");
    }
    text
}

/// Profile §15: what each start had in front of it. Nothing for a factory without `x-documents`,
/// and for a run from before it was recorded.
fn documents_given(starts: &[StartAddons]) -> String {
    if starts.iter().all(|start| start.documents.is_none()) {
        return String::new();
    }
    let mut lines = String::new();
    for start in starts {
        let Some(documents) = &start.documents else {
            continue;
        };
        let mut parts = Vec::new();
        if !documents.given.is_empty() {
            parts.push(quoted(&documents.given));
        }
        if !documents.left_out.is_empty() {
            parts.push(format!("left out: {}", quoted(&documents.left_out)));
        }
        if !parts.is_empty() {
            let _ = writeln!(lines, "- {}: {}", start.what(), parts.join("; "));
        }
    }
    if lines.is_empty() {
        lines.push_str("None.\n");
    }
    format!("\n## Documents\n\n{lines}")
}

fn quoted(names: &[String]) -> String {
    let names: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    names.join(", ")
}

/// What the last publication left on the remote, in words: the branch, the pull request and
/// the review ref, each published or not and why. Nothing before the run was published.
fn publication_text(state: &RunState, records: &[Record]) -> String {
    let Some(publication) = records.iter().rev().find_map(|record| match &record.event {
        Event::Published { publication } => Some(publication),
        _ => None,
    }) else {
        return String::new();
    };
    let why = |what: &str| {
        publication
            .missing
            .iter()
            .find(|missing| missing.what == what)
            .map(|missing| missing.why.trim_end_matches('.').to_string())
    };
    let review_ref = format!("refs/orf/{}", state.id);
    let pull_request = publication.pull_request.as_ref().map(|url| {
        match url.rsplit_once("/pull/").map(|(_, n)| n) {
            Some(number) if number.chars().all(|c| c.is_ascii_digit()) => {
                format!("pull request #{number} ({url})")
            }
            _ => format!("pull request {url}"),
        }
    });
    let parts = [
        (
            why("branch"),
            format!("branch {}", state.branch),
            format!("the branch {}", state.branch),
        ),
        (
            why("pull request"),
            pull_request.unwrap_or_default(),
            "the pull request".to_string(),
        ),
        (
            why("review"),
            format!("review ref {review_ref}"),
            format!("the review ref {review_ref}"),
        ),
    ];
    // Nothing to push, or nowhere to push it: the note says why.
    if !publication.pushed && publication.missing.is_empty() && publication.pull_request.is_none() {
        return format!(
            "Published: nothing: {}.\n",
            publication.note.trim_end_matches('.')
        );
    }
    let done: Vec<&str> = parts
        .iter()
        .filter(|(why, _, _)| why.is_none())
        .map(|(_, name, _)| name.as_str())
        .collect();
    let not: Vec<String> = parts
        .iter()
        .filter_map(|(why, _, name)| why.as_ref().map(|why| format!("{name}: {why}")))
        .collect();
    let mut text = String::new();
    if done.is_empty() {
        text.push_str("Published: nothing.\n");
    } else {
        let _ = writeln!(text, "Published: {}.", done.join(", "));
    }
    if !not.is_empty() {
        let _ = writeln!(text, "Not published: {}.", not.join("; "));
    }
    text
}

/// A check's duration as a person reads it.
fn duration(millis: u64) -> String {
    let seconds = millis / 1000;
    match seconds {
        0..60 => format!("{seconds} s"),
        _ => format!("{} min {} s", seconds / 60, seconds % 60),
    }
}

/// Characters of a denied call shown in the result.
const DENIED_CHARS: usize = 120;

/// The command or path of a denied tool call, on one line: what was tried, not the whole
/// input. The recorded input is JSON, possibly cut short.
fn denied_call(input: &str) -> String {
    const KEYS: [&str; 6] = [
        "command",
        "file_path",
        "notebook_path",
        "path",
        "pattern",
        "url",
    ];
    let parsed = serde_json::from_str::<Value>(input).ok();
    let found = KEYS.iter().find_map(|key| match &parsed {
        Some(value) => value[*key].as_str().map(|text| (text.to_string(), true)),
        None => json_string_after(input, key),
    });
    let (mut text, whole) = found.unwrap_or_else(|| (input.to_string(), !input.ends_with('…')));
    // A path in the run's worktree is read from the worktree's root.
    if text.contains("/.factory/runs/")
        && let Some(at) = text.find("/worktree/")
    {
        text = text[at + "/worktree/".len()..].to_string();
    }
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default().to_string();
    let more = lines.next().is_some() || !whole;
    let mut line: String = first.chars().take(DENIED_CHARS).collect();
    if more || first.chars().count() > DENIED_CHARS {
        line.push('…');
    }
    line.replace('`', "'")
}

/// The JSON string value of `"key":` in text that may be cut short, read up to its closing
/// quote or the end; with whether the closing quote was there.
fn json_string_after(text: &str, key: &str) -> Option<(String, bool)> {
    let start = text.find(&format!("\"{key}\":\""))? + key.len() + 4;
    let mut out = String::new();
    let mut chars = text[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some((out, true)),
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => break,
            },
            other => out.push(other),
        }
    }
    Some((out.trim_end_matches('…').to_string(), false))
}

/// The pull request's title: the ticket key, when there is one, and the first line of the
/// run's input.
pub(crate) fn title(state: &RunState) -> String {
    title_of(&state.input, state.ticket.as_deref())
}

/// The input's first non-empty line without its leading `#`s and spaces; with a ticket key,
/// `KEY: rest`, the key and its separator left out of the rest when the line starts with them.
fn title_of(input: &str, ticket: Option<&str>) -> String {
    let first = input
        .lines()
        .map(|line| line.trim_start_matches(['#', ' ', '\t']).trim())
        .find(|line| !line.is_empty())
        .unwrap_or("factory run");
    let title = match ticket {
        Some(ticket) => {
            let rest = first
                .strip_prefix(ticket)
                .and_then(|rest| rest.strip_prefix(['.', ':', ' ', '-']))
                .map_or(first, str::trim);
            format!("{ticket}: {rest}")
        }
        None => first.to_string(),
    };
    if title.chars().count() > TITLE_CHARS {
        return title.chars().take(TITLE_CHARS - 1).collect::<String>() + "…";
    }
    title
}

/// One start of a worker or of the foreman that has ended, with what its result said it cost.
pub(crate) struct Start {
    what: String,
    /// The stage and round of a worker's start.
    pub(crate) of: Option<(String, u64)>,
    pub(crate) cost_usd: Option<f64>,
    pub(crate) turns: Option<u64>,
    /// The worker's own run time, else from its start to its exit record; parallel starts share
    /// the second, which is why the own time comes first.
    pub(crate) seconds: Option<f64>,
    pub(crate) denials: Vec<Denial>,
}

pub(crate) fn starts(records: &[Record]) -> Vec<Start> {
    let mut starts = Vec::new();
    // When each session started.
    let mut began: std::collections::BTreeMap<&str, &str> = Default::default();
    let since = |began: &std::collections::BTreeMap<&str, &str>, session: &str, at: &str| {
        let parse = |text: &str| {
            time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()
        };
        let (from, to) = (parse(began.get(session)?)?, parse(at)?);
        Some((to - from).as_seconds_f64())
    };
    let own = |millis: Option<u64>| millis.map(|millis| millis as f64 / 1000.0);
    for record in records {
        match &record.event {
            Event::StageStarted { session, .. } | Event::ChoiceStarted { session, .. } => {
                began.insert(session, &record.at);
            }
            Event::WorkerExited {
                stage,
                round,
                launch,
                cost_usd,
                turns,
                millis,
                session,
                denials,
                ..
            } => {
                let mut what = format!("`{stage}`, round {round}");
                if *launch > 1 {
                    let _ = write!(what, ", start {launch}");
                }
                starts.push(Start {
                    what,
                    of: Some((stage.clone(), *round)),
                    cost_usd: *cost_usd,
                    turns: *turns,
                    seconds: own(*millis).or_else(|| since(&began, session, &record.at)),
                    denials: denials.clone(),
                });
            }
            Event::ChoiceExited {
                stage,
                attempt,
                cost_usd,
                turns,
                millis,
                session,
                denials,
                ..
            } => {
                let mut what = match stage {
                    Some(stage) => format!("the foreman after `{stage}`"),
                    None => "the foreman at the start".to_string(),
                };
                if *attempt > 1 {
                    let _ = write!(what, ", attempt {attempt}");
                }
                starts.push(Start {
                    what,
                    of: None,
                    cost_usd: *cost_usd,
                    turns: *turns,
                    seconds: own(*millis).or_else(|| since(&began, session, &record.at)),
                    denials: denials.clone(),
                });
            }
            _ => {}
        }
    }
    starts
}

/// Four decimals, since one start of a small model costs a fraction of a cent, without the
/// zeros past the second.
pub(crate) fn usd(value: f64) -> String {
    let text = format!("{value:.4}");
    match text.strip_suffix("00") {
        Some(short) => short.to_string(),
        None => text.strip_suffix('0').unwrap_or(&text).to_string(),
    }
}

/// What a run's workers and its foreman cost so far: the sum over every start that has ended.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Spent {
    /// The sum of the costs the results named.
    pub usd: f64,
    /// The sum of the turns the results named.
    pub turns: u64,
    /// Starts whose result named no cost: the sum is a lower bound.
    pub without_cost: usize,
    /// Starts whose result named no turns.
    pub without_turns: usize,
}

impl Spent {
    /// From the run's events.
    pub fn of(records: &[Record]) -> Spent {
        Spent::sum(&starts(records))
    }

    fn sum(starts: &[Start]) -> Spent {
        let mut spent = Spent::default();
        for start in starts {
            match start.cost_usd {
                Some(cost) => spent.usd += cost,
                None => spent.without_cost += 1,
            }
            match start.turns {
                Some(turns) => spent.turns += turns,
                None => spent.without_turns += 1,
            }
        }
        spent
    }
}

impl std::fmt::Display for Spent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let at_least = |unknown: usize| if unknown > 0 { "at least " } else { "" };
        let turns = if self.turns == 1 { "turn" } else { "turns" };
        write!(
            f,
            "{}{} USD, {}{} {turns}",
            at_least(self.without_cost),
            usd(self.usd),
            at_least(self.without_turns),
            self.turns
        )
    }
}

/// How a run stands, for its numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// An edge reached `end`.
    Done,
    /// Stopped at an escalation, or stuck.
    Failed,
    /// Waits for a person: the kind of every open item, in the order they opened.
    Waiting(Vec<ItemKind>),
    /// Not driven yet, or stopped between steps.
    Running,
}

/// The add-ons and documents one stage start was given (profile §9 and §15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartAddons {
    /// The stage.
    pub stage: String,
    /// Its round.
    pub round: u64,
    /// The launch within the round.
    pub launch: u64,
    /// The add-ons' paths; empty when it was given none.
    pub addons: Vec<String>,
    /// The documents it was given and those left out; `None` in a factory without
    /// `x-documents`.
    pub documents: Option<StartDocuments>,
}

impl StartAddons {
    fn what(&self) -> String {
        let mut what = format!("`{}`, round {}", self.stage, self.round);
        if self.launch > 1 {
            let _ = write!(what, ", start {}", self.launch);
        }
        what
    }
}

/// A run's numbers, from its events and state: what `result.md` shows and a trial of the eval
/// reports (DESIGN §7).
#[derive(Debug, Clone, PartialEq)]
pub struct RunNumbers {
    /// How the run stands.
    pub ending: Ending,
    /// Every `stage-started` after a stage's first: new rounds, restarts after an interruption
    /// and sessions resumed with answers alike.
    pub restarts: u64,
    /// Escalations opened.
    pub escalations: u64,
    /// Cost and turns of every start that ended, the foreman's included.
    pub spent: Spent,
    /// The time of every start that ended, in minutes.
    pub minutes: f64,
    /// Starts whose time is unknown: `minutes` is a lower bound.
    pub without_time: usize,
    /// What each stage start was given, in the order they started.
    pub addons: Vec<StartAddons>,
}

/// A run's numbers. The one source for them: `result.md` and the eval both read them here.
pub fn numbers(state: &RunState, records: &[Record]) -> RunNumbers {
    let starts = starts(records);
    let (mut seconds, mut without_time) = (0.0, 0);
    for start in &starts {
        match start.seconds {
            Some(s) => seconds += s,
            None => without_time += 1,
        }
    }
    let mut started: std::collections::BTreeSet<&str> = Default::default();
    let (mut restarts, mut escalations) = (0, 0);
    let mut addons = Vec::new();
    for record in records {
        match &record.event {
            Event::StageStarted {
                stage,
                round,
                launch,
                addons: given,
                documents,
                ..
            } => {
                if !started.insert(stage) {
                    restarts += 1;
                }
                addons.push(StartAddons {
                    stage: stage.clone(),
                    round: *round,
                    launch: *launch,
                    addons: given.clone(),
                    documents: documents.clone(),
                });
            }
            Event::ItemOpened(item) if item.kind == ItemKind::Escalation => escalations += 1,
            _ => {}
        }
    }
    let ending = match state.status {
        Status::Done => Ending::Done,
        Status::Failed => Ending::Failed,
        Status::Waiting | Status::Escalated => {
            Ending::Waiting(state.open_items().map(|item| item.kind).collect())
        }
        Status::Created | Status::Running => Ending::Running,
    };
    RunNumbers {
        ending,
        restarts,
        escalations,
        spent: Spent::sum(&starts),
        minutes: seconds / 60.0,
        without_time,
        addons,
    }
}

/// One round of one stage, as the result lists it.
struct Round {
    stage: String,
    round: u64,
    /// The worker's summary, or why it failed.
    text: String,
    /// It ended `done`.
    done: bool,
}

/// Every round of every stage, in the order they started, each with how its worker last ended.
/// A restart or a resumed session is the same round; a round whose work the quiet point
/// rejected says so.
fn rounds(records: &[Record]) -> Vec<Round> {
    let mut rounds: Vec<Round> = Vec::new();
    let find = |rounds: &[Round], stage: &str, round: u64| {
        rounds
            .iter()
            .position(|r| r.stage == stage && r.round == round)
    };
    let mut current: std::collections::BTreeMap<String, u64> = Default::default();
    for record in records {
        match &record.event {
            Event::StageStarted { stage, round, .. } => {
                current.insert(stage.clone(), *round);
                if find(&rounds, stage, *round).is_none() {
                    rounds.push(Round {
                        stage: stage.clone(),
                        round: *round,
                        text: "The worker has not ended.".into(),
                        done: false,
                    });
                }
            }
            Event::StageSkipped { stage, round } => {
                let text = "The worker did not start: no finding was fixed, so there was nothing \
                            to classify.";
                current.insert(stage.clone(), *round);
                match find(&rounds, stage, *round) {
                    Some(at) => rounds[at].text = text.into(),
                    None => rounds.push(Round {
                        stage: stage.clone(),
                        round: *round,
                        text: text.into(),
                        done: false,
                    }),
                }
            }
            Event::StageFailed {
                stage,
                round,
                causes,
                ..
            } if causes
                .iter()
                .any(|cause| matches!(cause, Cause::RequireFailed { .. })) =>
            {
                let failed: Vec<String> = causes
                    .iter()
                    .filter_map(|cause| match cause {
                        Cause::RequireFailed { check, .. } => Some(format!("`{check}`")),
                        _ => None,
                    })
                    .collect();
                let text = format!("The worker did not start: {} failed.", failed.join(", "));
                current.insert(stage.clone(), *round);
                match find(&rounds, stage, *round) {
                    // A round that started, was interrupted and could not start again.
                    Some(at) => rounds[at].text = text,
                    None => rounds.push(Round {
                        stage: stage.clone(),
                        round: *round,
                        text,
                        done: false,
                    }),
                }
            }
            Event::WorkerExited {
                stage,
                round,
                outcome,
                ..
            } => {
                let Some(at) = find(&rounds, stage, *round) else {
                    continue;
                };
                let (text, done) = match outcome {
                    Outcome::Done { summary } => (summary.clone(), true),
                    Outcome::Failed { reason } => (format!("The worker failed: {reason}"), false),
                    Outcome::Questions { questions } => (
                        format!("The worker asked {} questions.", questions.len()),
                        false,
                    ),
                    Outcome::Interrupted => continue,
                };
                rounds[at].text = text;
                rounds[at].done = done;
            }
            Event::WorkRejected { stages, .. } => {
                for stage in stages {
                    let round = current.get(stage).copied().unwrap_or_default();
                    if let Some(at) = find(&rounds, stage, round) {
                        rounds[at].text.push_str(
                            "\n\nIts work was not kept: the quiet point's check rejected it.",
                        );
                        rounds[at].done = false;
                    }
                }
            }
            _ => {}
        }
    }
    rounds
}

/// DESIGN §4: nothing proves a person answered, so the pull request shows every answer and
/// where it came from, for the person to spot one they didn't give before they merge; and every
/// thread a person closed.
fn answers(state: &RunState, records: &[Record]) -> String {
    let one_line = |text: &str| text.trim().replace('\n', " / ");
    let mut out = String::new();
    for record in records {
        let Event::ItemAnswered {
            id,
            answer,
            notes,
            source,
        } = &record.event
        else {
            continue;
        };
        let Some(item) = state.items.iter().find(|item| &item.id == id) else {
            continue;
        };
        let stage = item.stage.as_deref().unwrap_or("start");
        let what = match item.kind {
            ItemKind::Gate => format!(
                "gate `{}` of `{stage}`, round {}",
                item.gate.as_deref().unwrap_or("?"),
                item.round
            ),
            ItemKind::Question => format!(
                "question of `{stage}`, round {}, \"{}\"",
                item.round,
                one_line(&item.prompt)
            ),
            ItemKind::Escalation => format!("escalation of `{stage}`, round {}", item.round),
        };
        let notes = match notes.as_deref().map(one_line) {
            Some(notes) if !notes.is_empty() => {
                let cut = if notes.chars().count() > NOTES_CHARS {
                    notes.chars().take(NOTES_CHARS - 1).collect::<String>() + "…"
                } else {
                    notes
                };
                format!(" — notes: {cut}")
            }
            _ => String::new(),
        };
        let source = match source {
            Some(source) => source.to_string(),
            None => "source not recorded".to_string(),
        };
        let _ = writeln!(
            out,
            "- `{id}`, {what}: {}{notes} — {}, {source}",
            one_line(answer),
            record.at
        );
    }
    for record in records {
        if let Event::ThreadClosed(closed) = &record.event {
            let source = &closed.source;
            let _ = writeln!(
                out,
                "- Thread `{}` closed as `{}` by a person, {source}: {} — {}",
                closed.thread,
                closed.status,
                one_line(&closed.reason),
                record.at
            );
        }
    }
    if out.is_empty() {
        return out;
    }
    format!("\n## Answers\n\n{out}")
}

/// Every verdict with its id, author and head, and every open thread, so the person who merges
/// sees them in the result, not only how many there are.
fn review_summary(text: &str) -> String {
    let view = match review::view(text) {
        Ok(view) => view,
        Err(error) => return format!("The review can't be read: {error}\n"),
    };
    let mut out = String::new();
    let head = view["diff"]["head"].as_str().unwrap_or_default();
    let derived = orf::derive(&view);
    let who = |item: &Value| {
        let author = &item["author"];
        let mut who = author["name"].as_str().unwrap_or("?").to_string();
        if let Some(version) = author["version"].as_str() {
            who.push_str(&format!("@{version}"));
        }
        who
    };
    let reviews: Vec<&Value> = view["reviews"].as_array().into_iter().flatten().collect();
    if reviews.is_empty() {
        out.push_str("- Verdicts: none\n");
    } else {
        let _ = writeln!(out, "- Verdicts: {}", reviews.len());
    }
    for (review, state) in reviews.iter().zip(&derived.reviews) {
        let marks: Vec<&str> = [(state.stale, "stale"), (state.superseded, "superseded")]
            .iter()
            .filter(|(on, _)| *on)
            .map(|(_, mark)| *mark)
            .collect();
        let marks = if marks.is_empty() {
            String::new()
        } else {
            format!(" ({})", marks.join(", "))
        };
        let _ = writeln!(
            out,
            "  - `{}` by {}: {} on `{}`{marks}",
            review["id"].as_str().unwrap_or("?"),
            who(review),
            review["verdict"].as_str().unwrap_or_default(),
            review["head"]
                .as_str()
                .unwrap_or("?")
                .chars()
                .take(12)
                .collect::<String>()
        );
    }
    let open: Vec<&Value> = review::open_roots(&view).collect();
    // A grade on every hunk is not that many threads left open for the person who merges.
    let grades = view["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|comment| orf::is_grade(comment, orf::DEFAULT_TAG, head))
        .count();
    let blocking = orf::no_open_blocking(&view).len();
    let _ = writeln!(out, "- Open threads: {}, blocking: {blocking}", open.len());
    for thread in &open {
        let blocks = if thread["blocking"] == true {
            "blocking"
        } else {
            "not blocking"
        };
        let place = match (thread["path"].as_str(), thread["line"].as_u64()) {
            (Some(path), Some(line)) => format!("at {path}:{line}"),
            (Some(path), None) => format!("at {path}"),
            _ => "on the whole diff".to_string(),
        };
        let first = thread["body"]
            .as_str()
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("(no text)");
        let _ = writeln!(
            out,
            "  - `{}` by {}, {}, {blocks}, {place}: {first}",
            thread["id"].as_str().unwrap_or("?"),
            who(thread),
            thread["kind"].as_str().unwrap_or("no kind")
        );
    }
    let _ = writeln!(out, "- Grades: {grades}");
    out
}

/// A publisher that pushes, opens and reviews nothing, for a run nobody publishes: a trial of
/// the eval. Chosen in code only; `factory run` has no flag for it.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPublisher;

impl Publisher for NoPublisher {
    fn publish(&self, _: &PublishRequest) -> SeamResult<Publication> {
        Ok(Publication {
            note: "the run was told not to publish".into(),
            ..Publication::default()
        })
    }
}

/// Pushes to the product repository's `origin` and opens the pull request through `gh api`.
/// It pushes the run's branch and its ORF ref and nothing else, never with force, and never
/// merges, marks ready or asks for reviewers. What the remote already has is left as it is, so
/// calling it again does only what is missing.
pub struct GitPublisher {
    repo: PathBuf,
    gh: PathBuf,
    /// The first wait before asking again for a pull request GitHub refused with 422.
    pause: Duration,
}

/// The repository `gh` works on: the one of the directory it runs in.
const REPOSITORY: &str = "repos/{owner}/{repo}";

/// How often a pull request GitHub refused with 422 is asked for again. Right after a push
/// GitHub may not know the new head yet and says `Validation Failed`; a few seconds later the
/// same request is taken. The waits double from `pause`: 2, 4 and 8 seconds, 14 in all.
const RETRIES: u32 = 3;

/// What GitHub said is cut to this many characters in a failure's text.
const GITHUB_CHARS: usize = 300;

/// A pull request on GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pull {
    /// Merged, in whichever way.
    pub merged: bool,
    /// Neither merged nor closed.
    pub open: bool,
    /// The commit it is at: another one than the run's when somebody pushed to it.
    pub head: String,
}

/// The address in GitHub's API of what a pull request's page shows.
fn endpoint(url: &str, kind: &str) -> Result<String, String> {
    match url.rsplit_once("/pull/") {
        Some((_, number)) if number.parse::<u64>().is_ok() => {
            Ok(format!("{REPOSITORY}/{kind}/{number}"))
        }
        _ => Err(format!("{url} is no pull request on GitHub")),
    }
}

/// A failed `gh api`: its text, and whether GitHub answered 422 Unprocessable Entity.
struct ApiFailure {
    text: String,
    unprocessable: bool,
}

impl GitPublisher {
    /// A publisher for the product repository `repo`, with `gh` from the `PATH`.
    pub fn new(repo: impl Into<PathBuf>) -> GitPublisher {
        GitPublisher {
            repo: repo.into(),
            gh: PathBuf::from("gh"),
            pause: Duration::from_secs(2),
        }
    }

    /// Why no pull request can be opened from here, now or in a minute: `gh` is not there, or its
    /// account can't get at the repository or write to it. `None` as well when GitHub just didn't
    /// answer: that passes.
    pub fn unusable(&self) -> Option<String> {
        match self.api(&[REPOSITORY], None) {
            Ok(repository) if repository["permissions"]["push"] == false => {
                Some("the account of `gh` may only read this repository".to_string())
            }
            Ok(_) => None,
            Err(why) => {
                let lasting = [
                    "not on the PATH",
                    "HTTP 401",
                    "HTTP 403",
                    "HTTP 404",
                    "gh auth login",
                    "none of the git remotes",
                    "no git remotes",
                ];
                let limited = why.contains("rate limit");
                (!limited && lasting.iter().any(|sign| why.contains(sign))).then_some(why)
            }
        }
    }

    /// The pull request of the run's branch, and whether this call opened it.
    fn pull_request(&self, request: &PublishRequest) -> Result<(String, bool), String> {
        let repository = self.api(&[REPOSITORY], None)?;
        let field = |value: &Value, what: &str| {
            value.as_str().map(str::to_string).ok_or_else(|| {
                format!("`gh api {REPOSITORY}` named no {what}: is this repository on GitHub?")
            })
        };
        let default = field(&repository["default_branch"], "default branch")?;
        // DESIGN §3 rule 11: back to the branch the run started from, when the remote has it.
        let base = match &request.started_from {
            Some(branch) if self.origin_has_branch(branch) => branch.clone(),
            _ => default,
        };
        let owner = field(&repository["owner"]["login"], "owner")?;
        // Closed and merged ones too: a branch that had its pull request gets no second one.
        let listed = format!(
            "{REPOSITORY}/pulls?head={owner}:{}&state=all&per_page=1",
            request.branch
        );
        let pulls = format!("{REPOSITORY}/pulls");
        let payload = json!({
            "title": request.title,
            "head": request.branch,
            "base": base,
            "body": request.body,
        })
        .to_string();
        let mut retry = 0;
        let opened = loop {
            // Listed before every try: a refused one may have been opened after all.
            if let Some(url) = self.api(&[&listed], None)?[0]["html_url"].as_str() {
                return Ok((url.to_string(), false));
            }
            match self.call(
                &["--method", "POST", "--input", "-", &pulls],
                Some(&payload),
            ) {
                Ok(opened) => break opened,
                Err(failure) if failure.unprocessable && retry < RETRIES => {
                    sleep(self.pause * 2u32.pow(retry));
                    retry += 1;
                }
                Err(failure) => return Err(failure.text),
            }
        };
        match opened["html_url"].as_str() {
            Some(url) => Ok((url.to_string(), true)),
            None => Err(format!(
                "`gh api {pulls}` gave no address for the pull request"
            )),
        }
    }

    /// How the pull request at `url` stands on GitHub.
    pub fn pull(&self, url: &str) -> Result<Pull, String> {
        let pull = self.api(&[&endpoint(url, "pulls")?], None)?;
        Ok(Pull {
            merged: pull["merged"] == true,
            open: pull["state"] == "open",
            head: pull["head"]["sha"].as_str().unwrap_or_default().to_string(),
        })
    }

    /// `gh api <args>` in the product repository, where `{owner}/{repo}` comes from; its
    /// answer as JSON.
    fn api(&self, args: &[&str], input: Option<&str>) -> Result<Value, String> {
        self.call(args, input).map_err(|failure| failure.text)
    }

    fn call(&self, args: &[&str], input: Option<&str>) -> Result<Value, ApiFailure> {
        let failed = |text: String| ApiFailure {
            text,
            unprocessable: false,
        };
        let shown = format!("gh api {}", args.join(" "));
        let mut child = unlocated(&mut Command::new(&self.gh))
            .current_dir(&self.repo)
            .arg("api")
            .args(args)
            .env("GH_PROMPT_DISABLED", "1")
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                failed(match error.kind() {
                    io::ErrorKind::NotFound => "`gh` is not on the PATH".to_string(),
                    _ => format!("`gh` could not be started: {error}"),
                })
            })?;
        if let Some(input) = input {
            let mut stdin = child.stdin.take().expect("stdin is piped");
            stdin
                .write_all(input.as_bytes())
                .map_err(|error| failed(format!("`{shown}`: cannot write its input: {error}")))?;
        }
        let output = child
            .wait_with_output()
            .map_err(|error| failed(format!("`{shown}`: {error}")))?;
        if !output.status.success() {
            let stderr = one_line(&String::from_utf8_lossy(&output.stderr));
            let mut text = format!("`{shown}` failed ({}): {stderr}", output.status);
            // gh prints only the summary on stderr; the reasons are in the body on stdout.
            if let Some(said) = github_errors(&output.stdout) {
                let _ = write!(text, ": {said}");
            }
            return Err(ApiFailure {
                text,
                unprocessable: stderr.contains("(HTTP 422)"),
            });
        }
        serde_json::from_slice(&output.stdout)
            .map_err(|error| failed(format!("`{shown}` gave no JSON: {error}")))
    }

    /// For each of `refs`, whether `origin` has it at the commit this repository has it at. A
    /// remote that can't be asked has none of them: the push that follows says why.
    fn on_origin(&self, refs: &[&str]) -> SeamResult<Vec<bool>> {
        let mut args = vec!["ls-remote", "origin"];
        args.extend_from_slice(refs);
        let output = unlocated(Command::new("git").arg("-C").arg(&self.repo))
            .args(&args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("cannot run `git ls-remote`: {error}"))?;
        let listed = String::from_utf8_lossy(&output.stdout).into_owned();
        refs.iter()
            .map(|name| {
                let here = git(&self.repo, &["rev-parse", "--verify", name])?;
                Ok(output.status.success()
                    && listed
                        .lines()
                        .any(|line| line.split_once('\t') == Some((here.trim(), name))))
            })
            .collect()
    }

    fn origin_has_branch(&self, branch: &str) -> bool {
        unlocated(Command::new("git").arg("-C").arg(&self.repo))
            .args(["ls-remote", "--exit-code", "origin"])
            .arg(format!("refs/heads/{branch}"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn push(&self, name: &str) -> Result<(), String> {
        // No `+` and no `--force`: a remote that moved on refuses, and the ref stays missing.
        let output = unlocated(Command::new("git").arg("-C").arg(&self.repo))
            .args(["push", "--quiet", "origin"])
            .arg(format!("{name}:{name}"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("cannot run `git push`: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        Err(format!(
            "git push to origin failed: {}",
            last_meaningful(&String::from_utf8_lossy(&output.stderr))
        ))
    }
}

/// The line of git's error output that says why: the last one that is not a hint, a warning,
/// a remote's address or one of the lines git adds after any failed push.
fn last_meaningful(stderr: &str) -> String {
    const FOLLOW_UPS: [&str; 5] = [
        "error: failed to push some refs",
        "fatal: the remote end hung up unexpectedly",
        "send-pack: unexpected disconnect",
        "fatal: Could not read from remote repository",
        "Everything up-to-date",
    ];
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines
        .iter()
        .rev()
        .find(|line| {
            !line.starts_with("hint:")
                && !line.starts_with("warning:")
                && !line.starts_with("To ")
                && !FOLLOW_UPS.iter().any(|follow| line.starts_with(follow))
        })
        .or(lines.last())
        .map_or_else(|| "git said nothing".to_string(), |line| line.to_string())
}

/// The `errors` of a GitHub error body, each its `message` or else its resource, field and
/// code, on one line and cut to [`GITHUB_CHARS`]. None when the body has no errors.
fn github_errors(body: &[u8]) -> Option<String> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let said: Vec<String> = body["errors"]
        .as_array()?
        .iter()
        .map(|error| match (error.as_str(), error["message"].as_str()) {
            (Some(text), _) | (_, Some(text)) => one_line(text),
            _ => ["resource", "field", "code"]
                .iter()
                .filter_map(|key| error[*key].as_str())
                .collect::<Vec<_>>()
                .join(" "),
        })
        .filter(|text| !text.is_empty())
        .collect();
    if said.is_empty() {
        return None;
    }
    let said = said.join("; ");
    Some(match said.chars().count() > GITHUB_CHARS {
        true => said.chars().take(GITHUB_CHARS - 1).chain(['…']).collect(),
        false => said,
    })
}

fn one_line(text: &str) -> String {
    text.trim().replace('\n', " / ")
}

fn has_origin(repo: &Path) -> bool {
    git(repo, &["remote", "get-url", "origin"]).is_ok()
}

impl Publisher for GitPublisher {
    fn publish(&self, request: &PublishRequest) -> SeamResult<Publication> {
        let range = format!("{}..{}", request.base, request.head);
        let ahead = git(&self.repo, &["rev-list", "--count", &range])?;
        if ahead.trim() == "0" {
            return Ok(Publication {
                note: format!(
                    "{} has no commit beyond the run's base; nothing pushed, no pull request",
                    request.branch
                ),
                ..Publication::default()
            });
        }
        if !has_origin(&self.repo) {
            return Ok(Publication {
                note: format!(
                    "the repository has no `origin` remote; nothing pushed. The work is on branch {}",
                    request.branch
                ),
                ..Publication::default()
            });
        }
        let refs = [
            format!("refs/heads/{}", request.branch),
            format!("refs/orf/{}", request.run),
        ];
        let refs: Vec<&str> = refs.iter().map(String::as_str).collect();
        let before = self.on_origin(&refs)?;
        // DESIGN §3 rule 11: the branch, the pull request, the review ref, each on its own, so
        // a remote that refuses one (a git proxy that takes only branches) gets the others.
        let mut refused: [Option<String>; 2] = [None, None];
        let mut after = before.clone();
        let push = |at: usize, after: &mut Vec<bool>, refused: &mut [Option<String>; 2]| {
            if !after[at] {
                match self.push(refs[at]) {
                    Ok(()) => after[at] = true,
                    Err(error) => refused[at] = Some(error),
                }
            }
        };
        push(0, &mut after, &mut refused);
        // A pull request needs its branch on GitHub, not the review.
        let pull_request = match after[0] {
            true => self.pull_request(request),
            false => Err("its branch is not on origin".to_string()),
        };
        push(1, &mut after, &mut refused);

        let mut missing = Vec::new();
        let mut note = Vec::new();
        let names = [request.branch.as_str(), "its review"];
        if before.iter().all(|there| !there) && after.iter().all(|there| *there) {
            note.push(format!("pushed {} and its review", request.branch));
        } else if before.iter().all(|there| *there) {
            note.push(format!(
                "{} and its review were on origin already",
                request.branch
            ));
        } else {
            for (at, name) in names.iter().enumerate() {
                note.push(match (before[at], after[at]) {
                    (true, _) => format!("{name} was on origin already"),
                    (false, true) => format!("pushed {name}"),
                    (false, false) => format!("{name} is not on origin"),
                });
            }
        }
        for (at, what) in ["branch", "review"].iter().enumerate() {
            if !after[at] {
                missing.push(Missing {
                    what: what.to_string(),
                    why: refused[at].clone().unwrap_or_default(),
                });
            }
        }
        let mut changed = before != after;
        let pull_request = match pull_request {
            Ok((url, opened)) => {
                changed |= opened;
                note.push(match opened {
                    true => format!("pull request {url}"),
                    false => format!("pull request {url} was there already"),
                });
                Some(url)
            }
            // Why is said once, with what is missing.
            Err(why) => {
                note.push("no pull request".to_string());
                missing.push(Missing {
                    what: "pull request".to_string(),
                    why,
                });
                None
            }
        };
        Ok(Publication {
            pushed: after.iter().all(|there| *there),
            pull_request,
            missing,
            note: note.join("; "),
            changed,
            result: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::{GitPublisher, last_meaningful, title_of};
    use crate::seam::PublishRequest;

    /// What GitHub answered to a pull request asked for right after its head was pushed, in a
    /// real run: `gh` puts the body on stdout and only its summary on stderr.
    const UNKNOWN_HEAD: &str = r#"{"message":"Validation Failed","errors":[{"resource":"PullRequest","field":"head","code":"invalid"},{"resource":"PullRequest","code":"custom","message":"No commits between main and factory/r1"}],"documentation_url":"https://docs.github.com/rest/pulls/pulls#create-a-pull-request","status":"422"}"#;

    /// A fake `gh` in a fresh directory: it logs its arguments to `calls`, has no pull request
    /// for any head, and fails the first `failures` POSTs with `stderr` and `body`.
    fn fake_gh(name: &str, failures: u32, stderr: &str, body: &str) -> GitPublisher {
        let dir =
            std::env::temp_dir().join(format!("runtime-publish-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("fails"), failures.to_string()).unwrap();
        let script = format!(
            r#"#!/bin/sh
here=$(dirname "$0")
echo "$*" >> "$here/calls"
case "$*" in
*"--method POST"*)
    cat > /dev/null
    left=$(cat "$here/fails")
    if [ "$left" -gt 0 ]; then
        echo $((left - 1)) > "$here/fails"
        echo '{body}'
        echo '{stderr}' >&2
        exit 1
    fi
    echo '{{"html_url": "https://github.example/flock/p/pull/7"}}' ;;
*"pulls?head="*) echo '[]' ;;
*) echo '{{"default_branch": "main", "owner": {{"login": "flock"}}}}' ;;
esac
"#
        );
        let gh = dir.join("gh");
        fs::write(&gh, script).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        GitPublisher {
            repo: dir.clone(),
            gh,
            pause: Duration::ZERO,
        }
    }

    fn calls(publisher: &GitPublisher) -> Vec<String> {
        fs::read_to_string(publisher.repo.join("calls"))
            .unwrap()
            .lines()
            .map(|line| line.replace("repos/{owner}/{repo}", "R"))
            .collect()
    }

    fn request() -> PublishRequest {
        PublishRequest {
            run: "r1".into(),
            branch: "factory/r1".into(),
            started_from: None,
            base: String::new(),
            head: String::new(),
            ticket: None,
            title: "Add a price endpoint.".into(),
            body: "## Summary\n".into(),
            body_file: PathBuf::new(),
        }
    }

    const LIST: &str = "api R/pulls?head=flock:factory/r1&state=all&per_page=1";
    const POST: &str = "api --method POST --input - R/pulls";

    #[test]
    fn a_pull_request_github_does_not_take_yet_is_asked_for_again_after_listing_again() {
        let publisher = fake_gh(
            "422-twice",
            2,
            "gh: Validation Failed (HTTP 422)",
            UNKNOWN_HEAD,
        );
        assert_eq!(
            publisher.pull_request(&request()),
            Ok(("https://github.example/flock/p/pull/7".to_string(), true))
        );
        assert_eq!(
            calls(&publisher),
            ["api R", LIST, POST, LIST, POST, LIST, POST]
        );
        let _ = fs::remove_dir_all(&publisher.repo);
    }

    #[test]
    fn a_pull_request_github_keeps_refusing_says_what_github_said() {
        let publisher = fake_gh(
            "422-always",
            9,
            "gh: Validation Failed (HTTP 422)",
            UNKNOWN_HEAD,
        );
        let why = publisher.pull_request(&request()).unwrap_err();
        assert_eq!(
            why,
            "`gh api --method POST --input - repos/{owner}/{repo}/pulls` failed (exit status: 1): \
             gh: Validation Failed (HTTP 422): PullRequest head invalid; \
             No commits between main and factory/r1"
        );
        // Three more tries, each after listing again.
        assert_eq!(
            calls(&publisher),
            ["api R", LIST, POST, LIST, POST, LIST, POST, LIST, POST]
        );
        let _ = fs::remove_dir_all(&publisher.repo);
    }

    #[test]
    fn a_pull_request_that_fails_otherwise_is_not_asked_for_again() {
        let publisher = fake_gh(
            "502",
            1,
            "gh: Server Error (HTTP 502)",
            r#"{"message":"Server Error"}"#,
        );
        let why = publisher.pull_request(&request()).unwrap_err();
        assert!(
            why.ends_with("failed (exit status: 1): gh: Server Error (HTTP 502)"),
            "{why}"
        );
        assert_eq!(calls(&publisher), ["api R", LIST, POST]);
        let _ = fs::remove_dir_all(&publisher.repo);
    }

    #[test]
    fn what_github_said_is_cut_when_it_is_long() {
        let errors: Vec<String> = (0..50)
            .map(|n| format!(r#"{{"message":"error number {n} of many"}}"#))
            .collect();
        let body = format!(
            r#"{{"message":"Validation Failed","errors":[{}]}}"#,
            errors.join(",")
        );
        let said = super::github_errors(body.as_bytes()).unwrap();
        assert!(said.chars().count() <= super::GITHUB_CHARS, "{said}");
        assert!(
            said.starts_with("error number 0 of many; error number 1"),
            "{said}"
        );
        assert!(said.ends_with('…'), "{said}");
        assert_eq!(super::github_errors(b"not json"), None);
        assert_eq!(super::github_errors(br#"{"message":"Not Found"}"#), None);
    }

    #[test]
    fn a_git_error_is_its_last_meaningful_line() {
        // What a git proxy said to the push of a review ref, in a real run.
        let proxy = "fatal: expected 'acknowledgments', received 'packfile'\n\
                     warning: push negotiation failed; proceeding anyway with push\n\
                     error: RPC failed; HTTP 403 curl 22 The requested URL returned error: 403\n\
                     send-pack: unexpected disconnect while reading sideband packet\n\
                     fatal: the remote end hung up unexpectedly\n";
        assert_eq!(
            last_meaningful(proxy),
            "error: RPC failed; HTTP 403 curl 22 The requested URL returned error: 403"
        );
        let hook = "remote: no pushes today\nTo /tmp/origin.git\n ! [remote rejected] factory/r1 -> factory/r1 (pre-receive hook declined)\nerror: failed to push some refs to '/tmp/origin.git'\n";
        assert_eq!(
            last_meaningful(hook),
            "! [remote rejected] factory/r1 -> factory/r1 (pre-receive hook declined)"
        );
        let behind = " ! [rejected]        main -> main (fetch first)\nerror: failed to push some refs to 'x'\nhint: Updates were rejected because the remote contains work\nhint: that you do not have locally.\n";
        assert_eq!(
            last_meaningful(behind),
            "! [rejected]        main -> main (fetch first)"
        );
        assert_eq!(
            last_meaningful("fatal: the remote end hung up unexpectedly\n"),
            "fatal: the remote end hung up unexpectedly"
        );
        assert_eq!(last_meaningful(""), "git said nothing");
    }

    #[test]
    fn a_title_holds_the_ticket_key_once_and_no_heading_marks() {
        let ticket =
            "# SR-1. Parse a unified diff into files, hunks and lines\n\nTicket of step 1.\n";
        assert_eq!(
            title_of(ticket, Some("SR-1")),
            "SR-1: Parse a unified diff into files, hunks and lines"
        );
        for (input, title) in [
            ("SR-1: Parse it", "SR-1: Parse it"),
            ("## SR-1-Parse it", "SR-1: Parse it"),
            ("SR-1 Parse it", "SR-1: Parse it"),
            ("\n  #Parse it  \n", "SR-1: Parse it"),
            // Only the key itself, followed by a separator, is left out.
            ("SR-12. Parse it", "SR-1: SR-12. Parse it"),
            ("SR-1", "SR-1: SR-1"),
        ] {
            assert_eq!(title_of(input, Some("SR-1")), title, "{input:?}");
        }
        assert_eq!(
            title_of("# Add a price endpoint.", None),
            "Add a price endpoint."
        );
        assert_eq!(title_of("\n\n", None), "factory run");
    }
}
