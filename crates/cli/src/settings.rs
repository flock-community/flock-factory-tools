//! `~/.config/factory/queue.env` (DESIGN §3): what the queue needs on this machine, so that starting
//! it takes no more than `factory queue run`, wherever that is typed.

use std::ffi::OsString;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const FILE: &str = ".config/factory/queue.env";
/// Set once the file was read, so that it is read once.
const READ: &str = "FACTORY_SETTINGS_READ";
/// Of the factory's own settings only these: what keeps an agent from the rest of the machine is
/// said where a person sees it, on the command line or in the environment.
const OWN: [&str; 3] = ["FACTORY_PARALLEL", "FACTORY_CHECKS", "FACTORY_ENV"];

/// For `factory queue run`: starts this program again with the file's settings, which go before the
/// environment's. An option given goes before both. Returns when there is nothing to set.
pub(crate) fn apply(args: &[OsString]) -> Result<(), String> {
    let queue_run =
        args.get(1).is_some_and(|a| a == "queue") && args.get(2).is_some_and(|a| a == "run");
    if !queue_run || std::env::var_os(READ).is_some() {
        return Ok(());
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Ok(());
    };
    let path = home.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let settings = read(&text).map_err(|why| format!("{}: {why}", path.display()))?;
    let program = runtime::this_program().map_err(|e| e.to_string())?;
    let error = Command::new(&program)
        .args(&args[1..])
        .envs(settings)
        .env(READ, "1")
        .exec();
    Err(format!(
        "cannot start {}: {error}",
        Path::new(&program).display()
    ))
}

/// `NAME=value` a line, the value as it is; empty lines and lines with `#` say nothing.
fn read(text: &str) -> Result<Vec<(String, String)>, String> {
    let lines = text
        .lines()
        .enumerate()
        .map(|(at, line)| (at + 1, line.trim()));
    lines
        .filter(|(_, line)| !line.is_empty() && !line.starts_with('#'))
        .map(|(at, line)| {
            let (name, value) = line
                .split_once('=')
                .filter(|(name, _)| {
                    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                })
                .ok_or_else(|| format!("line {at} is not `NAME=value`"))?;
            if name.starts_with("FACTORY_") && !OWN.contains(&name) {
                return Err(format!(
                    "line {at}: `{name}` can't be set here, only {}; give it as an option or in the environment",
                    OWN.join(", ")
                ));
            }
            Ok((name.to_string(), value.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_a_name_and_a_value() {
        let read = read("# this Mac\n\nJAVA_HOME=/a b/21\nFACTORY_ENV=CHROME_BIN:X=1\n").unwrap();
        let want = [("JAVA_HOME", "/a b/21"), ("FACTORY_ENV", "CHROME_BIN:X=1")];
        assert_eq!(read, want.map(|(n, v)| (n.to_string(), v.to_string())));
    }

    #[test]
    fn what_confines_an_agent_is_not_set_out_of_sight() {
        for text in ["FACTORY_ISOLATION=none", "FACTORY_WRITABLE=/", "no name"] {
            assert!(read(text).unwrap_err().starts_with("line 1"), "{text}");
        }
    }
}
