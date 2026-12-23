//! `orf github`: post the view on a pull request through `gh api` (DESIGN §6 "GitHub"). The
//! mapping is `orf::github_export`; this is its I/O.

use std::io::{self, Write};
use std::process::{Command, Stdio};

use orf::{OnGitHub, Request, github_export, inline_comment_ids, parse_unified_diff};
use serde_json::{Deserializer, Value};

use crate::{FAILED, Log, OK, USAGE_OR_IO, has_errors, outcome, report};

pub(crate) fn run(log: Log, pr: u64, dry_run: bool, tag: &str, footer: Option<&str>) -> u8 {
    let held = match log.bytes() {
        Ok(held) => held,
        Err(code) => return code,
    };
    let (events, mut diagnostics) = orf::parse_log(&held);
    let folded = orf::fold(&events);
    diagnostics.extend(folded.diagnostics);
    report(&diagnostics);
    let view = match folded.view {
        Some(view) if !has_errors(&diagnostics) => view,
        view => {
            if view.is_none() && !has_errors(&diagnostics) {
                eprintln!("orf: the log has no `diff` event yet, so there is no view");
            }
            return outcome(&diagnostics);
        }
    };
    match read(pr, &view) {
        Ok(Pull::Read(pull)) => post(pull, pr, &view, dry_run, tag, footer),
        Ok(Pull::Refused(message)) => {
            eprintln!("orf: {message}");
            FAILED
        }
        Err(message) => {
            eprintln!("orf: {message}");
            USAGE_OR_IO
        }
    }
}

struct Read {
    diff: orf::UnifiedDiff,
    on_github: OnGitHub,
    poster_is_author: bool,
}

enum Pull {
    Read(Read),
    Refused(String),
}

fn pull_endpoint(pr: u64) -> String {
    format!("repos/{{owner}}/{{repo}}/pulls/{pr}")
}

fn read(pr: u64, view: &Value) -> Result<Pull, String> {
    let endpoint = pull_endpoint(pr);
    let pull = json(&gh(&["api", &endpoint], None)?, &endpoint)?;
    let pr_head = pull["head"]["sha"]
        .as_str()
        .ok_or_else(|| format!("pull request {pr} has no head commit in `gh`'s answer"))?;
    let diff_head = view["diff"]["head"].as_str().unwrap_or_default();
    // The mapping posts reviews on the diff's head; on another commit its lines may not exist.
    let worktree = diff_head == "WORKTREE" || diff_head.starts_with("WORKTREE:");
    if !worktree && diff_head != pr_head {
        return Ok(Pull::Refused(format!(
            "the review's diff is at {diff_head}, but pull request {pr} is at {pr_head}; nothing posted"
        )));
    }
    let user = json(&gh(&["api", "user"], None)?, "user")?;
    let poster_is_author = user["login"].is_string() && user["login"] == pull["user"]["login"];
    let diff_text = gh(
        &[
            "api",
            "-H",
            "Accept: application/vnd.github.diff",
            &endpoint,
        ],
        None,
    )?;
    let diff = parse_unified_diff(&diff_text)
        .map_err(|error| format!("the diff of pull request {pr}: {error}"))?;
    let on_github = OnGitHub {
        reviews: list(&format!("{endpoint}/reviews"))?,
        comments: list(&format!("{endpoint}/comments"))?,
    };
    Ok(Pull::Read(Read {
        diff,
        on_github,
        poster_is_author,
    }))
}

fn post(pull: Read, pr: u64, view: &Value, dry_run: bool, tag: &str, footer: Option<&str>) -> u8 {
    let export = github_export(
        view,
        &pull.diff,
        &pull.on_github,
        pull.poster_is_author,
        tag,
    );
    let export = match footer {
        Some(footer) => export.with_footer(footer),
        None => export,
    };
    for note in &export.notes {
        eprintln!("orf: {note}");
    }
    if dry_run {
        let mut out = io::stdout().lock();
        for request in &export.requests {
            if let Err(error) = writeln!(out, "{}", request.to_json(pr)) {
                eprintln!("orf: cannot write the requests: {error}");
                return USAGE_OR_IO;
            }
        }
        return OK;
    }
    if export.requests.is_empty() {
        eprintln!("orf: nothing to post");
        return OK;
    }
    let mut ids = inline_comment_ids(&pull.on_github.comments);
    for (i, request) in export.requests.iter().enumerate() {
        let sent = (|| {
            let comment_id = match request {
                Request::Reply {
                    root,
                    comment_id: None,
                    ..
                } => {
                    if !ids.contains_key(root) {
                        // Its review was posted by this run: GitHub gave the review, not the
                        // ids of its comments.
                        ids =
                            inline_comment_ids(&list(&format!("{}/comments", pull_endpoint(pr)))?);
                    }
                    Some(*ids.get(root).ok_or_else(|| {
                        format!("the pull request has no inline comment for {root}")
                    })?)
                }
                _ => None,
            };
            gh(
                &[
                    "api",
                    "--method",
                    "POST",
                    "--input",
                    "-",
                    &request.endpoint(pr, comment_id),
                ],
                Some(&request.payload().to_string()),
            )
        })();
        match sent {
            Ok(_) => println!("posted {}", request.label()),
            Err(message) => {
                eprintln!("orf: {} failed: {message}", request.label());
                let names = |list: &[Request]| -> String {
                    if list.is_empty() {
                        "nothing".into()
                    } else {
                        list.iter()
                            .map(Request::label)
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                };
                eprintln!("orf: posted: {}", names(&export.requests[..i]));
                eprintln!("orf: not posted: {}", names(&export.requests[i..]));
                eprintln!("orf: run it again to post the rest; what is there is not posted twice");
                return FAILED;
            }
        }
    }
    OK
}

/// All pages of a list. `--paginate` prints each page as its own array in some `gh` versions
/// and one merged array in others; reading a stream of arrays takes both.
fn list(endpoint: &str) -> Result<Vec<Value>, String> {
    let paged = format!("{endpoint}?per_page=100");
    let text = gh(&["api", "--paginate", &paged], None)?;
    let mut items = Vec::new();
    for page in Deserializer::from_str(&text).into_iter::<Value>() {
        match page.map_err(|error| format!("`gh api {paged}` gave no JSON: {error}"))? {
            Value::Array(page) => items.extend(page),
            other => return Err(format!("`gh api {paged}` gave {other} instead of a list")),
        }
    }
    Ok(items)
}

fn json(text: &str, what: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|error| format!("`gh api {what}` gave no JSON: {error}"))
}

/// Runs `gh` in the current directory, where `{owner}/{repo}` comes from.
fn gh(args: &[&str], input: Option<&str>) -> Result<String, String> {
    let shown = format!("gh {}", args.join(" "));
    let mut child = Command::new("gh")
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
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("`{shown}` failed ({}): {stderr}", output.status));
    }
    String::from_utf8(output.stdout).map_err(|_| format!("`{shown}` printed no UTF-8"))
}
