//! The end of a run (DESIGN §3 rule 10): the pull request's text, and a publisher that pushes
//! the branch and the review and opens the pull request with `gh`.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::event::{CheckPurpose, Event, Record};
use crate::git::git;
use crate::process::unlocated;
use crate::review;
use crate::seam::{Publication, PublishRequest, Publisher, SeamResult};
use crate::state::RunState;

/// A title longer than this is cut: GitHub shows titles on one line.
const TITLE_CHARS: usize = 100;

/// The pull request's title and body. The title is the ticket key, when there is one, and the
/// first line of the run's input; the body holds the ticket key, the run id, each stage's last
/// summary, every check that ran with its result, and a summary of the review.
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
    if let Some(ticket) = &state.ticket {
        let _ = writeln!(body, "Ticket: {ticket}");
    }
    let _ = writeln!(body, "Run: {}", state.id);

    body.push_str("\n## Stages\n\n");
    if state.summaries.is_empty() {
        body.push_str("None.\n");
    }
    for summary in &state.summaries {
        let _ = writeln!(
            body,
            "- `{}`, round {}: {}",
            summary.stage,
            summary.round,
            summary.summary.trim().replace('\n', " ")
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

    body.push_str("\n## Review\n\n");
    body.push_str(&review_summary(review));
    (title, body)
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
                note: format!(
                    "pushed {} and its review; pull request {url}",
                    request.branch
                ),
                pull_request: Some(url),
            },
            Err(error) => Publication {
                pushed: true,
                pull_request: None,
                note: format!(
                    "pushed {} and its review; open the pull request by hand: {error}",
                    request.branch
                ),
            },
        })
    }
}
