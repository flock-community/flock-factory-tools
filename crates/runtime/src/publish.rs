//! The end of a run (DESIGN §3 rule 11): its result, which is also the pull request's text, and
//! a publisher that pushes the branch and the review and opens the pull request with `gh`.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::event::{CheckPurpose, Event, Record};
use crate::git::git;
use crate::input::route_text;
use crate::markdown::demote;
use crate::process::unlocated;
use crate::review;
use crate::seam::{Publication, PublishRequest, Publisher, SeamResult};
use crate::state::{AnswerSource, ItemKind, Outcome, RunState, track_route};

/// A title longer than this is cut: GitHub shows titles on one line.
const TITLE_CHARS: usize = 100;

/// Notes longer than this are cut in the pull request; the events keep them whole.
const NOTES_CHARS: usize = 200;

/// The pull request's title and the run's result, `result.md`, which is the pull request's body.
/// The title is the ticket key, when there is one, and the first line of the run's input. The
/// body starts with the summary of the last stage that ended, under `## Summary`, which a
/// factory can make the pull request's description; then the ticket key, the run id, why a
/// failed run failed, every round of every stage in full, every check that ran with its result,
/// the routes edge conditions chose, every answer with its question and where it came from, the
/// threads a person closed, and a summary of the review.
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
    let last = state.summaries.last();
    if let Some(last) = last {
        let _ = writeln!(body, "## Summary\n\n{}\n", demote(last.summary.trim(), 3));
    }
    body.push_str("## Run\n\n");
    if let Some(ticket) = &state.ticket {
        let _ = writeln!(body, "Ticket: {ticket}");
    }
    let _ = writeln!(body, "Run: {}", state.id);
    if let Some(failure) = &state.failure {
        let _ = writeln!(body, "Failed: {}", failure.trim().replace('\n', " / "));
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
    if rounds.is_empty() && last.is_none() {
        body.push_str("\n## Stages\n\nNone.\n");
    }
    if !rounds.is_empty() {
        body.push_str("\n## Stages\n\n");
    }
    // Whole: a ticket run's tickets exist nowhere else.
    for (index, round) in rounds.iter().enumerate() {
        if index > 0 {
            body.push('\n');
        }
        let _ = writeln!(
            body,
            "### `{}`, round {}\n\n{}",
            round.stage,
            round.round,
            demote(round.text.trim(), 4)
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

    body.push_str(&answers(state, records));

    body.push_str("\n## Review\n\n");
    body.push_str(&review_summary(review));
    (title, body)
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
    let roots: Vec<&serde_json::Value> = view["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|comment| comment["reply_to"].is_null())
        .filter(|comment| matches!(comment["status"].as_str(), None | Some("open")))
        .collect();
    // A grade on every hunk is not that many threads left open for the person who merges.
    let grades = roots
        .iter()
        .filter(|comment| orf::is_grade(comment, orf::DEFAULT_TAG))
        .count();
    let blocking = orf::no_open_blocking(&view).len();
    let _ = writeln!(
        out,
        "- Open threads: {}, blocking: {blocking}",
        roots.len() - grades
    );
    let _ = writeln!(out, "- Grades: {grades}");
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
