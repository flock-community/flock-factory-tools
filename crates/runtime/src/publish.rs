//! The end of a run (DESIGN §3 rule 11): its result, which is also the pull request's text, and
//! a publisher that pushes the branch and the review and opens the pull request through
//! `gh api`.

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::event::{CheckPurpose, Event, Record};
use crate::git::git;
use crate::input::route_text;
use crate::markdown::demote;
use crate::process::unlocated;
use crate::review;
use crate::seam::{Missing, Publication, PublishRequest, Publisher, SeamResult};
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
    let title = title(state);
    let starts = starts(records);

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
    let _ = writeln!(body, "Cost: {}", Spent::of(records));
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
    if rounds.is_empty() && last.is_none() && starts.is_empty() {
        body.push_str("\n## Stages\n\nNone.\n");
    }
    if !rounds.is_empty() || !starts.is_empty() {
        body.push_str("\n## Stages\n\n");
    }
    if !starts.is_empty() {
        body.push_str("| Start | Cost (USD) | Turns |\n|---|---|---|\n");
        let unknown = || "unknown".to_string();
        for start in &starts {
            let _ = writeln!(
                body,
                "| {} | {} | {} |",
                start.what,
                start.cost_usd.map_or_else(unknown, usd),
                start.turns.map_or_else(unknown, |turns| turns.to_string())
            );
        }
        if !rounds.is_empty() {
            body.push('\n');
        }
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

/// The pull request's title: the ticket key, when there is one, and the first line of the
/// run's input.
pub(crate) fn title(state: &RunState) -> String {
    let first = state
        .input
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("factory run");
    let title = match &state.ticket {
        Some(ticket) => format!("{ticket}: {first}"),
        None => first.to_string(),
    };
    if title.chars().count() > TITLE_CHARS {
        return title.chars().take(TITLE_CHARS - 1).collect::<String>() + "…";
    }
    title
}

/// One start of a worker or of the foreman that has ended, with what its result said it cost.
struct Start {
    what: String,
    cost_usd: Option<f64>,
    turns: Option<u64>,
}

fn starts(records: &[Record]) -> Vec<Start> {
    let mut starts = Vec::new();
    for record in records {
        match &record.event {
            Event::WorkerExited {
                stage,
                round,
                launch,
                cost_usd,
                turns,
                ..
            } => {
                let mut what = format!("`{stage}`, round {round}");
                if *launch > 1 {
                    let _ = write!(what, ", start {launch}");
                }
                starts.push(Start {
                    what,
                    cost_usd: *cost_usd,
                    turns: *turns,
                });
            }
            Event::ChoiceExited {
                stage,
                attempt,
                cost_usd,
                turns,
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
                    cost_usd: *cost_usd,
                    turns: *turns,
                });
            }
            _ => {}
        }
    }
    starts
}

/// Four decimals, since one start of a small model costs a fraction of a cent, without the
/// zeros past the second.
fn usd(value: f64) -> String {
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
        let mut spent = Spent::default();
        for start in starts(records) {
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
    let open = review::open_roots(&view).count();
    // A grade on every hunk is not that many threads left open for the person who merges.
    let grades = view["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|comment| orf::is_grade(comment, orf::DEFAULT_TAG, head))
        .count();
    let blocking = orf::no_open_blocking(&view).len();
    let _ = writeln!(out, "- Open threads: {open}, blocking: {blocking}");
    let _ = writeln!(out, "- Grades: {grades}");
    out
}

/// Pushes to the product repository's `origin` and opens the pull request through `gh api`.
/// It pushes the run's branch and its ORF ref and nothing else, never with force, and never
/// merges, marks ready or asks for reviewers. What the remote already has is left as it is, so
/// calling it again does only what is missing.
pub struct GitPublisher {
    repo: PathBuf,
    gh: PathBuf,
}

/// The repository `gh` works on: the one of the directory it runs in.
const REPOSITORY: &str = "repos/{owner}/{repo}";

impl GitPublisher {
    /// A publisher for the product repository `repo`, with `gh` from the `PATH`.
    pub fn new(repo: impl Into<PathBuf>) -> GitPublisher {
        GitPublisher {
            repo: repo.into(),
            gh: PathBuf::from("gh"),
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
        if let Some(url) = self.api(&[&listed], None)?[0]["html_url"].as_str() {
            return Ok((url.to_string(), false));
        }
        let pulls = format!("{REPOSITORY}/pulls");
        let payload = json!({
            "title": request.title,
            "head": request.branch,
            "base": base,
            "body": request.body,
        });
        let opened = self.api(
            &["--method", "POST", "--input", "-", &pulls],
            Some(&payload.to_string()),
        )?;
        match opened["html_url"].as_str() {
            Some(url) => Ok((url.to_string(), true)),
            None => Err(format!(
                "`gh api {pulls}` gave no address for the pull request"
            )),
        }
    }

    /// `gh api <args>` in the product repository, where `{owner}/{repo}` comes from; its
    /// answer as JSON.
    fn api(&self, args: &[&str], input: Option<&str>) -> Result<Value, String> {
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
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => "`gh` is not on the PATH".to_string(),
                _ => format!("`gh` could not be started: {error}"),
            })?;
        if let Some(input) = input {
            let mut stdin = child.stdin.take().expect("stdin is piped");
            stdin
                .write_all(input.as_bytes())
                .map_err(|error| format!("`{shown}`: cannot write its input: {error}"))?;
        }
        let output = child
            .wait_with_output()
            .map_err(|error| format!("`{shown}`: {error}"))?;
        if !output.status.success() {
            let stderr = one_line(&String::from_utf8_lossy(&output.stderr));
            return Err(format!("`{shown}` failed ({}): {stderr}", output.status));
        }
        serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("`{shown}` gave no JSON: {error}"))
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

    fn push(&self, refs: &[&str]) -> Result<(), String> {
        // No `+` and no `--force`: a remote that moved on refuses, and the ref stays missing.
        let output = unlocated(Command::new("git").arg("-C").arg(&self.repo))
            .args(["push", "--quiet", "origin"])
            .args(refs.iter().map(|name| format!("{name}:{name}")))
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("cannot run `git push`: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        Err(format!(
            "git push to origin failed: {}",
            one_line(&String::from_utf8_lossy(&output.stderr))
        ))
    }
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
        let lacking: Vec<&str> = refs
            .iter()
            .zip(&before)
            .filter(|(_, there)| !**there)
            .map(|(name, _)| *name)
            .collect();
        let (after, refused) = match lacking.is_empty() {
            true => (before.clone(), None),
            false => match self.push(&lacking) {
                Ok(()) => (vec![true; refs.len()], None),
                // A push of two refs can land one of them.
                Err(error) => (self.on_origin(&refs)?, Some(error)),
            },
        };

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
                    why: refused.clone().unwrap_or_default(),
                });
            }
        }
        note.extend(refused);
        let mut changed = before != after;
        // A pull request needs its branch on GitHub, not the review.
        let pull_request = match after[0] {
            true => self.pull_request(request),
            false => Err("its branch is not on origin".to_string()),
        };
        let pull_request = match pull_request {
            Ok((url, opened)) => {
                changed |= opened;
                note.push(match opened {
                    true => format!("pull request {url}"),
                    false => format!("pull request {url} was there already"),
                });
                Some(url)
            }
            Err(why) => {
                note.push(format!("no pull request: {why}"));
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
