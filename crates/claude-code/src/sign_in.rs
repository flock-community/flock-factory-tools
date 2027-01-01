//! The sign-in of confined workers on a Mac (DESIGN §8). Claude Code keeps a person's login in the
//! Keychain there, with every other sign-in they have, so no worker may open it. The driver, which
//! is not confined, takes out Claude Code's own entry and hands a worker only the short-lived
//! part of it, as `CLAUDE_CODE_OAUTH_TOKEN`.

use std::fmt;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// The name Claude Code gives its entry.
const ENTRY: &str = "Claude Code-credentials";
/// macOS's own program for the Keychain, the one Claude Code itself uses.
const SECURITY: &str = "/usr/bin/security";
/// Claude Code renews a login in the last minutes before it ends, and not earlier.
const NEARLY_OVER: Duration = Duration::from_secs(4 * 60);

/// Where a worker's token comes from.
#[derive(Clone)]
pub enum SignIn {
    /// One that `claude setup-token` made.
    Token(String),
    /// This machine's login, looked up for each worker: it is renewed every few hours.
    Keychain(Keychain),
}

/// Never the token itself, wherever this is printed.
impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SignIn::Token(_) => "Token",
            SignIn::Keychain(_) => "Keychain",
        })
    }
}

impl SignIn {
    /// The token for a worker that starts now.
    pub fn token(&self) -> Result<String, String> {
        match self {
            SignIn::Token(token) => Ok(token.clone()),
            SignIn::Keychain(keychain) => keychain.token(),
        }
    }
}

/// The Keychain's entry of Claude Code, and the `claude` that renews it.
#[derive(Clone)]
pub struct Keychain {
    security: PathBuf,
    claude: PathBuf,
}

struct Login {
    token: String,
    ends: Duration,
}

impl Keychain {
    /// With `claude` as the program that renews the login.
    pub fn new(claude: impl Into<PathBuf>) -> Keychain {
        Keychain {
            security: SECURITY.into(),
            claude: claude.into(),
        }
    }

    /// Asks `security` instead of macOS's own program, as the tests do.
    pub fn asking(mut self, security: impl Into<PathBuf>) -> Keychain {
        self.security = security.into();
        self
    }

    /// The login's token; renewed first when it is over or nearly so.
    pub fn token(&self) -> Result<String, String> {
        let login = self.login()?;
        if !nearly_over(&login) {
            return Ok(login.token);
        }
        // One at a time: a renewal takes the place of the one before it.
        let _turn = turn().map_err(|e| format!("cannot wait to renew the Claude login: {e}"))?;
        if nearly_over(&self.login()?) {
            self.renew();
        }
        let login = self.login()?;
        if login.ends <= now() {
            return Err(
                "your Claude login has ended and could not be renewed: run `claude` in a terminal and sign in with `/login`".into(),
            );
        }
        Ok(login.token)
    }

    fn login(&self) -> Result<Login, String> {
        let found = Command::new(&self.security)
            .args(["find-generic-password", "-s", ENTRY, "-w"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot ask the Keychain: {e}"))?;
        if !found.status.success() {
            // What it printed is left out: nothing of this entry belongs in a log.
            return Err(format!(
                "the Keychain gave no Claude login (`security` ended with {}): run `claude` in a terminal and sign in with `/login`",
                found.status.code().unwrap_or(-1)
            ));
        }
        read_login(&found.stdout)
            .ok_or_else(|| "the Claude login in the Keychain is not one this version of `factory` can read: make a token with `claude setup-token` instead".into())
    }

    /// Has Claude Code answer one word, outside any project, so that it renews its login itself.
    /// Whether it did is seen at the entry.
    fn renew(&self) {
        let _ = Command::new(&self.claude)
            .args(["-p", "Say ok.", "--model", "haiku", "--tools", ""])
            .args(["--setting-sources", "project", "--strict-mcp-config"])
            .current_dir(std::env::temp_dir())
            .env_remove("CLAUDECODE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn turn() -> std::io::Result<std::fs::File> {
    let dir = runtime::cache_dir()?;
    std::fs::create_dir_all(&dir)?;
    let path: &Path = &dir.join("sign-in.lock");
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    file.lock()?;
    Ok(file)
}

fn read_login(entry: &[u8]) -> Option<Login> {
    let entry: Value = serde_json::from_slice(entry).ok()?;
    let login = &entry["claudeAiOauth"];
    let token = login["accessToken"].as_str().filter(|t| !t.is_empty())?;
    Some(Login {
        token: token.to_string(),
        ends: Duration::from_millis(login["expiresAt"].as_u64()?),
    })
}

fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn nearly_over(login: &Login) -> bool {
    login.ends < now() + NEARLY_OVER
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A `security` that prints the file `entry`, and a `claude` that puts `renewed` in its place.
    fn fake(name: &str, entry: &str, renewed: &str) -> (PathBuf, Keychain) {
        let dir = std::env::temp_dir().join(format!("factory-login-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("entry"), entry).unwrap();
        std::fs::write(dir.join("renewed"), renewed).unwrap();
        let at = dir.display();
        let program = |name: &str, script: String| {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let keychain = Keychain {
            security: program("security", format!("cat '{at}/entry'")),
            claude: program(
                "claude",
                format!("echo x >> '{at}/asked'; cp '{at}/renewed' '{at}/entry'"),
            ),
        };
        (dir, keychain)
    }

    fn entry(token: &str, left: i64) -> String {
        let ends = now().as_millis() as i64 + left * 1000;
        serde_json::json!({ "claudeAiOauth": {
            "accessToken": token, "refreshToken": "never handed out", "expiresAt": ends,
        }})
        .to_string()
    }

    #[test]
    fn a_login_that_lasts_is_handed_out_as_it_is() {
        let (dir, keychain) = fake("lasts", &entry("one", 3600), "");
        assert_eq!(keychain.token().unwrap(), "one");
        assert!(!dir.join("asked").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_login_that_is_over_is_renewed_by_claude_code_first() {
        let (dir, keychain) = fake("over", &entry("one", -5), &entry("two", 3600));
        assert_eq!(keychain.token().unwrap(), "two");
        let asked = std::fs::read_to_string(dir.join("asked")).unwrap();
        assert_eq!(asked.lines().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_login_that_stays_over_or_cannot_be_read_says_what_to_do() {
        let (dir, keychain) = fake("stays", &entry("one", -5), &entry("one", -5));
        assert!(keychain.token().unwrap_err().contains("/login"));
        std::fs::write(dir.join("entry"), "secret words").unwrap();
        let said = keychain.token().unwrap_err();
        assert!(said.contains("setup-token") && !said.contains("secret"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_token_is_never_printed() {
        assert_eq!(format!("{:?}", SignIn::Token("secret".into())), "Token");
    }
}
