//! `factory logs`: what a stage's worker did, from the output kept beside its input (DESIGN §4).

use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread::sleep;
use std::time::Duration;

use clap::Args;
use runtime::{DriverLock, OUTPUT, OUTPUT_REMOVED, Store};
use serde_json::Value;

use crate::run::{Fail, cut, product, resolve_or_last, took};
use crate::watch::{driver, not_a_worker, printable};

const POLL: Duration = Duration::from_secs(1);
/// Lines shown of what a tool gave back.
const ANSWER_LINES: usize = 3;
/// Characters shown of one line of a tool call or of its answer.
const LINE_CHARS: usize = 300;

#[derive(Args, Debug)]
#[command(allow_missing_positional = true)]
pub struct LogsArgs {
    /// The run [default: the only unfinished run, or else the last one].
    run: Option<String>,
    /// The stage.
    #[arg(required = true)]
    stage: String,
    /// Its round [default: the last].
    #[arg(long, value_name = "N")]
    round: Option<u64>,
    /// Go on until its worker has ended.
    #[arg(long, short)]
    follow: bool,
    /// The lines as Claude Code printed them.
    #[arg(long)]
    json: bool,
}

pub fn run(args: &LogsArgs) -> ExitCode {
    match show(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail(code, message)) => {
            eprintln!("factory logs: {message}");
            ExitCode::from(code)
        }
    }
}

fn show(args: &LogsArgs) -> Result<(), Fail> {
    not_a_worker()?;
    let repo = product()?;
    let store = resolve_or_last(&repo, args.run.clone())?;
    let state = store.state()?;
    let last = state.stage(&args.stage).round;
    if last == 0 {
        let began = state.stages.iter().filter(|(_, stage)| stage.round > 0);
        let names: Vec<&str> = began.map(|(name, _)| name.as_str()).collect();
        return Err(Fail::usage(format!(
            "stage `{}` has not started in run {}; these have: {}",
            args.stage,
            state.id,
            names.join(", ")
        )));
    }
    let round = args.round.unwrap_or(last);
    if round == 0 || round > last {
        return Err(Fail::usage(format!(
            "`{}` has had {last} rounds in run {}",
            args.stage, state.id
        )));
    }
    let dir = store.worker_dir(&args.stage, round);
    let mut follow = Follow::new(&dir);
    loop {
        // Before the read: a worker that ended since has printed its last by then.
        let goes_on = args.follow && going(&repo, &store, &args.stage, round)?;
        let mut out = io::stdout().lock();
        let mut failed = None;
        let there = follow
            .read(|line| {
                let result = match args.json {
                    true => writeln!(out, "{line}"),
                    false => entries(line).iter().try_for_each(|l| writeln!(out, "{l}")),
                };
                failed = failed.take().or(result.err());
            })
            .map_err(|e| Fail::usage(format!("{}: {e}", dir.join(OUTPUT).display())))?;
        // Whoever read this, such as `head`, has gone.
        if failed.is_some() || out.flush().is_err() {
            return Ok(());
        }
        drop(out);
        if !goes_on {
            return match there {
                true => Ok(()),
                false => Err(Fail(1, missing(&dir).to_string())),
            };
        }
        sleep(POLL);
    }
}

/// Whether more can come of this round.
fn going(repo: &Path, store: &Store, stage: &str, round: u64) -> Result<bool, Fail> {
    let state = store.state()?;
    let stage = state.stage(stage);
    Ok(!state.status.finished()
        && stage.active()
        && stage.round == round
        && matches!(driver(repo, store)?, DriverLock::Held(_)))
}

/// Why there is no output.
pub(crate) fn missing(dir: &Path) -> &'static str {
    match dir.join(OUTPUT_REMOVED).exists() {
        true => "its output was removed to save space",
        false => "no output was recorded",
    }
}

/// Reads on in a worker's output where it stopped before.
pub(crate) struct Follow {
    path: PathBuf,
    at: u64,
}

impl Follow {
    pub(crate) fn new(worker_dir: &Path) -> Follow {
        Follow {
            path: worker_dir.join(OUTPUT),
            at: 0,
        }
    }

    /// Every whole line since the last read; `false` when there is no output.
    pub(crate) fn read(&mut self, mut each: impl FnMut(&str)) -> io::Result<bool> {
        let mut file = match File::open(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            file => file?,
        };
        file.seek(SeekFrom::Start(self.at))?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            // The rest of a line that is being written is there at the next read.
            if !line.ends_with(b"\n") {
                return Ok(true);
            }
            self.at += read as u64;
            each(String::from_utf8_lossy(&line).trim_end());
        }
    }
}

/// A printed line as a person reads it: what the agent said, the tools it used and how they
/// answered. Empty for a line that says nothing to a person.
pub(crate) fn entries(line: &str) -> Vec<String> {
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        return vec![tidy(line)];
    };
    let blocks = event["message"]["content"].as_array();
    let blocks = blocks.into_iter().flatten();
    match event["type"].as_str() {
        Some("system") if event["subtype"] == "init" => {
            let model = event["model"].as_str().unwrap_or("unknown model");
            vec![tidy(&format!("── started with {model}"))]
        }
        Some("assistant") => blocks.flat_map(said).collect(),
        Some("user") => blocks.flat_map(answered).collect(),
        Some("result") => vec![ended(&event)],
        _ => Vec::new(),
    }
}

fn said(block: &Value) -> Vec<String> {
    match block["type"].as_str() {
        Some("text") => {
            let text = block["text"].as_str().unwrap_or_default();
            text.trim().lines().map(tidy).collect()
        }
        Some("tool_use") => {
            let input = &block["input"];
            let telling = ["command", "file_path", "pattern", "path", "skill", "url"];
            let what = telling.iter().find_map(|name| input[*name].as_str());
            let what = what.map_or_else(|| input.to_string(), str::to_string);
            let first = what.trim().lines().next().unwrap_or_default();
            let more = if what.trim().lines().count() > 1 {
                " …"
            } else {
                ""
            };
            let name = block["name"].as_str().unwrap_or("a tool");
            vec![format!("→ {}{more}", short(&format!("{name}: {first}")))]
        }
        _ => Vec::new(),
    }
}

fn answered(block: &Value) -> Vec<String> {
    if block["type"] != "tool_result" {
        return Vec::new();
    }
    let content = &block["content"];
    let parts = content.as_array().into_iter().flatten();
    let parts: Vec<&str> = parts.filter_map(|part| part["text"].as_str()).collect();
    let text = content
        .as_str()
        .map_or_else(|| parts.join("\n"), str::to_string);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let sign = if block["is_error"] == true {
        "  ✗ "
    } else {
        "    "
    };
    let shown = lines.iter().take(ANSWER_LINES);
    let mut shown: Vec<String> = shown.map(|l| format!("{sign}{}", short(l))).collect();
    if lines.len() > ANSWER_LINES {
        shown.push(format!("    … {} more lines", lines.len() - ANSWER_LINES));
    }
    shown
}

fn ended(event: &Value) -> String {
    let how = event["subtype"].as_str().unwrap_or("no result");
    let mut line = format!("── ended: {how}");
    if let Some(turns) = event["num_turns"].as_u64() {
        line.push_str(&format!(", {turns} turns"));
    }
    if let Some(millis) = event["duration_ms"].as_u64() {
        line.push_str(&format!(", {}", took(millis)));
    }
    if let Some(cost) = event["total_cost_usd"].as_f64() {
        line.push_str(&format!(", ${cost:.2}"));
    }
    tidy(&line)
}

fn tidy(line: &str) -> String {
    printable(line).replace('\t', "    ")
}

fn short(line: &str) -> String {
    cut(&tidy(line), LINE_CHARS)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_log_reads_as_what_was_said_and_done() {
        let text = "one\ntwo\n\nthree\nfour\nfive";
        let lines = [
            json!({ "type": "system", "subtype": "init", "model": "haiku" }),
            json!({ "type": "system", "subtype": "other" }),
            json!({ "type": "assistant", "message": { "content": [
                { "type": "thinking", "thinking": "hm" },
                { "type": "text", "text": "I look first.\nThen\tI write." },
                { "type": "tool_use", "name": "Bash", "input": { "command": "ls\npwd" } },
                { "type": "tool_use", "name": "Other", "input": { "n": 1 } },
            ] } }),
            json!({ "type": "user", "message": { "content": [
                { "type": "tool_result", "content": text },
                { "type": "tool_result", "is_error": true, "content": [{ "type": "text", "text": "no\u{1b}[2J" }] },
            ] } }),
            json!({ "type": "result", "subtype": "success", "num_turns": 3, "duration_ms": 61000, "total_cost_usd": 0.5 }),
        ];
        let shown: Vec<String> = lines.iter().flat_map(|l| entries(&l.to_string())).collect();
        assert_eq!(
            shown,
            [
                "── started with haiku",
                "I look first.",
                "Then    I write.",
                "→ Bash: ls …",
                "→ Other: {\"n\":1}",
                "    one",
                "    two",
                "    three",
                "    … 2 more lines",
                "  ✗ no\u{fffd}[2J",
                "── ended: success, 3 turns, 1 min, $0.50",
            ]
        );
        assert_eq!(entries("not json"), ["not json"]);
    }

    #[test]
    fn a_line_that_is_being_written_is_read_once_it_is_whole() {
        let dir = std::env::temp_dir().join(format!("factory-follow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut follow = Follow::new(&dir);
        assert!(!follow.read(|_| {}).unwrap());
        let mut log = runtime::output_log(&dir).unwrap();
        let mut seen = Vec::new();
        for part in ["one\ntw", "o\n", "three\n"] {
            log.write_all(part.as_bytes()).unwrap();
            follow.read(|line| seen.push(line.to_string())).unwrap();
        }
        assert_eq!(seen, ["one", "two", "three"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
