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
//! `write` (`{path: content}` in the worktree, `null` removes), `orf` (events appended with
//! `factory orf append --ref refs/orf/<run>`; `eid`, `at` and `actor` filled in when absent),
//! `child` (start `sleep 60` in the worker's group and write its pid to this path),
//! `sleep_ms`, then `stdout` (printed as is) or `result` (printed as JSON; `session_id`
//! defaults to the request's session), and `exit` (default 0). A stage without plays ends
//! `done`; a choice without one exits 1.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::Duration;

use serde_json::{Value, json};
use time::OffsetDateTime;

fn main() -> ExitCode {
    match play() {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("factory-test-worker: {message}");
            ExitCode::from(1)
        }
    }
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
    let calls = PathBuf::from(script["calls"].as_str().ok_or("no calls file")?);
    let index = fs::read_to_string(&calls)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|call| call["key"] == key.as_str())
        .count();
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(&calls)
        .map_err(|e| e.to_string())?;
    file.write_all(format!("{}\n", json!({ "key": key, "request": request })).as_bytes())
        .map_err(|e| e.to_string())?;

    let plays = script["plays"][&key].as_array();
    let play = match plays {
        Some(plays) if !plays.is_empty() => plays[index.min(plays.len() - 1)].clone(),
        _ if key.starts_with("choice:") => return Err(format!("no play for {key}")),
        _ => json!({}),
    };
    let worktree = PathBuf::from(request["worktree"].as_str().ok_or("no worktree")?);
    let dir = PathBuf::from(request["dir"].as_str().ok_or("no dir")?);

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
    if let Some(events) = play["orf"].as_array() {
        let factory = script["factory"].as_str().ok_or("no factory binary")?;
        let run = run_id(&dir).ok_or("the worker dir is not in a run")?;
        for (number, event) in events.iter().enumerate() {
            let mut event = event.clone();
            if event.get("eid").is_none() {
                event["eid"] = json!(format!("w:{key}:{index}:{number}"));
            }
            if event.get("at").is_none() {
                event["at"] = json!(now());
            }
            if event.get("actor").is_none() {
                event["actor"] = json!({ "name": request["worker"], "type": "agent" });
            }
            let file = dir.join(format!("orf-{index}-{number}.json"));
            fs::write(&file, event.to_string()).map_err(|e| e.to_string())?;
            let status = Command::new(factory)
                .args([
                    "orf",
                    "append",
                    "--ref",
                    &format!("refs/orf/{run}"),
                    "--repo",
                ])
                .arg(&worktree)
                .arg(&file)
                .stdout(Stdio::null())
                .status()
                .map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("orf append refused {event}"));
            }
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
    if let Some(millis) = play["sleep_ms"].as_u64() {
        sleep(Duration::from_millis(millis));
    }
    if let Some(text) = play["stdout"].as_str() {
        print!("{text}");
    } else {
        let mut result = match &play["result"] {
            Value::Object(_) => play["result"].clone(),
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
    let code = play["exit"].as_u64().unwrap_or(0);
    u8::try_from(code).map_err(|e| e.to_string())
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// `.factory/runs/<run>/workers/…`.
fn run_id(dir: &Path) -> Option<String> {
    let workers = dir
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "workers"))?;
    Some(
        workers
            .parent()?
            .file_name()?
            .to_string_lossy()
            .into_owned(),
    )
}

/// Whole seconds, like the runtime's clock: ORF orders events of one instant as written.
fn now() -> String {
    let now = OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}
