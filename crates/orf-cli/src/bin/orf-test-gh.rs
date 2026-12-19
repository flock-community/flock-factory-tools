//! A stand-in for `gh api`, for the `orf github` tests; started through a link named `gh`. Not
//! a user command.
//!
//! It plays one pull request from the files in `ORF_TEST_GH_DIR`: `pull.json`, `pull.diff`,
//! `user.json`, and `reviews.json` and `comments.json` (absent = none). Every call is appended
//! to `calls.jsonl` as `{args, stdin}`. A POST creates what GitHub would: a review with its
//! inline comments, or a reply, written back to `reviews.json` and `comments.json`, so a later
//! run reads it. As GitHub does, it refuses an inline comment on a line the pull request's diff
//! lacks, a range across hunks, a reply to a reply, and a verdict from the pull request's author.
//! `--paginate` serves two items per page as separate arrays, as older `gh` versions print them.
//! When `fail_at` holds `k`, the k-th POST fails once (the file is removed); when `fail_read`
//! holds text, a GET whose endpoint contains it fails.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use orf::{UnifiedDiff, parse_unified_diff};
use serde_json::{Value, json};

const PREFIX: &str = "repos/{owner}/{repo}/";

fn main() -> ExitCode {
    match run() {
        Ok(out) => {
            print!("{out}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            println!("{}", json!({ "message": message }));
            eprintln!("gh: {message}");
            ExitCode::from(1)
        }
    }
}

struct Call {
    method: String,
    endpoint: String,
    accept: Option<String>,
    paginate: bool,
    input: bool,
}

fn parse(args: &[String]) -> Result<Call, String> {
    if args.first().map(String::as_str) != Some("api") {
        return Err(format!("only `gh api` is played, not {args:?}"));
    }
    let mut call = Call {
        method: "GET".into(),
        endpoint: String::new(),
        accept: None,
        paginate: false,
        input: false,
    };
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--method" | "-X" => call.method = rest.next().cloned().unwrap_or_default(),
            "-H" | "--header" => {
                let header = rest.next().cloned().unwrap_or_default();
                if let Some(value) = header.strip_prefix("Accept: ") {
                    call.accept = Some(value.to_string());
                }
            }
            "--input" => {
                if rest.next().map(String::as_str) != Some("-") {
                    return Err("--input is played only as `-`".into());
                }
                call.input = true;
            }
            "--paginate" => call.paginate = true,
            flag if flag.starts_with('-') => return Err(format!("unknown flag {flag}")),
            endpoint => call.endpoint = endpoint.to_string(),
        }
    }
    Ok(call)
}

fn run() -> Result<String, String> {
    let dir =
        PathBuf::from(std::env::var("ORF_TEST_GH_DIR").map_err(|_| "ORF_TEST_GH_DIR is not set")?);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stdin = String::new();
    let call = parse(&args)?;
    if call.input {
        std::io::stdin()
            .read_to_string(&mut stdin)
            .map_err(|e| e.to_string())?;
    }
    record(
        &dir.join("calls.jsonl"),
        &json!({ "args": args, "stdin": stdin }),
    )?;
    let pull = read_json(&dir.join("pull.json"))?;
    let number = pull["number"].as_u64().ok_or("pull.json has no number")?;
    let pulls = format!("pulls/{number}");
    let user = read_json(&dir.join("user.json"))?;

    if call.method == "GET" {
        if let Ok(text) = fs::read_to_string(dir.join("fail_read"))
            && call.endpoint.contains(text.trim())
        {
            return Err("HTTP 502: Bad Gateway".into());
        }
        if call.endpoint == "user" {
            return Ok(format!("{user}\n"));
        }
        let path = call
            .endpoint
            .strip_prefix(PREFIX)
            .ok_or_else(|| format!("unexpected endpoint {}", call.endpoint))?;
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        if path == pulls {
            return match call.accept.as_deref() {
                Some("application/vnd.github.diff") => {
                    fs::read_to_string(dir.join("pull.diff")).map_err(|e| e.to_string())
                }
                None => Ok(format!("{pull}\n")),
                Some(other) => Err(format!("unexpected media type {other}")),
            };
        }
        let list = match path.strip_prefix(&format!("{pulls}/")) {
            Some("reviews") => list(&dir, "reviews.json")?,
            Some("comments") => list(&dir, "comments.json")?,
            _ => return Err(format!("HTTP 404: Not Found ({})", call.endpoint)),
        };
        if query != "per_page=100" {
            return Err(format!("expected per_page=100, got {query:?}"));
        }
        if !call.paginate {
            return Ok(format!("{}\n", Value::Array(list)));
        }
        if list.is_empty() {
            return Ok("[]\n".into());
        }
        return Ok(list
            .chunks(2)
            .map(|page| Value::Array(page.to_vec()).to_string())
            .collect::<String>());
    }

    if call.method != "POST" || !call.input {
        return Err(format!("unexpected {} without --input -", call.method));
    }
    let posts = counter(&dir.join("posts"))?;
    let fail_at = dir.join("fail_at");
    if let Ok(text) = fs::read_to_string(&fail_at)
        && text.trim().parse::<u64>().ok() == Some(posts)
    {
        fs::remove_file(&fail_at).map_err(|e| e.to_string())?;
        return Err("HTTP 502: Bad Gateway".into());
    }
    let body: Value =
        serde_json::from_str(&stdin).map_err(|e| format!("Problems parsing JSON: {e}"))?;
    let path = call
        .endpoint
        .strip_prefix(PREFIX)
        .and_then(|p| p.strip_prefix(&format!("{pulls}/")))
        .ok_or_else(|| format!("unexpected endpoint {}", call.endpoint))?;
    let mut reviews = list(&dir, "reviews.json")?;
    let mut comments = list(&dir, "comments.json")?;
    let login = user["login"].clone();
    let out = if path == "reviews" {
        let diff = parse_unified_diff(
            &fs::read_to_string(dir.join("pull.diff")).map_err(|e| e.to_string())?,
        )?;
        let event = body["event"].as_str().unwrap_or_default();
        if !["APPROVE", "REQUEST_CHANGES", "COMMENT"].contains(&event) {
            return Err(format!(
                "HTTP 422: event {event:?} (this stand-in posts no pending review)"
            ));
        }
        if event != "COMMENT" && login == pull["user"]["login"] {
            return Err(
                "HTTP 422: Unprocessable Entity: Can not approve your own pull request".into(),
            );
        }
        if event != "APPROVE" && body["body"].as_str().unwrap_or_default().is_empty() {
            return Err("HTTP 422: body is required".into());
        }
        let review_id = counter(&dir.join("next_id"))? + 1000;
        let commit = body
            .get("commit_id")
            .cloned()
            .unwrap_or_else(|| pull["head"]["sha"].clone());
        let mut created = Vec::new();
        for c in body["comments"].as_array().into_iter().flatten() {
            check_inline(&diff, c)?;
            let mut comment = c.clone();
            comment["id"] = json!(counter(&dir.join("next_id"))? + 1000);
            comment["pull_request_review_id"] = json!(review_id);
            comment["user"] = json!({ "login": login });
            comment["commit_id"] = commit.clone();
            created.push(comment);
        }
        comments.extend(created);
        let review = json!({ "id": review_id, "user": { "login": login }, "body": body["body"],
            "state": match event { "APPROVE" => "APPROVED", "REQUEST_CHANGES" => "CHANGES_REQUESTED", _ => "COMMENTED" },
            "commit_id": commit });
        reviews.push(review.clone());
        review
    } else if let Some(target) = path
        .strip_prefix("comments/")
        .and_then(|p| p.strip_suffix("/replies"))
    {
        let target: u64 = target
            .parse()
            .map_err(|_| format!("HTTP 404: comment {target}"))?;
        let parent = comments
            .iter()
            .find(|c| c["id"] == target)
            .ok_or_else(|| format!("HTTP 404: Not Found (comment {target})"))?
            .clone();
        if !parent["in_reply_to_id"].is_null() {
            return Err("HTTP 422: comment_id must be a top-level review comment".into());
        }
        let reply = json!({ "id": counter(&dir.join("next_id"))? + 1000, "in_reply_to_id": target,
            "pull_request_review_id": parent["pull_request_review_id"], "user": { "login": login },
            "body": body["body"], "path": parent["path"], "line": parent["line"], "side": parent["side"] });
        comments.push(reply.clone());
        reply
    } else {
        return Err(format!("HTTP 404: Not Found ({})", call.endpoint));
    };
    write_json(&dir.join("reviews.json"), &Value::Array(reviews))?;
    write_json(&dir.join("comments.json"), &Value::Array(comments))?;
    Ok(format!("{out}\n"))
}

/// GitHub's rules for a comment in a review: a line of the diff, a range inside one hunk.
fn check_inline(diff: &UnifiedDiff, c: &Value) -> Result<(), String> {
    let path = c["path"].as_str().ok_or("HTTP 422: path is required")?;
    let side = c["side"].as_str().unwrap_or("RIGHT");
    let line = c["line"].as_u64().ok_or("HTTP 422: line is required")?;
    if c["body"].as_str().is_none() {
        return Err("HTTP 422: body is required".into());
    }
    let at = diff
        .hunk_of(path, side, line)
        .ok_or_else(|| format!("HTTP 422: Line could not be resolved ({path} {side} {line})"))?;
    if let Some(start) = c["start_line"].as_u64() {
        let start_side = c["start_side"].as_str().unwrap_or(side);
        if diff.hunk_of(path, start_side, start) != Some(at) {
            return Err("HTTP 422: start_line must be part of the same hunk as the line".into());
        }
        if start_side == side && start >= line {
            return Err("HTTP 422: start_line must precede line".into());
        }
    }
    Ok(())
}

/// Adds one to the number in `file` and returns it.
fn counter(file: &Path) -> Result<u64, String> {
    let n = fs::read_to_string(file)
        .ok()
        .and_then(|t| t.trim().parse::<u64>().ok())
        .unwrap_or(0)
        + 1;
    fs::write(file, n.to_string()).map_err(|e| e.to_string())?;
    Ok(n)
}

fn list(dir: &Path, name: &str) -> Result<Vec<Value>, String> {
    let file = dir.join(name);
    if !file.exists() {
        return Ok(Vec::new());
    }
    match read_json(&file)? {
        Value::Array(items) => Ok(items),
        _ => Err(format!("{name} is not an array")),
    }
}

fn read_json(file: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))
}

fn write_json(file: &Path, value: &Value) -> Result<(), String> {
    fs::write(file, format!("{value:#}\n")).map_err(|e| e.to_string())
}

fn record(file: &Path, line: &Value) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(file)
        .map_err(|e| e.to_string())?;
    file.write_all(format!("{line}\n").as_bytes())
        .map_err(|e| e.to_string())
}
