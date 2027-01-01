//! A scripted worker program for the `factory run` tests, started with
//! `factory run drive --launcher factory-test-worker`. Not a user command.
//!
//! It reads the launch request on stdin and the script named by `FACTORY_TEST_WORKER_SCRIPT`:
//!
//! ```json
//! { "factory": "<the factory binary>", "calls": "<a JSON-lines file>",
//!   "plays": { "<stage>" | "choice:<stage>" | "choice:start": [ <play>, … ] } }
//! ```
//!
//! Every launch appends `{"key", "request"}` to `calls`. The n-th launch of a key plays its
//! n-th play, the last one once the list runs out. A play, in this order:
//! `write` (`{path: content}` in the worktree, `null` removes), `shell` (`sh -c` in the
//! worktree), `orf` (events appended with `factory review append`, as a file, on stdin and
//! inline in turn), `factory` (argument lists run as `factory …`), `child` (start `sleep 60` in
//! the worker's group and write its pid to this path), `session_child` (the same with `setsid`,
//! outside the worker's group), `sleep_ms`, then `stdout` (printed as
//! is) or `result` (printed as JSON; `session_id` defaults to the request's session), and
//! `exit` (default 0). A stage without plays ends `done`; a choice without one exits 1. What
//! `orf`, `factory` and `shell` got back is appended to `calls` under `orf:<key>`,
//! `factory:<key>` and `shell:<key>`.
//!
//! Called as `gh` (through a link of that name) it is a fake `gh api` for one repository,
//! `flock/price-service` with default branch `main`, or what `<log>.default-branch` holds: it
//! appends `{args, stdin, cwd}` to
//! `FACTORY_TEST_GH_LOG`, answers `repos/{owner}/{repo}`, lists the pull requests of a head
//! and opens one, kept in `<log>.pulls` so a later call finds it, shows and closes one, and takes
//! a comment. With `FACTORY_TEST_GH_EXIT`
//! set to another code than 0 every call fails with it.
//!
//! Called as `claude` it is a fake Claude Code: see [`claude`]. It records `{argv, stdin, cwd,
//! session, env}` (`env` holds the variables Claude Code reads its settings from) as the request and plays the same plays; `factory` in the script may be a plain name, found on
//! the `PATH` the launcher gave it. Asked for `stream-json` it first prints the lines in `stream`.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output, Stdio};
use std::thread::sleep;
use std::time::Duration;

use serde_json::{Value, json};

fn main() -> ExitCode {
    let called = std::env::args().next().unwrap_or_default();
    let name = Path::new(&called)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    let result = match name.as_deref() {
        Some("gh") => gh(),
        Some("claude") => claude(Path::new(&called)),
        _ => play(),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("factory-test-worker: {message}");
            ExitCode::from(1)
        }
    }
}

fn gh() -> Result<u8, String> {
    const REPOSITORY: &str = "repos/{owner}/{repo}";
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stdin = String::new();
    if args.iter().any(|arg| arg == "--input") {
        std::io::stdin()
            .read_to_string(&mut stdin)
            .map_err(|e| e.to_string())?;
    }
    let log = std::env::var("FACTORY_TEST_GH_LOG").map_err(|_| "FACTORY_TEST_GH_LOG is not set")?;
    let line = json!({ "args": args, "stdin": stdin, "cwd": std::env::current_dir().ok() });
    record(Path::new(&log), &line)?;
    let code: u8 = std::env::var("FACTORY_TEST_GH_EXIT")
        .ok()
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    if code != 0 {
        eprintln!("gh: HTTP 401: Bad credentials");
        return Ok(code);
    }
    if args.first().map(String::as_str) != Some("api") {
        return Err(format!("only `gh api` is played, not {args:?}"));
    }
    let pulls_file = PathBuf::from(format!("{log}.pulls"));
    let mut pulls: Vec<Value> = fs::read_to_string(&pulls_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let post = args.windows(2).any(|pair| pair == ["--method", "POST"]);
    let endpoint = args.last().map(String::as_str).unwrap_or_default();
    let answer = if endpoint == REPOSITORY {
        let default = fs::read_to_string(format!("{log}.default-branch"))
            .map_or_else(|_| "main".to_string(), |b| b.trim().to_string());
        json!({ "default_branch": default, "owner": { "login": "flock" } })
    } else if let Some(query) = endpoint.strip_prefix(&format!("{REPOSITORY}/pulls?head=flock:")) {
        let head = query.split('&').next().unwrap_or_default();
        pulls.retain(|pull| pull["head"]["ref"] == head);
        json!(pulls)
    } else if post && endpoint == format!("{REPOSITORY}/pulls") {
        let asked: Value = serde_json::from_str(&stdin).map_err(|e| e.to_string())?;
        let number = 7 + pulls.len();
        let pull = json!({
            "number": number,
            "html_url": format!("https://github.example/flock/price-service/pull/{number}"),
            "head": { "ref": asked["head"] },
            "base": { "ref": asked["base"] },
            "state": "open",
            "merged": false,
        });
        pulls.push(pull.clone());
        fs::write(&pulls_file, json!(pulls).to_string()).map_err(|e| e.to_string())?;
        pull
    } else if let Some(number) = endpoint.strip_prefix(&format!("{REPOSITORY}/pulls/")) {
        let pull = pulls
            .iter_mut()
            .find(|pull| pull["number"].as_u64() == number.parse().ok())
            .ok_or("gh: HTTP 404: Not Found")?;
        if args.windows(2).any(|pair| pair == ["--method", "PATCH"]) {
            let asked: Value = serde_json::from_str(&stdin).map_err(|e| e.to_string())?;
            pull["state"] = asked["state"].clone();
        }
        let mut pull = pull.clone();
        fs::write(&pulls_file, json!(pulls).to_string()).map_err(|e| e.to_string())?;
        // Where the branch is on `origin`, as GitHub would say.
        let branch = format!("refs/heads/{}", pull["head"]["ref"].as_str().unwrap_or(""));
        let listed = Command::new("git")
            .args(["ls-remote", "origin", &branch])
            .output();
        let listed =
            String::from_utf8_lossy(&listed.map_err(|e| e.to_string())?.stdout).into_owned();
        pull["head"]["sha"] = json!(listed.split('\t').next());
        pull
    } else if post && endpoint.starts_with(&format!("{REPOSITORY}/issues/")) {
        json!({})
    } else {
        return Err(format!("no answer for `gh {}`", args.join(" ")));
    };
    println!("{answer}");
    Ok(0)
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

fn outcome(output: &Output) -> Value {
    json!({
        "code": output.status.code(),
        "stdout": String::from_utf8_lossy(&output.stdout),
        "stderr": String::from_utf8_lossy(&output.stderr),
    })
}

fn play() -> Result<u8, String> {
    let mut stdin = String::new();
    std::io::stdin()
        .read_to_string(&mut stdin)
        .map_err(|e| e.to_string())?;
    let request: Value = serde_json::from_str(&stdin).map_err(|e| e.to_string())?;
    let script_path = std::env::var("FACTORY_TEST_WORKER_SCRIPT")
        .map_err(|_| "FACTORY_TEST_WORKER_SCRIPT is not set".to_string())?;
    let script: Value = read_json(Path::new(&script_path))?;

    let stage = request["stage"].as_str().unwrap_or("start");
    let key = match request["purpose"]["kind"].as_str() {
        Some("choice") => format!("choice:{stage}"),
        _ => stage.to_string(),
    };
    let worktree = PathBuf::from(request["worktree"].as_str().ok_or("no worktree")?);
    let dir = PathBuf::from(request["dir"].as_str().ok_or("no dir")?);
    let play = Play::new(&script, &key, &request, &worktree, &dir)?;
    play.act()?;
    if let Some(text) = play.play["stdout"].as_str() {
        print!("{text}");
    } else {
        let mut result = match &play.play["result"] {
            Value::Object(_) => play.play["result"].clone(),
            _ => json!({
                "structured_output": { "status": "done", "summary": format!("{key} done") },
                "cost_usd": 0.01,
                "turns": 1,
            }),
        };
        if result.get("session_id").is_none() {
            result["session_id"] = request["session"].clone();
        }
        println!("{result}");
    }
    play.exit()
}

/// Claude Code 2.1.352 as far as the launcher sees it: `--version`, the flags, stdin, and
/// one result object on stdout. The key of a play is the worker, read from `--settings`
/// (`.factory/workers/<worker>/settings.json`), or `choice:<worker>` when the result schema
/// asks for a choice. The script is `FACTORY_TEST_WORKER_SCRIPT`, else `script.json` beside
/// the link; its `version` replaces the version this fake reports. A play's `result` is
/// merged over a successful result; `session_id` defaults to the `--session-id` or
/// `--resume` value.
fn claude(called: &Path) -> Result<u8, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The doctor's question whether an agent is signed in, which has no script.
    if args.iter().any(|arg| arg == "--no-session-persistence") {
        if std::env::var("CLAUDE_CODE_OAUTH_TOKEN").as_deref() == Ok("test") {
            println!("ready");
            return Ok(0);
        }
        println!("Not logged in");
        return Ok(1);
    }
    let script_path = std::env::var_os("FACTORY_TEST_WORKER_SCRIPT")
        .map(PathBuf::from)
        .or_else(|| called.parent().map(|dir| dir.join("script.json")))
        .ok_or("no script: set FACTORY_TEST_WORKER_SCRIPT or call claude by its path")?;
    let script: Value = read_json(&script_path)?;
    if args.iter().any(|arg| arg == "--version") {
        let version = script["version"].as_str().unwrap_or("2.1.352");
        println!("{version} (Claude Code)");
        return Ok(0);
    }
    let value = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|at| args.get(at + 1))
            .cloned()
    };
    let mut stdin = String::new();
    std::io::stdin()
        .read_to_string(&mut stdin)
        .map_err(|e| e.to_string())?;
    let settings = PathBuf::from(value("--settings").ok_or("no --settings")?);
    let worker = settings
        .parent()
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("--settings is not in a worker's directory")?;
    let choice = value("--json-schema").is_some_and(|schema| schema.contains("\"choice\""));
    let key = if choice {
        format!("choice:{worker}")
    } else {
        worker
    };
    let session = value("--session-id")
        .or_else(|| value("--resume"))
        .unwrap_or_default();
    let worktree = std::env::current_dir().map_err(|e| e.to_string())?;
    let env: serde_json::Map<String, Value> = std::env::vars()
        .filter(|(name, _)| name.starts_with("CLAUDE_CODE_DISABLE_") || name.starts_with("BASH_"))
        .map(|(name, value)| (name, value.into()))
        .collect();
    let request = json!({
        "argv": args,
        "stdin": stdin,
        "cwd": worktree,
        "session": session,
        "env": env,
    });
    let dir = script_path
        .parent()
        .map(Path::to_path_buf)
        .ok_or("the script has no directory")?;
    let play = Play::new(&script, &key, &request, &worktree, &dir)?;
    if args.iter().any(|arg| arg == "stream-json") {
        for event in play.play["stream"].as_array().into_iter().flatten() {
            println!("{event}");
        }
    }
    play.act()?;
    if let Some(text) = play.play["stdout"].as_str() {
        print!("{text}");
    } else {
        let structured = if choice {
            json!({ "choice": "nowhere" })
        } else {
            json!({ "status": "done", "summary": format!("{key} done") })
        };
        let mut result = json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "num_turns": 2,
            "total_cost_usd": 0.02,
            "duration_ms": 1500,
            "session_id": session,
            "structured_output": structured,
            "permission_denials": [],
        });
        if let Value::Object(fields) = &play.play["result"] {
            for (name, field) in fields {
                result[name] = field.clone();
            }
        }
        println!("{result}");
    }
    play.exit()
}

/// One launch's play: what the scripted worker does before it prints its result.
struct Play<'a> {
    play: Value,
    key: String,
    index: usize,
    script: &'a Value,
    calls: PathBuf,
    worktree: &'a Path,
    dir: &'a Path,
}

impl<'a> Play<'a> {
    /// The n-th play of `key`, after recording this launch's `request` in `calls`.
    fn new(
        script: &'a Value,
        key: &str,
        request: &Value,
        worktree: &'a Path,
        dir: &'a Path,
    ) -> Result<Play<'a>, String> {
        let calls = PathBuf::from(script["calls"].as_str().ok_or("no calls file")?);
        let index = fs::read_to_string(&calls)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|call| call["key"] == key)
            .count();
        record(&calls, &json!({ "key": key, "request": request }))?;
        let plays = script["plays"][key].as_array();
        let play = match plays {
            Some(plays) if !plays.is_empty() => plays[index.min(plays.len() - 1)].clone(),
            _ if key.starts_with("choice:") => return Err(format!("no play for {key}")),
            _ => json!({}),
        };
        Ok(Play {
            play,
            key: key.to_string(),
            index,
            script,
            calls,
            worktree,
            dir,
        })
    }

    fn exit(&self) -> Result<u8, String> {
        let code = self.play["exit"].as_u64().unwrap_or(0);
        u8::try_from(code).map_err(|e| e.to_string())
    }

    /// Everything but the result, in the order the module documents.
    fn act(&self) -> Result<(), String> {
        let (play, key, index, calls) = (&self.play, &self.key, self.index, &self.calls);
        let (worktree, dir) = (self.worktree, self.dir);
        if let Some(files) = play["write"].as_object() {
            for (path, content) in files {
                let path = worktree.join(path);
                match content.as_str() {
                    Some(text) => {
                        if let Some(parent) = path.parent() {
                            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                        }
                        fs::write(&path, text).map_err(|e| e.to_string())?;
                    }
                    None => {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        }
        if let Some(script) = play["shell"].as_str() {
            let output = Command::new("sh")
                .args(["-c", script])
                .current_dir(worktree)
                .stdin(Stdio::null())
                .output()
                .map_err(|e| e.to_string())?;
            record(
                calls,
                &json!({ "key": format!("shell:{key}"), "request": outcome(&output) }),
            )?;
        }
        let factory = self.script["factory"].as_str().ok_or("no factory binary")?;
        if let Some(events) = play["orf"].as_array() {
            for (number, event) in events.iter().enumerate() {
                let text = event.to_string();
                let mut command = Command::new(factory);
                command.args(["review", "append"]).current_dir(worktree);
                // Each form in turn: a file, stdin (a review worker can't write files), inline.
                let output = match number % 3 {
                    0 => {
                        // A confined worker's directory is read-only; its temp folder is not.
                        let name = format!("orf-{index}-{number}.json");
                        let mut file = dir.join(&name);
                        if fs::write(&file, &text).is_err() {
                            file = std::env::temp_dir().join(&name);
                            fs::write(&file, &text).map_err(|e| e.to_string())?;
                        }
                        command.arg(&file).stdin(Stdio::null()).output()
                    }
                    1 => {
                        let mut child = command
                            .arg("-")
                            .stdin(Stdio::piped())
                            .stdout(Stdio::piped())
                            .stderr(Stdio::piped())
                            .spawn()
                            .map_err(|e| e.to_string())?;
                        if let Some(mut stdin) = child.stdin.take() {
                            stdin
                                .write_all(text.as_bytes())
                                .map_err(|e| e.to_string())?;
                        }
                        child.wait_with_output()
                    }
                    _ => command.arg(&text).stdin(Stdio::null()).output(),
                }
                .map_err(|e| e.to_string())?;
                let mut result = outcome(&output);
                result["form"] = json!(["file", "stdin", "inline"][number % 3]);
                record(
                    calls,
                    &json!({ "key": format!("orf:{key}"), "request": result }),
                )?;
            }
        }
        if let Some(commands) = play["factory"].as_array() {
            for args in commands {
                let args: Vec<&str> = args
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let output = Command::new(factory)
                    .args(&args)
                    .current_dir(worktree)
                    .stdin(Stdio::null())
                    .output()
                    .map_err(|e| e.to_string())?;
                let mut result = outcome(&output);
                result["args"] = json!(args);
                record(
                    calls,
                    &json!({ "key": format!("factory:{key}"), "request": result }),
                )?;
            }
        }
        if let Some(pid_file) = play["child"].as_str() {
            let child = Command::new("sleep")
                .arg("60")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            let temp = format!("{pid_file}.tmp");
            fs::write(&temp, child.id().to_string()).map_err(|e| e.to_string())?;
            fs::rename(&temp, pid_file).map_err(|e| e.to_string())?;
        }
        if let Some(pid_file) = play["session_child"].as_str() {
            // As Claude Code runs a shell command: in a process group, here a session, of its
            // own, so ending the worker's group misses it.
            // A Mac has no `setsid`.
            let mut own = Command::new("setsid");
            if cfg!(target_os = "macos") {
                own = Command::new("perl");
                own.args(["-MPOSIX", "-e", "POSIX::setsid(); exec @ARGV"]);
            }
            let child = own
                .args(["sleep", "60"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            let temp = format!("{pid_file}.tmp");
            fs::write(&temp, child.id().to_string()).map_err(|e| e.to_string())?;
            fs::rename(&temp, pid_file).map_err(|e| e.to_string())?;
        }
        if let Some(millis) = play["sleep_ms"].as_u64() {
            sleep(Duration::from_millis(millis));
        }
        Ok(())
    }
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}
