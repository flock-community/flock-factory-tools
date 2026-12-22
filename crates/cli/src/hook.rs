//! `factory hook …`: the control room's two Claude Code hooks (DESIGN §4). Claude Code runs them
//! with the hook's JSON on stdin. A hook that fails must never block the person's session, so
//! every failure is one line on stderr and exit 0: Claude Code then goes on as if there was no
//! hook (exit 2 would block the prompt, checked against 2.1.352).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use runtime::{AnswerSource, Error, Event, Item, ItemKind, PsProcesses, Record, RunState, Store};
use serde_json::{Value, json};

/// Lines `user-prompt` adds to a message at most.
const MAX_LINES: usize = 60;
/// Shells nest in a command line at most this deep before the check gives up looking.
const MAX_NESTING: usize = 8;

#[derive(Subcommand, Debug)]
pub enum HookCommand {
    /// `UserPromptSubmit`: answers a typed `/gate <id> <answer> [notes]`; for any other message
    /// prints what happened in this repository's runs since the session's last message.
    ///
    /// Exit codes: 2 for a `/gate` line, with the outcome on stderr, so the prompt is blocked
    /// and no model turn runs; 0 anything else, also on a failure, which is one line on stderr.
    UserPrompt,
    /// `PreToolUse`: denies a tool call that runs `factory run answer`, `close`, `drive` or
    /// `resume` or `factory hook`, or writes under `.factory/` outside the caller's own run worktree.
    ///
    /// Exit codes: 2 denied, with the reason on stderr; 0 anything else, also on a failure.
    PreTool,
}

enum Verdict {
    Silent,
    /// On stdout, added to the model's context.
    Say(String),
    /// On stderr with exit 2: Claude Code blocks the prompt or the tool call and shows this.
    Block(String),
}

pub fn run(command: HookCommand) -> ExitCode {
    let (name, result) = match command {
        HookCommand::UserPrompt => ("user-prompt", read_input().and_then(|i| user_prompt(&i))),
        HookCommand::PreTool => ("pre-tool", read_input().and_then(|i| pre_tool(&i))),
    };
    match result {
        Ok(Verdict::Silent) => ExitCode::SUCCESS,
        Ok(Verdict::Say(text)) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Ok(Verdict::Block(reason)) => {
            eprintln!("{}", reason.trim_end());
            ExitCode::from(2)
        }
        Err(message) => {
            eprintln!("factory hook {name}: {}", message.replace('\n', " / "));
            ExitCode::SUCCESS
        }
    }
}

/// The fields both hooks use.
struct Input {
    session: String,
    cwd: PathBuf,
    raw: Value,
}

fn read_input() -> Result<Input, String> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| format!("stdin: {e}"))?;
    let raw: Value =
        serde_json::from_str(&text).map_err(|e| format!("stdin is not the hook's JSON: {e}"))?;
    let field = |key: &str| {
        raw[key]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("the hook's JSON has no `{key}`"))
    };
    Ok(Input {
        session: field("session_id")?,
        cwd: PathBuf::from(field("cwd")?),
        raw,
    })
}

/// DESIGN §4: both hooks do nothing for a worker, found by its process tree or by a session
/// the runtime recorded for it.
fn in_worker(repo: &Path, session: &str) -> Result<bool, String> {
    if runtime::find_worker(repo, &PsProcesses)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(true);
    }
    Ok(runs(repo).iter().any(|(_, store)| {
        store.events().is_ok_and(|events| {
            events.iter().any(|record| match &record.event {
                Event::StageStarted { session: s, .. }
                | Event::WorkerExited { session: s, .. }
                | Event::ChoiceStarted { session: s, .. }
                | Event::ChoiceExited { session: s, .. } => s == session,
                _ => false,
            })
        })
    }))
}

/// Every run directory of the repository, by id.
fn runs(repo: &Path) -> Vec<(String, Store)> {
    let mut found = Vec::new();
    if let Ok(entries) = fs::read_dir(repo.join(".factory").join("runs")) {
        for entry in entries.flatten() {
            let store = Store::open(entry.path());
            if store.dir().join("events.jsonl").is_file() {
                found.push((entry.file_name().to_string_lossy().into_owned(), store));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

fn product(cwd: &Path) -> Result<PathBuf, String> {
    runtime::product_repo(cwd).map_err(|e| e.to_string())
}

// ---- user-prompt

fn user_prompt(input: &Input) -> Result<Verdict, String> {
    let repo = product(&input.cwd)?;
    if in_worker(&repo, &input.session)? {
        return Ok(Verdict::Silent);
    }
    let prompt = input.raw["prompt"].as_str().unwrap_or_default().trim();
    if let Some(rest) = prompt.strip_prefix("/gate")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        if !from_claude_code_hook() {
            return Ok(Verdict::Silent);
        }
        // A session that begins with `/gate` hears next what the answer led to. Failing that
        // costs the session a summary, not the answer.
        let _ = begin_session(&repo, &input.session);
        // Blocked: the person reads the outcome, and no model turn sees or relays the answer.
        return Ok(Verdict::Block(gate(
            &repo,
            rest.trim_start(),
            &input.session,
        )));
    }
    news(&repo, &input.session)
}

/// Whether Claude Code itself started this process as a hook. It sets `CLAUDECODE` for hooks
/// and tool calls alike; only a hook gets `CLAUDE_PROJECT_DIR` and `AI_AGENT=…_harness`, a Bash
/// tool call gets `AI_AGENT=…_agent`. A model can set both by hand, so this stops a model that
/// runs the hook by mistake, not one that sets out to forge it: that one meets the deny rules
/// of `pre-tool` first. A line that fails this is no person's, so the hook stays silent.
fn from_claude_code_hook() -> bool {
    let agent = std::env::var("AI_AGENT").unwrap_or_default();
    std::env::var_os("CLAUDE_PROJECT_DIR").is_some() && !agent.ends_with("_agent")
}

fn gate(repo: &Path, args: &str, session: &str) -> String {
    let (id, rest) = word(args);
    if id.is_empty() || rest.trim().is_empty() {
        return format!(
            "factory: /gate needs an id and an answer: /gate <id> <answer> [notes]\n{}",
            waiting_block(repo)
        );
    }
    match answer_item(repo, id, rest, session) {
        Ok((answer, notes)) => format!(
            "factory: accepted {id}: {answer}{}. The run's `factory run drive` goes on; \
             if none is running, start one in a terminal.\n",
            notes.map_or(String::new(), |n| format!(" ({n})"))
        ),
        Err(error) => {
            let mut out = format!("factory: /gate refused: {error}\n");
            if matches!(error, Error::UnknownItem { .. }) {
                out.push_str(&waiting_block(repo));
            }
            out
        }
    }
}

/// The first word, and the rest after the whitespace that follows it.
fn word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    match text.find(char::is_whitespace) {
        Some(end) => (&text[..end], text[end..].trim_start()),
        None => (text, ""),
    }
}

/// What `factory run answer` does, without its refusal of a Claude Code process: the hook is
/// the one way in that a person's typed line takes. A gate's answer is one word with notes
/// after it; a question's answer is all of `rest`.
fn answer_item<'a>(
    repo: &Path,
    id: &str,
    rest: &'a str,
    session: &str,
) -> Result<(&'a str, Option<&'a str>), Error> {
    let unknown = || Error::UnknownItem { id: id.to_string() };
    let (run, _) = id.rsplit_once('.').ok_or_else(unknown)?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if run.is_empty() || run.starts_with('.') || !run.chars().all(plain) {
        return Err(unknown());
    }
    let store = Store::open(repo.join(".factory").join("runs").join(run));
    if !store.dir().join("events.jsonl").is_file() {
        return Err(unknown());
    }
    let question = store
        .state()?
        .items
        .iter()
        .any(|item| item.id == id && item.answers.is_empty());
    let (answer, notes) = if question {
        (rest.trim(), None)
    } else {
        let (answer, notes) = word(rest);
        (answer, Some(notes.trim()).filter(|n| !n.is_empty()))
    };
    let source = AnswerSource::ControlRoom {
        session: session.to_string(),
    };
    runtime::answer(&store, id, answer, notes, &source)?;
    Ok((answer, notes))
}

/// `.factory/control/<session>.json`: per run, how many of its events this session has seen.
fn control_file(repo: &Path, session: &str) -> Result<PathBuf, String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    if session.is_empty() || session.len() > 128 || !session.chars().all(plain) {
        return Err(format!("session id {session:?} can't name a file"));
    }
    Ok(repo
        .join(".factory")
        .join("control")
        .join(format!("{session}.json")))
}

/// Writes the session's control file with every run's events as seen, unless it has one.
fn begin_session(repo: &Path, session: &str) -> Result<(), String> {
    let path = control_file(repo, session)?;
    let runs = runs(repo);
    if path.exists() || runs.is_empty() {
        return Ok(());
    }
    let shown = runs
        .iter()
        .filter_map(|(id, store)| Some((id.clone(), store.events().ok()?.len())))
        .collect();
    save(&path, &shown)
}

fn news(repo: &Path, session: &str) -> Result<Verdict, String> {
    let runs = runs(repo);
    if runs.is_empty() {
        return Ok(Verdict::Silent);
    }
    let path = control_file(repo, session)?;
    let seen: Option<BTreeMap<String, usize>> = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| serde_json::from_value(value["shown"].clone()).ok());
    let mut lines: Vec<String> = Vec::new();
    let mut shown = BTreeMap::new();
    let mut open: Vec<Item> = Vec::new();
    for (id, store) in &runs {
        let (Ok(events), Ok(state)) = (store.events(), store.state()) else {
            continue;
        };
        if !state.status.finished() {
            open.extend(runtime::questions(store).unwrap_or_default());
        }
        match &seen {
            // A session's first message: where each unfinished run is, not its history.
            None => {
                if !state.status.finished() {
                    lines.push(summary(&state));
                }
            }
            Some(seen) => {
                // A count past the end is a run directory made anew: all of it is news.
                let from = seen
                    .get(id)
                    .copied()
                    .filter(|&n| n <= events.len())
                    .unwrap_or(0);
                if from < events.len() {
                    lines.push(format!("run {id} ({}):", word_of(&state.status)));
                    lines.extend(
                        (from..events.len()).map(|at| format!("  {}", describe(&events, at))),
                    );
                }
            }
        }
        shown.insert(id.clone(), events.len());
    }
    if !lines.is_empty() && !open.is_empty() {
        lines.push("waiting for you:".to_string());
        lines.extend(open.iter().flat_map(item_lines));
    }
    save(&path, &shown)?;
    if lines.is_empty() {
        return Ok(Verdict::Silent);
    }
    let heading = match seen {
        None => "factory: unfinished runs in this repository",
        Some(_) => "factory: what happened since your last message",
    };
    let mut out = format!("{heading}\n");
    let more = lines.len().saturating_sub(MAX_LINES - 1);
    let cut = if more > 0 { MAX_LINES - 1 } else { lines.len() };
    for line in &lines[..cut] {
        let _ = writeln!(out, "{line}");
    }
    if more > 0 {
        let _ = writeln!(out, "… {more} more, see `factory run status`");
    }
    Ok(Verdict::Say(out))
}

fn save(path: &Path, shown: &BTreeMap<String, usize>) -> Result<(), String> {
    let dir = path.parent().unwrap_or(path);
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // Two prompts of one session at once must not leave half a file.
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let text = json!({ "shown": shown }).to_string() + "\n";
    fs::write(&temp, text).map_err(|e| format!("{}: {e}", temp.display()))?;
    fs::rename(&temp, path).map_err(|e| format!("{}: {e}", path.display()))
}

fn summary(state: &RunState) -> String {
    let mut line = format!("run {}: {}", state.id, word_of(&state.status));
    if !state.current.is_empty() {
        let _ = write!(line, ", current {}", state.current.join(", "));
    }
    if let Some(ticket) = &state.ticket {
        let _ = write!(line, ", ticket {ticket}");
    }
    if let Some(failure) = &state.failure {
        let _ = write!(line, ", {}", failure.replace('\n', " / "));
    }
    line
}

fn waiting_block(repo: &Path) -> String {
    let open: Vec<Item> = runs(repo)
        .iter()
        .filter_map(|(_, store)| runtime::questions(store).ok())
        .flatten()
        .collect();
    if open.is_empty() {
        return "nothing waits for an answer\n".to_string();
    }
    let mut out = "waiting for you:\n".to_string();
    for line in open.iter().flat_map(item_lines) {
        let _ = writeln!(out, "{line}");
    }
    out
}

fn item_lines(item: &Item) -> Vec<String> {
    let stage = item.stage.as_deref().unwrap_or("start");
    let what = match (&item.kind, &item.gate) {
        (ItemKind::Gate, Some(gate)) => format!("gate {gate} of {stage}"),
        (kind, _) => format!("{} of {stage}", word_of(kind)),
    };
    let how = if item.answers.is_empty() {
        format!("/gate {} <answer>", item.id)
    } else {
        format!("/gate {} <{}> [notes]", item.id, item.answers.join("|"))
    };
    let mut lines = vec![format!(
        "  {}  {what}, round {}: answer with {how}",
        item.id, item.round
    )];
    lines.extend(item.prompt.lines().map(|line| format!("    {line}")));
    if let Some(suggested) = &item.suggested {
        lines.push(format!("    suggested: {}", suggested.replace('\n', " / ")));
    }
    lines
}

/// An event as `run status` prints it; an opened item with the control room's way to answer it.
fn describe(records: &[Record], at: usize) -> String {
    let record = &records[at];
    match &record.event {
        Event::ItemOpened(item) => {
            let gate = item
                .gate
                .as_deref()
                .map_or(String::new(), |g| format!(" {g}"));
            format!(
                "{} item-opened {} {}{gate} of {}",
                record.at,
                item.id,
                word_of(&item.kind),
                item.stage.as_deref().unwrap_or("start")
            )
        }
        _ => crate::run::describe_in(records, at),
    }
}

/// A value's JSON spelling, for enums that serialize as one word.
fn word_of(value: &impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

// ---- pre-tool

/// Decides from the input first: a Bash command by its text alone, a file tool call by its
/// path. Only a write into a run's worktree needs to know who is calling. This runs on every
/// tool call, workers' included, so everything else returns without reading anything.
fn pre_tool(input: &Input) -> Result<Verdict, String> {
    let tool_input = &input.raw["tool_input"];
    match input.raw["tool_name"].as_str().unwrap_or_default() {
        // Denied in a worker too: its settings deny these commands anyway.
        "Bash" => {
            let command = tool_input["command"].as_str().unwrap_or_default();
            Ok(match forbidden(command) {
                Some(found) => Verdict::Block(format!(
                    "factory: `{found}` is for a person in a terminal (or `/gate` in this session), never a tool call"
                )),
                None => Verdict::Silent,
            })
        }
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            let path = tool_input["file_path"]
                .as_str()
                .or_else(|| tool_input["notebook_path"].as_str())
                .unwrap_or_default();
            if path.is_empty() {
                return Ok(Verdict::Silent);
            }
            let Ok(repo) = product(&input.cwd) else {
                return Ok(Verdict::Silent);
            };
            let Some(inside) = under_factory(&repo, &input.cwd, path) else {
                return Ok(Verdict::Silent);
            };
            // A worker writes in its own run's worktree, which lives under `.factory/`.
            if let Some(run) = worktree_run(&inside) {
                let worker = match crate::review::confined_worker()? {
                    Some((_, worker)) => Some(worker),
                    None => runtime::find_worker(&repo, &PsProcesses).map_err(|e| e.to_string())?,
                };
                if worker.is_some_and(|w| w.run == run) {
                    return Ok(Verdict::Silent);
                }
            }
            Ok(Verdict::Block(format!(
                "factory: {path} is under .factory/, which only the runtime and its workers write"
            )))
        }
        _ => Ok(Verdict::Silent),
    }
}

/// The path's components below the main checkout's `.factory/`, if it is there, also through
/// `..` or a symbolic link.
fn under_factory(repo: &Path, cwd: &Path, path: &str) -> Option<Vec<String>> {
    let factory = repo.join(".factory");
    let target = lexical(&cwd.join(path));
    let below = |path: &Path, dir: &Path| {
        path.strip_prefix(dir).ok().map(|rest| {
            rest.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect()
        })
    };
    below(&target, &lexical(&factory)).or_else(|| below(&resolved(&target), &resolved(&factory)))
}

/// `<run>` of a path `runs/<run>/worktree/…` below `.factory/`.
fn worktree_run(inside: &[String]) -> Option<&str> {
    match inside {
        [runs, run, worktree, _, ..] if runs == "runs" && worktree == "worktree" => Some(run),
        _ => None,
    }
}

/// `.` and `..` taken out without touching the disk.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The path with the symbolic links of its longest existing ancestor resolved.
fn resolved(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut existing = path.to_path_buf();
    loop {
        if let Ok(real) = fs::canonicalize(&existing) {
            return rest.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        match (
            existing.file_name().map(|n| n.to_owned()),
            existing.parent(),
        ) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// The first `factory run answer|close|drive|resume` or `factory hook` the command line runs, if
/// any.
/// Best effort: it reads the line as a shell would, split at `;`, `&&`, `||`, `|`, `&`,
/// newlines, parentheses, braces, `$(…)` and backticks, looks past variable assignments, `env`
/// and other prefix commands, into `sh -c`/`bash -c` scripts and `eval`, and takes any path to
/// a program named `factory`. A command built at run time (a variable, `xargs`, a script file)
/// gets past it; DESIGN's `CLAUDECODE` refusal in `run answer` and the worker check don't.
fn forbidden(command: &str) -> Option<String> {
    forbidden_in(command, 0)
}

fn forbidden_in(script: &str, depth: usize) -> Option<String> {
    if depth > MAX_NESTING {
        return None;
    }
    commands(script)
        .iter()
        .find_map(|words| forbidden_command(words, depth))
}

fn forbidden_command(words: &[String], depth: usize) -> Option<String> {
    let mut rest = words;
    loop {
        let (first, tail) = rest.split_first()?;
        let program = first.rsplit('/').next().unwrap_or(first);
        let is_assignment = first.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        match program {
            _ if is_assignment => rest = tail,
            "env" | "command" | "exec" | "nohup" | "time" | "nice" | "setsid" | "stdbuf"
            | "timeout" | "sudo" => rest = skip_options(tail),
            "sh" | "bash" | "zsh" | "dash" | "ksh" => return shell_script(tail, depth),
            "eval" => {
                let script: Vec<&str> = tail.iter().map(String::as_str).collect();
                return forbidden_in(&script.join(" "), depth + 1);
            }
            "factory" => {
                let args: Vec<&str> = tail
                    .iter()
                    .map(String::as_str)
                    .filter(|a| !a.starts_with('-'))
                    .collect();
                return match args.as_slice() {
                    ["run", sub @ ("answer" | "close" | "drive" | "resume"), ..] => {
                        Some(format!("factory run {sub}"))
                    }
                    ["hook", ..] => Some("factory hook".to_string()),
                    _ => None,
                };
            }
            _ => return None,
        }
    }
}

/// Past a prefix command's options, an option's value (`env -u NAME`, `nice -n 5`) and a
/// duration (`timeout 5`).
fn skip_options(words: &[String]) -> &[String] {
    let mut rest = words;
    while let Some((first, tail)) = rest.split_first() {
        let takes_value = matches!(first.as_str(), "-u" | "--unset" | "-C" | "--chdir" | "-n");
        let is_option = first.starts_with('-') && first != "-";
        let is_number = first.chars().next().is_some_and(|c| c.is_ascii_digit());
        if takes_value {
            rest = tail.get(1..).unwrap_or_default();
        } else if is_option || is_number {
            rest = tail;
        } else {
            break;
        }
    }
    rest
}

/// The `-c` script of a shell's arguments, checked as a command line of its own.
fn shell_script(args: &[String], depth: usize) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg.starts_with('-') && !arg.starts_with("--") && arg.contains('c') {
            return forbidden_in(iter.next()?, depth + 1);
        }
        if !arg.starts_with('-') {
            return None;
        }
    }
    None
}

/// The simple commands of a shell text, each as its words with quotes taken off.
fn commands(text: &str) -> Vec<Vec<String>> {
    let mut lexer = Lexer::default();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if lexer.double {
            match c {
                '"' => lexer.double = false,
                '\\' if next.is_some() => {
                    lexer.word.push(chars[i + 1]);
                    i += 1;
                }
                // A substitution inside double quotes runs a command of its own, whose words
                // split as unquoted ones.
                '`' => {
                    lexer.end_command();
                    lexer.double = false;
                }
                '$' if next == Some('(') => {
                    lexer.end_command();
                    lexer.double = false;
                    i += 1;
                }
                _ => lexer.word.push(c),
            }
            i += 1;
            continue;
        }
        match c {
            '\'' => {
                lexer.in_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    lexer.word.push(chars[i]);
                    i += 1;
                }
            }
            '"' => {
                lexer.in_word = true;
                lexer.double = true;
            }
            '\\' => {
                lexer.in_word = true;
                if let Some(next) = next {
                    if next != '\n' {
                        lexer.word.push(next);
                    }
                    i += 1;
                }
            }
            ' ' | '\t' => lexer.end_word(),
            '$' if next == Some('(') => {
                lexer.end_command();
                i += 1;
            }
            ';' | '&' | '|' | '\n' | '(' | ')' | '`' | '{' | '}' => lexer.end_command(),
            '<' | '>' => {
                lexer.end_word();
                // `2>&1` and `>>`: the operator, then its target word, which is no argument.
                while matches!(chars.get(i + 1), Some('>' | '&' | '<')) {
                    i += 1;
                }
                lexer.redirect = true;
            }
            _ => {
                lexer.in_word = true;
                lexer.word.push(c);
            }
        }
        i += 1;
    }
    lexer.end_command();
    lexer.commands
}

#[derive(Default)]
struct Lexer {
    commands: Vec<Vec<String>>,
    words: Vec<String>,
    word: String,
    in_word: bool,
    double: bool,
    redirect: bool,
}

impl Lexer {
    fn end_word(&mut self) {
        if self.in_word {
            let word = std::mem::take(&mut self.word);
            // A redirection's target is a file name, not an argument: `>log factory …` must
            // still start with `factory`.
            if !std::mem::take(&mut self.redirect) {
                self.words.push(word);
            }
            self.in_word = false;
        }
    }

    fn end_command(&mut self) {
        self.end_word();
        self.redirect = false;
        if !self.words.is_empty() {
            self.commands.push(std::mem::take(&mut self.words));
        }
    }
}
