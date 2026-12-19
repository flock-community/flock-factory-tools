//! The end of a run (DESIGN §3 rule 11): its result, which is also the pull request's text, and
//! a publisher that pushes the branch and the review and opens the pull request with `gh`.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::event::{CheckPurpose, Event, Record};
use crate::git::git;
use crate::process::unlocated;
use crate::review;
use crate::seam::{Publication, PublishRequest, Publisher, SeamResult};
use crate::state::{AnswerSource, ItemKind, RunState};

/// A title longer than this is cut: GitHub shows titles on one line.
const TITLE_CHARS: usize = 100;

/// Notes longer than this are cut in the pull request; the events keep them whole.
const NOTES_CHARS: usize = 200;

/// The pull request's title and the run's result, `result.md`, which is the pull request's body.
/// The title is the ticket key, when there is one, and the first line of the run's input. The
/// body starts with the summary of the last stage that ended, which a factory can make the pull
/// request's description; then the ticket key, the run id, why a failed run failed, every other
/// stage's last summary in full, every check that ran with its result, every answer with its
/// question and where it came from, the threads a person closed, and a summary of the review.
pub fn pull_request(state: &RunState, records: &[Record], review: &str) -> (String, String) {
    let first = state
        .input
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("factory run");
    let mut title = match &state.ticket {
        Some(ticket) => format!("{ticket}: {first}"),
        None => first.to_string(),
    };
    if title.chars().count() > TITLE_CHARS {
        title = title.chars().take(TITLE_CHARS - 1).collect::<String>() + "…";
    }

    let mut body = String::new();
    let (last, others) = match state.summaries.split_last() {
        Some((last, others)) => (Some(last), others),
        None => (None, &[][..]),
    };
    if let Some(last) = last {
        let _ = writeln!(body, "{}\n", demote(last.summary.trim(), 2));
    }
    body.push_str("## Run\n\n");
    if let Some(ticket) = &state.ticket {
        let _ = writeln!(body, "Ticket: {ticket}");
    }
    let _ = writeln!(body, "Run: {}", state.id);
    if let Some(failure) = &state.failure {
        let _ = writeln!(body, "Failed: {}", failure.trim().replace('\n', " / "));
    }

    if last.is_none() {
        body.push_str("\n## Stages\n\nNone.\n");
    }
    if !others.is_empty() {
        body.push_str("\n## Stages\n\n");
    }
    // Whole: a ticket run's tickets exist nowhere else.
    for (index, summary) in others.iter().enumerate() {
        if index > 0 {
            body.push('\n');
        }
        let _ = writeln!(
            body,
            "### `{}`, round {}\n\n{}",
            summary.stage,
            summary.round,
            demote(summary.summary.trim(), 4)
        );
    }

    body.push_str("\n## Checks\n\n");
    let mut any = false;
    for record in records {
        if let Event::ChecksEvaluated {
            stage: Some(stage),
            round,
            purpose: CheckPurpose::Checks,
            results,
        } = &record.event
        {
            for result in results {
                any = true;
                let verdict = if result.passed { "passed" } else { "failed" };
                let _ = writeln!(
                    body,
                    "- `{stage}`, round {round}: `{}` {verdict}",
                    result.check
                );
            }
        }
    }
    if !any {
        body.push_str("None ran.\n");
    }

    body.push_str(&answers(state, records));

    body.push_str("\n## Review\n\n");
    body.push_str(&review_summary(review));
    (title, body)
}

/// Moves a summary's Markdown headings down so its highest is at `top`: a summary is written as
/// a document of its own, and its `#` would otherwise outrank the result's own sections. A
/// summary whose headings are all deeper already stays as it is. Lines in fenced code blocks
/// are not headings.
fn demote(text: &str, top: usize) -> String {
    let mut fence: Option<&str> = None;
    let mut levels = Vec::new();
    for line in text.lines() {
        match heading_level(line, &mut fence) {
            Some(level) => levels.push(level),
            None => continue,
        }
    }
    let Some(highest) = levels.into_iter().min() else {
        return text.to_string();
    };
    let shift = top.saturating_sub(highest);
    if shift == 0 {
        return text.to_string();
    }
    let mut fence = None;
    let lines: Vec<String> = text
        .lines()
        .map(|line| match heading_level(line, &mut fence) {
            Some(level) => {
                let indent = line.len() - line.trim_start().len();
                let rest = &line.trim_start()[level..];
                format!(
                    "{}{}{rest}",
                    &line[..indent],
                    "#".repeat((level + shift).min(6))
                )
            }
            None => line.to_string(),
        })
        .collect();
    lines.join("\n")
}

/// The level of an ATX heading (CommonMark: up to three spaces, one to six `#`, then a space
/// or the line's end), keeping track of the fenced code block `fence` is in.
fn heading_level<'a>(line: &'a str, fence: &mut Option<&'a str>) -> Option<usize> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let trimmed = line.trim_start_matches(' ');
    if indent <= 3 {
        for marker in ["```", "~~~"] {
            if trimmed.starts_with(marker) {
                match fence {
                    Some(open) if trimmed.starts_with(*open) => *fence = None,
                    Some(_) => {}
                    None => *fence = Some(marker),
                }
                return None;
            }
        }
    }
    if fence.is_some() || indent > 3 {
        return None;
    }
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    let after = trimmed[level..].chars().next();
    ((1..=6).contains(&level) && matches!(after, None | Some(' ' | '\t'))).then_some(level)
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
            Some(AnswerSource::Terminal) => "from a terminal".to_string(),
            Some(AnswerSource::ControlRoom { session }) => {
                format!("from control-room session {session}")
            }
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
            let source = match &closed.source {
                AnswerSource::Terminal => "from a terminal".to_string(),
                AnswerSource::ControlRoom { session } => {
                    format!("from control-room session {session}")
                }
            };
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

fn review_summary(text: &str) -> String {
    let view = match review::view(text) {
        Ok(view) => view,
        Err(error) => return format!("The review can't be read: {error}\n"),
    };
    let mut out = String::new();
    let head = view["diff"]["head"].as_str().unwrap_or_default();
    let reviews: Vec<String> = view["reviews"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|review| {
            let author = &review["author"];
            let mut who = author["name"].as_str().unwrap_or("?").to_string();
            if let Some(version) = author["version"].as_str() {
                who.push_str(&format!("@{version}"));
            }
            let stale = if review["head"].as_str() == Some(head) {
                ""
            } else {
                " (stale)"
            };
            format!(
                "{who} {}{stale}",
                review["verdict"].as_str().unwrap_or_default()
            )
        })
        .collect();
    if reviews.is_empty() {
        out.push_str("- Verdicts: none\n");
    } else {
        let _ = writeln!(out, "- Verdicts: {}", reviews.join(", "));
    }
    let open = view["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|comment| comment["reply_to"].is_null())
        .filter(|comment| matches!(comment["status"].as_str(), None | Some("open")))
        .count();
    let blocking = orf::no_open_blocking(&view).len();
    let _ = writeln!(out, "- Open threads: {open}, blocking: {blocking}");
    out
}

/// Pushes to the product repository's `origin` and opens the pull request with `gh`. It
/// pushes the run's branch and its ORF ref and nothing else, never with force, and never
/// merges, marks ready or asks for reviewers.
pub struct GitPublisher {
    repo: PathBuf,
    gh: PathBuf,
}

impl GitPublisher {
    /// A publisher for the product repository `repo`, with `gh` from the `PATH`.
    pub fn new(repo: impl Into<PathBuf>) -> GitPublisher {
        GitPublisher {
            repo: repo.into(),
            gh: PathBuf::from("gh"),
        }
    }

    fn pull_request(&self, request: &PublishRequest) -> Result<String, String> {
        let output = unlocated(&mut Command::new(&self.gh))
            .current_dir(&self.repo)
            .args(["pr", "create", "--head", &request.branch, "--title"])
            .arg(&request.title)
            .arg("--body-file")
            .arg(&request.body_file)
            .env("GH_PROMPT_DISABLED", "1")
            .stdin(Stdio::null())
            .output();
        match output {
            Ok(output) if output.status.success() => {
                Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
            }
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                Err(format!(
                    "`gh pr create` failed ({}): {stderr}",
                    output.status
                ))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Err("`gh` is not on the PATH".to_string())
            }
            Err(error) => Err(format!("`gh` could not be started: {error}")),
        }
    }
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
        let branch = format!("refs/heads/{0}:refs/heads/{0}", request.branch);
        let review = format!("refs/orf/{0}:refs/orf/{0}", request.run);
        // No `+` and no `--force`: a remote that moved on refuses, and the run stays unpublished.
        let output = unlocated(Command::new("git").arg("-C").arg(&self.repo))
            .args(["push", "--quiet", "origin", &branch, &review])
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("cannot run `git push`: {error}"))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(format!("git push to origin failed: {detail}").into());
        }
        Ok(match self.pull_request(request) {
            Ok(url) => Publication {
                pushed: true,
                result: None,
                note: format!(
                    "pushed {} and its review; pull request {url}",
                    request.branch
                ),
                pull_request: Some(url),
            },
            Err(error) => Publication {
                pushed: true,
                pull_request: None,
                result: None,
                note: format!(
                    "pushed {} and its review; open the pull request by hand: {error}",
                    request.branch
                ),
            },
        })
    }
}
