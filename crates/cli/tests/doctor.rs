//! `factory doctor` and `factory init` (DESIGN §5) against product repositories built in temp
//! directories, with `factory-test-worker` playing `claude` and small scripts playing `gh` and
//! `gitleaks`. The real `gitleaks` and `gh` are never run.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use serde_json::{Value, json};

const CHECK: &str = "./check.sh";
const ITEMS: [&str; 15] = [
    "synced",
    "claude code",
    "factory on PATH",
    "secrets",
    "check program `./check.sh`",
    "check passes `./check.sh`",
    "check program `test -f README.md`",
    "check passes `test -f README.md`",
    "gate",
    "write folders",
    "add-ons",
    "protected paths denied",
    "protected paths owned",
    "branch protection",
    "project docs",
];
const MORE_ITEMS: [&str; 3] = ["lock files", "no secrets", "isolation"];

/// What gitleaks 8.21.2 printed for `git --no-banner --no-color --redact --verbose`: on stderr
/// for a clean repository, and on stdout and stderr for one commit with two secrets.
const GITLEAKS_CLEAN: &str = "2:16AM INF 1 commits scanned.
2:16AM INF scan completed in 4.43ms
2:16AM INF no leaks found
";
const GITLEAKS_FINDINGS: &str = "Finding:     REDACTED
Secret:      REDACTED
RuleID:      aws-access-token
Entropy:     4.121928
File:        config.ini
Line:        1
Commit:      c4f0cb428f0ed9ee6a5c7da7609648a9252bbe15
Author:      t
Email:       t@example.com
Date:        2026-12-19T02:15:08Z
Fingerprint: c4f0cb428f0ed9ee6a5c7da7609648a9252bbe15:config.ini:aws-access-token:1

Finding:     REDACTED
Secret:      REDACTED
RuleID:      github-pat
Entropy:     4.815311
File:        config.ini
Line:        3
Commit:      c4f0cb428f0ed9ee6a5c7da7609648a9252bbe15
Author:      t
Email:       t@example.com
Date:        2026-12-19T02:15:08Z
Fingerprint: c4f0cb428f0ed9ee6a5c7da7609648a9252bbe15:config.ini:github-pat:3

";
const GITLEAKS_LEAKY_LOG: &str = "2:16AM INF 1 commits scanned.
2:16AM INF scan completed in 4.68ms
2:16AM WRN leaks found: 2
";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/doctor-factory")
        .canonicalize()
        .unwrap()
}

struct Env {
    root: PathBuf,
    repo: PathBuf,
    bin: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        common::clean_up(&self.root);
    }
}

/// The directories of `PATH`. One that holds a real program these tests bring themselves, such as
/// Debian's `/usr/bin/gh`, is replaced by links to everything else in it.
fn system_dirs() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let own = ["factory", "claude", "gh", "gitleaks"];
        let path = std::env::var_os("PATH").unwrap();
        let links = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("doctor-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&links);
        let without = |(at, dir): (usize, PathBuf)| {
            if own.iter().all(|program| !dir.join(program).exists()) {
                return dir;
            }
            let copy = links.join(at.to_string());
            fs::create_dir_all(&copy).unwrap();
            for entry in fs::read_dir(&dir).unwrap() {
                let name = entry.unwrap().file_name();
                if own.iter().all(|program| name != *program) {
                    std::os::unix::fs::symlink(dir.join(&name), copy.join(&name)).unwrap();
                }
            }
            copy
        };
        std::env::split_paths(&path)
            .enumerate()
            .map(without)
            .collect()
    })
}

impl Env {
    /// A git repository with no commit, and a `bin` with the fake `claude` only.
    fn empty(name: &str) -> Env {
        let root = common::temp_root("factory-doctor", name);
        let env = Env {
            repo: root.join("product"),
            bin: root.join("bin"),
            root,
        };
        fs::create_dir_all(&env.bin).unwrap();
        fs::create_dir_all(&env.repo).unwrap();
        env.link("claude");
        fs::write(env.root.join("script.json"), "{}").unwrap();
        env.git(&["init", "-q", "-b", "main"]);
        env.git(&["config", "user.name", "Product Owner"]);
        env.git(&["config", "user.email", "owner@example.com"]);
        env
    }

    /// A repository that passes `doctor --offline`: `init`, `sync` and what the hints ask.
    fn passing(name: &str) -> Env {
        let env = Env::empty(name);
        env.write("README.md", "A price service.\n");
        env.commit("first");
        env.ok(&["init"]);
        env.ok(&["sync", fixture().to_str().unwrap()]);
        env.follow_hints();
        env.commit("ready for the factory");
        env
    }

    /// Everything `doctor` asks for after `init` and `sync` on a repository with a README.
    fn follow_hints(&self) {
        self.executable(CHECK, "#!/bin/sh\necho checking\n");
        self.write("src/acceptanceTest/.gitkeep", "");
        self.write("build.txt", "built\n");
        self.write(
            ".github/CODEOWNERS",
            "/config/lint/ @lint-team\n/.github/ @platform-team\n",
        );
        self.link("factory");
        self.gitleaks(0, "", GITLEAKS_CLEAN);
        self.fill_docs();
    }

    /// The project docs `init` wrote, filled in as their templates ask.
    fn fill_docs(&self) {
        self.write(
            "GLOSSARY.md",
            "# Glossary\n\n## Price\n\nWhat a store asks for one item, in euro cents.\n",
        );
        self.write(
            "docs/product-brief.md",
            "# Product brief\n\n## Who it is for\n\nThe stores' checkout systems.\n",
        );
        self.write(
            "AGENTS.md",
            "# AGENTS.md\n\n## Build and test\n\n`./check.sh`\n",
        );
    }

    fn link(&self, name: &str) {
        let target = match name {
            "factory" => env!("CARGO_BIN_EXE_factory"),
            _ => env!("CARGO_BIN_EXE_factory-test-worker"),
        };
        std::os::unix::fs::symlink(target, self.bin.join(name)).unwrap();
    }

    fn script(&self, name: &str, text: &str) {
        let path = self.bin.join(name);
        let _ = fs::remove_file(&path);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A fake `gitleaks` that logs its arguments, prints `stdout` and `stderr` as the real one
    /// does (findings on stdout, log lines on stderr) and exits with `code`.
    fn gitleaks(&self, code: u8, stdout: &str, stderr: &str) {
        let (out, err) = (
            self.root.join("gitleaks.out"),
            self.root.join("gitleaks.err"),
        );
        fs::write(&out, stdout).unwrap();
        fs::write(&err, stderr).unwrap();
        self.script(
            "gitleaks",
            &format!(
                "#!/bin/sh\necho \"$@\" >> '{}'\ncat '{}'\ncat '{}' >&2\nexit {code}\n",
                self.root.join("gitleaks.log").display(),
                out.display(),
                err.display()
            ),
        );
    }

    /// A fake `gh` for `example/product`, whose default branch is `main`. `protection` is what
    /// the classic protection endpoint answers, `None` as GitHub does for an unprotected branch;
    /// `rules` is what the active rules of the branch are.
    fn gh(&self, protection: Option<Value>, rules: Value) {
        let log = self.root.join("gh.log");
        let answer = match protection {
            Some(value) => format!("echo '{value}'"),
            None => "echo '{\"message\":\"Branch not protected\",\"status\":\"404\"}'\n    echo 'gh: Branch not protected (HTTP 404)' >&2\n    exit 1".to_string(),
        };
        self.script(
            "gh",
            &format!(
                r#"#!/bin/sh
echo "$@" >> '{}'
case "$2" in
  repos/example/product) echo '{{"default_branch":"main"}}' ;;
  repos/example/product/branches/main/protection)
    {answer} ;;
  repos/example/product/rules/branches/main) echo '{rules}' ;;
  *) echo "unexpected: $*" >&2; exit 3 ;;
esac
"#,
                log.display()
            ),
        );
    }

    fn deny(&self, rules: &[&str]) {
        let path = self.repo.join(".claude/settings.json");
        let mut settings: Value = fs::read_to_string(&path)
            .map(|t| serde_json::from_str(&t).unwrap())
            .unwrap_or_else(|_| json!({}));
        settings["permissions"]["deny"] = json!(rules);
        self.write(
            ".claude/settings.json",
            &serde_json::to_string_pretty(&settings).unwrap(),
        );
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.repo.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn executable(&self, relative: &str, text: &str) {
        self.write(relative, text);
        fs::set_permissions(self.repo.join(relative), fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    /// `bin` first, then the system's directories without any real `factory`, `claude`, `gh`
    /// or `gitleaks`.
    fn command(&self, program: &str) -> Command {
        let mut dirs = vec![self.bin.clone()];
        dirs.extend(system_dirs().iter().cloned());
        let mut command = Command::new(program);
        command
            .current_dir(&self.repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .env("FACTORY_TEST_WORKER_SCRIPT", self.root.join("script.json"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("PATH", std::env::join_paths(dirs).unwrap())
            // Never this machine's own login.
            .env("CLAUDE_CODE_OAUTH_TOKEN", "test")
            .env_remove("CLAUDECODE")
            .env_remove("DOCTOR_TEST_TOKEN")
            .env_remove("DOCTOR_QA_TOKEN")
            .stdin(Stdio::null());
        command
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.command("git").args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn factory_in(&self, dir: &Path, args: &[&str]) -> (i32, String, String) {
        let output = self
            .command(env!("CARGO_BIN_EXE_factory"))
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        (
            output.status.code().expect("exited"),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    fn factory(&self, args: &[&str]) -> (i32, String, String) {
        self.factory_in(&self.repo, args)
    }

    fn ok(&self, args: &[&str]) -> String {
        let (code, stdout, stderr) = self.factory(args);
        assert_eq!(code, 0, "{args:?}: {stdout}\n{stderr}");
        stdout
    }

    fn doctor(&self, args: &[&str]) -> (i32, String) {
        let mut all = vec!["doctor"];
        all.extend(args);
        let (code, stdout, stderr) = self.factory(&all);
        assert!(code == 0 || code == 1, "exit {code}: {stdout}\n{stderr}");
        // Only a Mac has this item; its own test looks at it.
        let elsewhere = |line: &&str| !line.contains(" agents sign in");
        let lines: Vec<&str> = stdout.lines().filter(elsewhere).collect();
        (code, lines.join("\n") + "\n")
    }

    /// `doctor --offline` with one item failing: its line and what follows it.
    fn only_failure(&self, name: &str) -> String {
        let (code, stdout) = self.doctor(&["--offline"]);
        assert_eq!(code, 1, "{stdout}");
        let failed: Vec<&str> = stdout.lines().filter(|l| l.starts_with("FAIL")).collect();
        assert_eq!(failed.len(), 1, "{stdout}");
        assert_eq!(status(&stdout, name), "FAIL", "{stdout}");
        block(&stdout, name)
    }
}

/// `ok`, `FAIL` or `skip` for the item called `name`; panics when there is no such line.
fn status<'a>(stdout: &'a str, name: &str) -> &'a str {
    line(stdout, name)
        .unwrap_or_else(|| panic!("no line for `{name}` in:\n{stdout}"))
        .split_whitespace()
        .next()
        .unwrap()
}

fn line<'a>(stdout: &'a str, name: &str) -> Option<&'a str> {
    stdout.lines().find(|line| {
        ["ok   ", "FAIL ", "skip "].iter().any(|prefix| {
            line.strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix(name))
                .is_some_and(|rest| {
                    rest.is_empty() || rest.starts_with(": ") || rest.starts_with(" (")
                })
        })
    })
}

/// The item's line and its indented lines.
fn block(stdout: &str, name: &str) -> String {
    let first = line(stdout, name).unwrap();
    let mut lines = stdout.lines().skip_while(|l| *l != first);
    let mut text = vec![lines.next().unwrap()];
    text.extend(lines.take_while(|l| l.starts_with("     ")));
    text.join("\n")
}

#[test]
fn an_empty_repository_fails_with_every_item_named() {
    let env = Env::empty("empty");
    let (code, stdout) = env.doctor(&["--factory", fixture().to_str().unwrap()]);
    assert_eq!(code, 1, "{stdout}");
    let mut at = 0;
    for name in ITEMS.iter().chain(&MORE_ITEMS) {
        let found = line(&stdout, name).unwrap_or_else(|| panic!("no `{name}` in:\n{stdout}"));
        let position = stdout.find(found).unwrap();
        assert!(position >= at, "`{name}` out of order:\n{stdout}");
        at = position;
    }
    for name in [
        "synced",
        "factory on PATH",
        "check program `./check.sh`",
        "check passes `test -f README.md`",
        "write folders",
        "protected paths denied",
        "protected paths owned",
        "branch protection",
        "project docs",
        "no secrets",
    ] {
        assert_eq!(status(&stdout, name), "FAIL", "{name}:\n{stdout}");
    }
    assert_eq!(status(&stdout, "claude code"), "ok", "{stdout}");
    assert_eq!(status(&stdout, "lock files"), "ok", "{stdout}");
    assert_eq!(
        line(&stdout, "secrets"),
        Some("ok   secrets: the factory names none")
    );
    let kind = runtime::IsolationKind::here().map_or("none", |kind| kind.word());
    let kind = format!("{kind}: ");
    assert!(
        line(&stdout, "isolation").is_some_and(
            |l| l.starts_with(&format!("ok   isolation: a run started here gets {kind}"))
        ),
        "{stdout}"
    );
    assert_eq!(status(&stdout, "check passes `./check.sh`"), "skip");
    assert_eq!(status(&stdout, "check program `test -f README.md`"), "ok");
    // Every failure says what to do.
    let fails = stdout.lines().filter(|l| l.starts_with("FAIL")).count();
    let fixes = stdout
        .lines()
        .filter(|l| l.starts_with("     fix: "))
        .count();
    assert_eq!(fails, fixes, "{stdout}");
    assert!(stdout.contains("FAIL branch protection: no `origin` remote"));
    assert!(stdout.contains("FAIL no secrets: `gitleaks` is not installed"));
    assert!(stdout.contains("missing: docs/adr/, GLOSSARY.md, docs/product-brief.md, AGENTS.md"));
    assert!(
        stdout.contains("missing: `build.txt`, `src`, `src/acceptanceTest`"),
        "{stdout}"
    );
}

#[test]
fn init_sync_and_the_hints_make_doctor_pass() {
    let env = Env::empty("done-when");
    env.write("README.md", "A price service.\n");
    env.commit("first");

    let written = env.ok(&["init"]);
    assert_eq!(
        written,
        "wrote docs/adr/README.md\nwrote GLOSSARY.md\nwrote docs/product-brief.md\nwrote AGENTS.md\nwrote .github/CODEOWNERS\n"
    );
    env.ok(&["sync", fixture().to_str().unwrap()]);

    // What the hints ask for, checked before following them.
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 1, "{stdout}");
    for hint in [
        "add `./check.sh` to the repository and make it executable",
        "missing: `build.txt`, `src`, `src/acceptanceTest`",
        ".github/CODEOWNERS gives no owner to `config/lint/**`, `.github/**`",
        "put the directory holding `factory` on the PATH",
        "install gitleaks",
        "not committed: .claude/commands/factory-doctor.md",
    ] {
        assert!(stdout.contains(hint), "no hint `{hint}` in:\n{stdout}");
    }
    // `init`'s templates are there, but not filled in yet.
    assert!(
        stdout.contains(
            "FAIL project docs: a line of `init`'s template still to fill in: GLOSSARY.md, docs/product-brief.md, AGENTS.md\n"
        ),
        "{stdout}"
    );
    // `sync` wrote the deny rules: nothing to add by hand.
    assert!(
        stdout.contains("ok   protected paths denied: 2 in .claude/settings.json\n"),
        "{stdout}"
    );

    env.follow_hints();
    env.commit("ready for the factory");

    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
    assert!(!stdout.contains("FAIL"), "{stdout}");
    assert_eq!(
        stdout
            .lines()
            .filter(|l| l.starts_with("skip"))
            .collect::<Vec<_>>(),
        vec!["skip branch protection (--offline)"]
    );
    assert!(
        stdout.starts_with("ok   synced: doctor-factory 1.0.0\n"),
        "{stdout}"
    );
}

#[test]
fn a_passing_repository_without_offline_reads_branch_protection() {
    let env = Env::passing("online");
    env.git(&[
        "remote",
        "add",
        "origin",
        "git@github.com:example/product.git",
    ]);
    env.gh(
        Some(json!({
            "required_status_checks": { "contexts": ["check"] },
            "required_pull_request_reviews": { "dismiss_stale_reviews": true }
        })),
        json!([]),
    );
    let (code, stdout) = env.doctor(&[]);
    assert_eq!(code, 0, "{stdout}");
    assert!(
        stdout.contains("ok   branch protection: example/product main\n"),
        "{stdout}"
    );
    let calls = fs::read_to_string(env.root.join("gh.log")).unwrap();
    assert_eq!(
        calls,
        "api repos/example/product\napi repos/example/product/branches/main/protection\n"
    );
}

#[test]
fn branch_protection_fails_when_it_is_missing_or_weak_or_unreadable() {
    let env = Env::passing("protection");
    let fails = |expect: &str| {
        let (code, stdout) = env.doctor(&[]);
        assert_eq!(code, 1, "{stdout}");
        let failed: Vec<&str> = stdout.lines().filter(|l| l.starts_with("FAIL")).collect();
        assert_eq!(failed, vec![expect], "{stdout}");
        block(&stdout, "branch protection")
    };

    let text = fails("FAIL branch protection: no `origin` remote");
    assert!(
        text.contains("fix: add the GitHub repository as `origin`"),
        "{text}"
    );

    env.git(&[
        "remote",
        "add",
        "origin",
        "https://gitlab.com/example/product.git",
    ]);
    fails(
        "FAIL branch protection: `origin` (https://gitlab.com/example/product.git) is not on GitHub",
    );

    env.git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/example/product.git",
    ]);
    let text = fails("FAIL branch protection: `gh` is not installed");
    assert!(text.contains("https://cli.github.com"), "{text}");

    env.gh(None, json!([]));
    let text = fails("FAIL branch protection: `main` is not protected");
    assert!(
        text.contains("https://github.com/example/product/settings/branches"),
        "{text}"
    );

    env.gh(
        Some(json!({ "required_status_checks": { "contexts": [] } })),
        json!([{ "type": "deletion" }]),
    );
    fails(
        "FAIL branch protection: `main`: no required status check; approvals are not dismissed when new commits are pushed",
    );

    env.script(
        "gh",
        "#!/bin/sh\necho 'gh: HTTP 401: Bad credentials' >&2\nexit 1\n",
    );
    let text =
        fails("FAIL branch protection: `gh api` failed (exit 1): gh: HTTP 401: Bad credentials");
    assert!(text.contains("gh auth status"), "{text}");
}

#[test]
fn rulesets_count_for_branch_protection() {
    let env = Env::passing("rulesets");
    env.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/example/product",
    ]);
    let checks_rule = json!({ "type": "required_status_checks", "parameters": {
        "strict_required_status_checks_policy": false,
        "required_status_checks": [{ "context": "check" }] } });
    let dismiss_rule = json!({ "type": "pull_request", "parameters": {
        "required_approving_review_count": 1, "dismiss_stale_reviews_on_push": true } });
    let classic_checks = json!({ "required_status_checks": { "contexts": ["check"] } });
    let classic_dismiss =
        json!({ "required_pull_request_reviews": { "dismiss_stale_reviews": true } });
    let doctor = || {
        let (code, stdout) = env.doctor(&[]);
        (
            code,
            line(&stdout, "branch protection").unwrap().to_string(),
        )
    };

    // Rulesets only.
    env.gh(
        None,
        json!([{ "type": "deletion" }, checks_rule, dismiss_rule]),
    );
    assert_eq!(
        doctor(),
        (
            0,
            "ok   branch protection: example/product main, with rulesets".into()
        )
    );

    // Half in each, either way round.
    env.gh(Some(classic_checks.clone()), json!([dismiss_rule]));
    assert_eq!(
        doctor(),
        (
            0,
            "ok   branch protection: example/product main, with rulesets".into()
        )
    );
    env.gh(Some(classic_dismiss.clone()), json!([checks_rule]));
    assert_eq!(doctor().0, 0);

    // Classic with a gap the rules don't fill names only that gap.
    env.gh(Some(classic_checks), json!([]));
    assert_eq!(
        doctor(),
        (
            1,
            "FAIL branch protection: `main`: approvals are not dismissed when new commits are pushed"
                .into()
        )
    );
    env.gh(None, json!([dismiss_rule]));
    assert_eq!(
        doctor(),
        (
            1,
            "FAIL branch protection: `main`: no required status check".into()
        )
    );

    // Neither.
    env.gh(None, json!([]));
    assert_eq!(
        doctor(),
        (1, "FAIL branch protection: `main` is not protected".into())
    );
    let calls = fs::read_to_string(env.root.join("gh.log")).unwrap();
    assert!(
        calls.ends_with("api repos/example/product/branches/main/protection\napi repos/example/product/rules/branches/main\n"),
        "{calls}"
    );
}

#[test]
fn full_classic_protection_does_not_read_the_rules() {
    let env = Env::passing("classic-only");
    env.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/example/product",
    ]);
    env.gh(
        Some(json!({
            "required_status_checks": { "checks": [{ "context": "check" }] },
            "required_pull_request_reviews": { "dismiss_stale_reviews": true }
        })),
        json!("rules must not be read"),
    );
    let (code, stdout) = env.doctor(&[]);
    assert_eq!(code, 0, "{stdout}");
    let calls = fs::read_to_string(env.root.join("gh.log")).unwrap();
    assert!(!calls.contains("rules"), "{calls}");
}

#[test]
fn on_a_mac_a_confined_claude_code_has_to_answer() {
    if !cfg!(target_os = "macos") {
        eprintln!("skipped on_a_mac_a_confined_claude_code_has_to_answer: no macOS");
        return;
    }
    let env = Env::passing("sign-in");
    let ask = |token: &str, args: &[&str]| {
        let mut command = env.command(env!("CARGO_BIN_EXE_factory"));
        command.arg("doctor").args(args);
        let output = command.env("CLAUDE_CODE_OAUTH_TOKEN", token).output();
        String::from_utf8(output.unwrap().stdout).unwrap()
    };
    assert!(ask("test", &[]).contains("ok   agents sign in\n"));
    let refused = ask("refused", &[]);
    assert!(
        refused.contains("FAIL agents sign in: Claude Code did not answer"),
        "{refused}"
    );
    assert!(refused.contains("     | Not logged in\n"), "{refused}");
    for option in ["--offline", "--no-run"] {
        let line = format!("skip agents sign in ({option})\n");
        assert!(ask("refused", &[option]).contains(&line));
    }
    assert!(!ask("test", &["--no-run", "--isolation", "none"]).contains("agents sign in"));
}

#[test]
fn offline_and_no_run_skip_exactly_their_items() {
    let env = Env::passing("skips");
    env.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/example/product",
    ]);
    env.gh(None, json!([]));
    env.executable(
        CHECK,
        &format!("#!/bin/sh\ntouch '{}'\n", env.root.join("ran").display()),
    );
    env.commit("check leaves a mark");

    let (code, stdout) = env.doctor(&["--offline", "--no-run"]);
    assert_eq!(code, 0, "{stdout}");
    let skipped: Vec<&str> = stdout.lines().filter(|l| l.starts_with("skip")).collect();
    assert_eq!(
        skipped,
        vec![
            "skip check passes `./check.sh` (--no-run)",
            "skip check passes `test -f README.md` (--no-run)",
            "skip branch protection (--offline)",
        ]
    );
    assert_eq!(status(&stdout, "check program `./check.sh`"), "ok");
    assert!(!env.root.join("ran").exists(), "--no-run ran a check");
    assert!(!env.root.join("gh.log").exists(), "--offline called gh");

    let (_, stdout) = env.doctor(&["--no-run"]);
    assert_eq!(status(&stdout, "branch protection"), "FAIL", "{stdout}");
    assert!(env.root.join("gh.log").exists());

    let (code, stdout) = env.doctor(&["--offline", "--isolation", "none"]);
    assert_eq!(code, 0, "{stdout}");
    assert_eq!(status(&stdout, "check passes `./check.sh`"), "ok");
    assert!(env.root.join("ran").exists(), "the check did not run");
}

/// The doctor runs each `run` check as a run would: confined, with `run start`'s options.
#[test]
fn a_check_that_cannot_run_confined_fails_the_doctor_as_it_would_fail_a_run() {
    if runtime::find_bwrap().is_none() {
        eprintln!(
            "skipped a_check_that_cannot_run_confined_fails_the_doctor_as_it_would_fail_a_run: `bwrap` is not on the PATH"
        );
        return;
    }
    let env = Env::passing("confined-check");
    let cache = env.root.join("cache-dir");
    fs::create_dir_all(&cache).unwrap();
    env.executable(
        CHECK,
        &format!(
            "#!/bin/sh\ntouch '{}/ran' && test \"${{DOCTOR_CHECK_NEEDS-}}\" = yes\n",
            cache.display()
        ),
    );
    env.commit("check writes a cache and reads a variable");

    // The default is `run start`'s: bwrap, where the cache is read-only.
    let doctor = |args: &[&str]| {
        let mut all = vec!["doctor", "--offline"];
        all.extend(args);
        let output = env
            .command(env!("CARGO_BIN_EXE_factory"))
            .env("DOCTOR_CHECK_NEEDS", "yes")
            .args(&all)
            .output()
            .unwrap();
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    let (code, stdout) = doctor(&[]);
    assert_eq!(code, 1, "{stdout}");
    let failed = block(&stdout, "check passes `./check.sh`");
    assert!(failed.contains("Read-only file system"), "{failed}");
    assert!(
        failed.contains("it ran in a clean copy of HEAD as a run's check would, in bwrap (bwrap), so a folder it writes outside the repository needs `--writable` and a variable it reads `--env`"),
        "{failed}"
    );
    assert!(
        line(&stdout, "isolation").is_some_and(|l| l.contains("the run checks above ran in it")),
        "{stdout}"
    );

    // Writable, but the variable is not on the list.
    let writable = cache.to_str().unwrap();
    let (code, stdout) = doctor(&["--writable", writable]);
    assert_eq!(code, 1, "{stdout}");
    assert_eq!(status(&stdout, "check passes `./check.sh`"), "FAIL");

    // With both, as `run start` would be given them.
    let (code, stdout) = doctor(&["--writable", writable, "--env", "DOCTOR_CHECK_NEEDS"]);
    assert_eq!(code, 0, "{stdout}");
    assert_eq!(status(&stdout, "check passes `./check.sh`"), "ok");
    assert!(
        line(&stdout, "isolation").is_some_and(|l| l.contains(&format!(
            "write the worktree, {writable}, and get a listed environment with DOCTOR_CHECK_NEEDS"
        ))),
        "{stdout}"
    );

    // Private: the check's own empty folder, so what it writes there stays inside.
    fs::remove_file(cache.join("ran")).unwrap();
    let (code, stdout) = doctor(&["--private", writable, "--env", "DOCTOR_CHECK_NEEDS"]);
    assert_eq!(code, 0, "{stdout}");
    assert!(!cache.join("ran").exists());
    assert!(
        line(&stdout, "isolation").is_some_and(|l| l.contains(&format!(
            "write the worktree, each has an empty folder of its own at {writable}, and get a listed environment with DOCTOR_CHECK_NEEDS"
        ))),
        "{stdout}"
    );

    // Unconfined, as `--isolation none` asks.
    let (code, stdout) = doctor(&["--isolation", "none", "--private", writable]);
    assert_eq!(code, 0, "{stdout}");
    assert_eq!(
        line(&stdout, "isolation"),
        Some(
            "ok   isolation: a run started here with `--isolation none` gets none: workers and checks run as this user, with this user's environment and home, as the run checks above did"
        )
    );
    // A kind that is not one is refused as `run start` refuses it.
    let (code, _) = doctor(&["--isolation", "docker"]);
    assert_eq!(code, 2);
}

#[test]
fn synced_fails_on_changed_or_uncommitted_files_or_another_factory() {
    let env = Env::passing("synced");
    env.write(".claude/commands/factory.md", "changed\n");
    let text = env.only_failure("synced");
    assert!(
        text.contains(".claude/commands/factory.md: changed"),
        "{text}"
    );
    assert!(text.contains("fix: run `factory sync "), "{text}");
    env.git(&["checkout", "--", ".claude"]);

    env.git(&["rm", "-q", "--cached", ".claude/commands/gate.md"]);
    let text = env.only_failure("synced");
    assert!(
        text.contains("not committed: .claude/commands/gate.md"),
        "{text}"
    );
    env.git(&["add", ".claude"]);
    env.git(&["rm", "-q", "--cached", ".claude/factory.json"]);
    let text = env.only_failure("synced");
    assert!(
        text.contains("not committed: .claude/factory.json"),
        "{text}"
    );
    env.git(&["add", ".claude"]);

    // As in a fresh clone: the committed record, and no lock on this machine.
    let lock = env.repo.join(".factory/sync.lock");
    let kept = fs::read(&lock).unwrap();
    fs::remove_file(&lock).unwrap();
    let (code, stdout) = env.doctor(&["--offline", "--factory", fixture().to_str().unwrap()]);
    assert_eq!(code, 1, "{stdout}");
    assert!(
        block(&stdout, "synced").starts_with(
            "FAIL synced: this repository was synced, but never on this machine: run `factory sync <factory>`\n     fix: run `factory sync "
        ),
        "{stdout}"
    );
    let (code, stdout, stderr) = env.factory(&["doctor", "--offline"]);
    assert_eq!(code, 2, "{stdout}");
    assert!(stderr.contains("never on this machine"), "{stderr}");
    fs::write(&lock, kept).unwrap();

    let other = env.root.join("other-factory");
    copy_dir(&fixture(), &other);
    let yaml = fs::read_to_string(other.join("factory.yaml")).unwrap();
    fs::write(
        other.join("factory.yaml"),
        yaml.replace("\"1.0.0\"", "\"1.1.0\""),
    )
    .unwrap();
    let (code, stdout) = env.doctor(&["--offline", "--factory", other.to_str().unwrap()]);
    assert_eq!(code, 1, "{stdout}");
    assert!(
        stdout.contains(
            "FAIL synced: synced with doctor-factory 1.0.0, the factory is doctor-factory 1.1.0"
        ),
        "{stdout}"
    );
}

#[test]
fn claude_code_version_is_checked() {
    let env = Env::passing("claude");
    fs::write(env.root.join("script.json"), r#"{"version":"2.1.353"}"#).unwrap();
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
    let text = line(&stdout, "claude code").unwrap();
    assert!(text.starts_with("ok   claude code: 2.1.353; checked against Claude Code 2.1.352, running 2.1.353: a newer patch"), "{text}");

    fs::write(env.root.join("script.json"), r#"{"version":"2.2.0"}"#).unwrap();
    let text = env.only_failure("claude code");
    assert!(text.contains("Claude Code 2.2.0 is installed"), "{text}");
}

#[test]
fn factory_must_be_on_the_path() {
    let env = Env::passing("path");
    fs::remove_file(env.bin.join("factory")).unwrap();
    env.only_failure("factory on PATH");
}

#[test]
fn a_check_program_must_exist_and_pass() {
    let env = Env::passing("checks");
    let lines: String = (1..=25).map(|n| format!("echo line {n}\n")).collect();
    env.executable(CHECK, &format!("#!/bin/sh\n{lines}exit 3\n"));
    env.commit("failing check");
    let text = env.only_failure("check passes `./check.sh`");
    assert!(text.contains("     | line 25"), "{text}");
    assert!(text.contains("     | line 6\n"), "{text}");
    assert!(!text.contains("     | line 5\n"), "{text}");

    env.git(&["rm", "-q", CHECK]);
    env.commit("no check");
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 1, "{stdout}");
    assert!(
        stdout.contains("FAIL check program `./check.sh`: `./check.sh` was not found"),
        "{stdout}"
    );
    assert_eq!(status(&stdout, "check passes `./check.sh`"), "skip");
    assert!(stdout.contains("skip check passes `./check.sh` (no program)"));
}

/// A run starts from the commit, so neither an old build output nor a file nobody committed
/// decides what the doctor says.
#[test]
fn a_check_runs_on_the_commit_and_not_on_what_only_this_checkout_has() {
    let env = Env::passing("clean-check");
    env.write(".gitignore", "build/\n");
    env.executable(CHECK, "#!/bin/sh\ntest ! -e build/old && touch made\n");
    env.commit("fails on an old build");
    env.write("build/old", "");
    let before = env.git(&["status", "--porcelain", "--ignored"]);
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
    // Nothing of the check stays behind.
    assert_eq!(env.git(&["status", "--porcelain", "--ignored"]), before);
    assert!(!env.repo.join(".factory/doctor").exists());

    env.executable(CHECK, "#!/bin/sh\ntest -e needed.txt\n");
    env.commit("needs a file");
    env.write("needed.txt", "never committed\n");
    let text = env.only_failure("check passes `./check.sh`");
    assert!(text.contains("clean copy of HEAD"), "{text}");
}

#[test]
fn every_write_folder_must_exist_unless_git_ignores_it() {
    let env = Env::passing("folders");
    fs::remove_dir_all(env.repo.join("src")).unwrap();
    fs::remove_file(env.repo.join("build.txt")).unwrap();
    let text = env.only_failure("write folders");
    assert!(
        text.starts_with("FAIL write folders: missing: `build.txt`, `src`, `src/acceptanceTest`"),
        "{text}"
    );
    env.write(".gitignore", "/build.txt\n");
    env.commit("build.txt is made by the build");
    let text = env.only_failure("write folders");
    assert!(
        text.starts_with("FAIL write folders: missing: `src`, `src/acceptanceTest`"),
        "{text}"
    );
}

#[test]
fn protected_paths_must_be_denied_in_the_project_settings() {
    let env = Env::passing("denied");
    env.deny(&["Edit(.github/**)", "Write(config/lint/**)"]);
    env.commit("weaker settings");
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 1, "{stdout}");
    let failed: Vec<&str> = stdout.lines().filter(|l| l.starts_with("FAIL")).collect();
    assert_eq!(failed.len(), 2, "{stdout}");
    // The lock covers the file, so a rule removed by hand also shows as a stale sync.
    assert!(
        block(&stdout, "synced").contains(".claude/settings.json: changed"),
        "{stdout}"
    );
    let factory = fixture().display().to_string();
    assert_eq!(
        block(&stdout, "protected paths denied"),
        format!(
            "FAIL protected paths denied: .claude/settings.json doesn't deny Edit(config/lint/**)\n     fix: run `factory sync {factory}` again and commit `.claude/settings.json`"
        )
    );

    env.ok(&["sync", &factory]);
    env.commit("synced again");
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
    let deny = &serde_json::from_str::<Value>(
        &fs::read_to_string(env.repo.join(".claude/settings.json")).unwrap(),
    )
    .unwrap()["permissions"]["deny"];
    // The person's `Write` rule stays; sync adds back only its own.
    assert_eq!(
        deny,
        &json!([
            "Edit(.github/**)",
            "Write(config/lint/**)",
            "Edit(config/lint/**)"
        ])
    );
}

#[test]
fn protected_paths_must_have_an_owner() {
    let env = Env::passing("owned");
    env.write(".github/CODEOWNERS", "/config/lint/ @lint-team\n");
    env.commit("fewer owners");
    let text = env.only_failure("protected paths owned");
    assert!(
        text.starts_with(
            "FAIL protected paths owned: .github/CODEOWNERS gives no owner to `.github/**`"
        ),
        "{text}"
    );

    // GitHub reads the first CODEOWNERS it finds; one in the root counts when .github has none.
    fs::remove_file(env.repo.join(".github/CODEOWNERS")).unwrap();
    env.write("CODEOWNERS", "* @everyone\n");
    env.commit("owners in the root");
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
    assert!(
        stdout.contains("ok   protected paths owned: CODEOWNERS\n"),
        "{stdout}"
    );

    fs::remove_file(env.repo.join("CODEOWNERS")).unwrap();
    let text = env.only_failure("protected paths owned");
    assert!(
        text.contains("no CODEOWNERS in .github/, the root or docs/"),
        "{text}"
    );
}

#[test]
fn project_docs_must_not_hold_a_line_of_inits_template() {
    let env = Env::passing("docs-template");
    // One placeholder line of the product brief's template, left in.
    env.write(
        "docs/product-brief.md",
        "# Product brief\n\n## What it does not do\n\n<Deliberate non-goals.>\n",
    );
    let text = env.only_failure("project docs");
    assert!(
        text.starts_with(
            "FAIL project docs: a line of `init`'s template still to fill in: docs/product-brief.md\n"
        ),
        "{text}"
    );
    assert!(text.contains("angle brackets"), "{text}");
    // Angle brackets of the product's own are no template line.
    env.write(
        "docs/product-brief.md",
        "# Product brief\n\n<A note of our own.>\n\n`List<Price>` is what we return.\n",
    );
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
}

#[test]
fn inits_adr_readme_claims_nothing_about_the_decisions_next_to_it() {
    let env = Env::empty("adr-readme");
    env.write("docs/adr/0002-no-regex-in-money-parsing.md", "# 0002\n");
    env.ok(&["init"]);
    let readme = fs::read_to_string(env.repo.join("docs/adr/README.md")).unwrap();
    assert!(!readme.contains("no decisions"), "{readme}");
    assert!(readme.contains("NNNN-short-title.md"), "{readme}");
}

#[test]
fn project_docs_must_be_present() {
    let env = Env::passing("docs");
    fs::remove_file(env.repo.join("GLOSSARY.md")).unwrap();
    let text = env.only_failure("project docs");
    assert!(
        text.starts_with("FAIL project docs: missing: GLOSSARY.md\n     fix: run `factory init`"),
        "{text}"
    );
}

#[test]
fn a_tracked_manifest_needs_its_lock_file() {
    let env = Env::passing("locks");
    env.write("web/package.json", "{}\n");
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "an untracked manifest counts:\n{stdout}");
    env.commit("a web app");
    let text = env.only_failure("lock files");
    assert!(
        text.contains(
            "web/package.json: no `package-lock.json`, `pnpm-lock.yaml` or `yarn.lock` next to it"
        ),
        "{text}"
    );
    env.write("web/package-lock.json", "{}\n");
    env.commit("its lock");
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
}

#[test]
fn gitleaks_decides_by_its_exit_code() {
    let env = Env::passing("secrets");
    let (_, stdout) = env.doctor(&["--offline"]);
    assert_eq!(status(&stdout, "no secrets"), "ok");
    let calls = fs::read_to_string(env.root.join("gitleaks.log")).unwrap();
    assert_eq!(
        calls.trim(),
        format!(
            "git --no-banner --no-color --redact --verbose {}",
            env.repo.display()
        )
    );

    env.gitleaks(1, GITLEAKS_FINDINGS, GITLEAKS_LEAKY_LOG);
    let text = env.only_failure("no secrets");
    assert_eq!(
        text,
        "FAIL no secrets: gitleaks found 2 secrets
     fix: see every finding with `gitleaks git --redact --verbose`; revoke each secret, remove it from the history, and run doctor again; a false positive goes into `.gitleaksignore`
     | config.ini:1 aws-access-token (c4f0cb42)
     | config.ini:3 github-pat (c4f0cb42)"
    );
    assert!(
        !text.contains("REDACTED") && !text.contains("Finding"),
        "{text}"
    );

    // Output it can't read is shown as it is, the last lines.
    env.gitleaks(1, "", "2:16AM WRN leaks found: 1\n");
    let text = env.only_failure("no secrets");
    assert!(text.contains("     | 2:16AM WRN leaks found: 1"), "{text}");

    env.gitleaks(2, "", "unknown flag");
    let text = env.only_failure("no secrets");
    assert!(text.contains("gitleaks failed (exit 2)"), "{text}");

    fs::remove_file(env.bin.join("gitleaks")).unwrap();
    let text = env.only_failure("no secrets");
    assert!(text.contains("`gitleaks` is not installed"), "{text}");
    assert!(text.contains("fix: install gitleaks"), "{text}");
}

#[test]
fn doctor_says_which_checkout_it_looks_at_from_another_worktree() {
    let env = Env::passing("other-worktree");
    let other = env.root.join("other");
    let path = other.to_str().unwrap();
    env.git(&["worktree", "add", "-q", "-b", "topic", path]);
    let args = ["doctor", "--offline", "--no-run"];
    let (_, _, stderr) = env.factory_in(&other, &args);
    let main = env.repo.canonicalize().unwrap();
    assert!(
        stderr.contains("note: this is another worktree")
            && stderr.contains(main.to_str().unwrap()),
        "{stderr}"
    );
    let (_, _, stderr) = env.factory(&args);
    assert!(!stderr.contains("another worktree"), "{stderr}");
}

#[test]
fn doctor_needs_a_git_repository_and_a_factory() {
    let env = Env::empty("usage");
    let outside = env.root.join("not-a-repo");
    fs::create_dir_all(&outside).unwrap();
    let (code, stdout, stderr) = env.factory_in(
        &outside,
        &["doctor", "--factory", fixture().to_str().unwrap()],
    );
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert!(stderr.contains("not in a git repository"), "{stderr}");

    let (code, stdout, stderr) = env.factory(&["doctor"]);
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert!(
        stderr.contains("never synced") && stderr.contains("--factory"),
        "{stderr}"
    );
    assert!(stdout.is_empty(), "{stdout}");

    let (code, _, stderr) = env.factory(&["doctor", "--factory", env.root.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert!(stderr.contains("no factory.yaml"), "{stderr}");
}

#[test]
fn doctor_takes_the_synced_factory_and_a_repository_argument() {
    let env = Env::passing("defaults");
    let (code, stdout, stderr) = env.factory_in(
        &env.root,
        &[
            "doctor",
            "--offline",
            env.repo.join("src").to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        stdout.starts_with("ok   synced: doctor-factory 1.0.0\n"),
        "{stdout}"
    );
}

#[test]
fn init_never_overwrites_and_writes_nothing_twice() {
    let env = Env::empty("init");
    env.write("AGENTS.md", "");
    env.write("GLOSSARY.md", "Our words.\n");
    let stdout = env.ok(&["init"]);
    assert_eq!(
        stdout,
        "wrote docs/adr/README.md\nkept GLOSSARY.md (exists)\nwrote docs/product-brief.md\nkept AGENTS.md (exists)\nwrote .github/CODEOWNERS\n"
    );
    assert_eq!(fs::read_to_string(env.repo.join("AGENTS.md")).unwrap(), "");
    assert_eq!(
        fs::read_to_string(env.repo.join("GLOSSARY.md")).unwrap(),
        "Our words.\n"
    );

    let before: Vec<(String, String)> = files(&env.repo);
    let stdout = env.ok(&["init"]);
    assert!(stdout.lines().all(|l| l.starts_with("kept ")), "{stdout}");
    assert_eq!(stdout.lines().count(), 5);
    assert_eq!(files(&env.repo), before);

    let codeowners = fs::read_to_string(env.repo.join(".github/CODEOWNERS")).unwrap();
    assert!(
        codeowners.contains("# /docs/adr/ @your-team\n"),
        "{codeowners}"
    );
    let adr = fs::read_to_string(env.repo.join("docs/adr/README.md")).unwrap();
    assert!(adr.contains("NNNN-short-title.md"), "{adr}");
}

#[test]
fn init_in_a_synced_repository_names_the_protected_paths_in_codeowners() {
    let env = Env::empty("init-synced");
    env.ok(&["sync", fixture().to_str().unwrap()]);
    env.ok(&["init"]);
    let codeowners = fs::read_to_string(env.repo.join(".github/CODEOWNERS")).unwrap();
    assert!(
        codeowners.contains("\n# /config/lint/** @your-team\n# /.github/** @your-team\n"),
        "{codeowners}"
    );
    assert!(!codeowners.contains("/docs/adr/"), "{codeowners}");
}

#[test]
fn init_needs_a_git_repository() {
    let env = Env::empty("init-outside");
    let outside = env.root.join("not-a-repo");
    fs::create_dir_all(&outside).unwrap();
    let (code, stdout, stderr) = env.factory_in(&outside, &["init"]);
    assert_eq!(code, 2, "{stdout}{stderr}");
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
}

/// Every file under `dir` outside `.git`, with its text, sorted.
fn files(dir: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(&next).unwrap().flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                let relative = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                found.push((relative, fs::read_to_string(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// The real gitleaks, which these tests otherwise fake. Run it with
/// `GITLEAKS=<path to gitleaks> cargo test -p factory-cli --test doctor -- --ignored --nocapture`.
#[test]
#[ignore = "needs a real gitleaks named by GITLEAKS"]
fn the_real_gitleaks() {
    let program = PathBuf::from(std::env::var_os("GITLEAKS").expect("GITLEAKS names gitleaks"));
    let env = Env::passing("real-gitleaks");
    fs::remove_file(env.bin.join("gitleaks")).unwrap();
    std::os::unix::fs::symlink(&program, env.bin.join("gitleaks")).unwrap();

    let (code, stdout) = env.doctor(&["--offline"]);
    println!("clean:\n{}", block(&stdout, "no secrets"));
    assert_eq!(code, 0, "{stdout}");

    // Split, so that the key is nowhere in this repository's own files.
    let key = format!("AKIA{}", "Z7TQ3XPLM4VNWB2R");
    env.write("config.ini", &format!("aws_access_key_id = {key}\n"));
    env.commit("a key");
    let text = env.only_failure("no secrets");
    println!("leaky:\n{text}");
    let commit = env.git(&["rev-parse", "--short=8", "HEAD"]);
    assert!(
        text.contains(&format!(
            "     | config.ini:1 aws-access-token ({})",
            commit.trim()
        )),
        "{text}"
    );
    assert!(!text.contains(&key), "{text}");
}

#[test]
fn rulesets_suffice_when_classic_protection_is_unreadable() {
    let env = Env::passing("classic-403");
    env.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/example/product",
    ]);
    let rules = json!([
        { "type": "required_status_checks",
          "parameters": { "required_status_checks": [{ "context": "check" }] } },
        { "type": "pull_request", "parameters": { "dismiss_stale_reviews_on_push": true } }
    ]);
    let script = |rules: &Value| {
        format!(
            r#"#!/bin/sh
case "$2" in
  repos/example/product) echo '{{"default_branch":"main"}}' ;;
  repos/example/product/branches/main/protection)
    echo 'gh: Resource not accessible by integration (HTTP 403)' >&2; exit 1 ;;
  repos/example/product/rules/branches/main) echo '{rules}' ;;
esac
"#
        )
    };
    env.script("gh", &script(&rules));
    let (code, stdout) = env.doctor(&[]);
    assert_eq!(code, 0, "{stdout}");

    // When the rules don't cover it, the classic error is what to fix first.
    env.script("gh", &script(&json!([])));
    let (code, stdout) = env.doctor(&[]);
    assert_eq!(code, 1, "{stdout}");
    assert_eq!(
        line(&stdout, "branch protection").unwrap(),
        "FAIL branch protection: `gh api` failed (exit 1): gh: Resource not accessible by integration (HTTP 403)"
    );
}

const NO_PROTECTION_ON_THIS_PLAN: &str = "GitHub does not offer branch protection for this repository: it is private on a plan without it";

/// What `gh api` prints for a private repository on a plan without the feature.
fn plan_without_protection(env: &Env, which: &str) {
    let body = r#"{"message":"Upgrade to GitHub Pro or make this repository public to enable this feature.","documentation_url":"https://docs.github.com/rest","status":"403"}"#;
    let answer = |path: &str| {
        if path == which {
            format!(
                "echo '{body}'; echo 'gh: Upgrade to GitHub Pro or make this repository public to enable this feature. (HTTP 403)' >&2; exit 1"
            )
        } else {
            "echo '{\"message\":\"Branch not protected\",\"status\":\"404\"}'; echo 'gh: Branch not protected (HTTP 404)' >&2; exit 1".to_string()
        }
    };
    env.script(
        "gh",
        &format!(
            r#"#!/bin/sh
case "$2" in
  repos/example/product) echo '{{"default_branch":"main"}}' ;;
  repos/example/product/branches/main/protection) {} ;;
  repos/example/product/rules/branches/main) {} ;;
esac
"#,
            answer("protection"),
            answer("rules")
        ),
    );
}

#[test]
fn a_plan_without_branch_protection_is_named_with_its_two_ways_out() {
    for which in ["protection", "rules"] {
        let env = Env::passing(&format!("plan-{which}"));
        env.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/example/product",
        ]);
        plan_without_protection(&env, which);
        let (code, stdout) = env.doctor(&[]);
        assert_eq!(code, 1, "{which}: {stdout}");
        assert_eq!(
            line(&stdout, "branch protection").unwrap(),
            format!("FAIL branch protection: {NO_PROTECTION_ON_THIS_PLAN}"),
            "{which}"
        );
        assert!(
            stdout.contains("fix: make the repository public or change the plan; until then nothing stops a push to the default branch"),
            "{which}: {stdout}"
        );
        assert!(!stdout.contains("gh auth status"), "{which}: {stdout}");
    }
}

// ---- add-ons (profile §9)

/// The doctor's factory with `x-addons: { path: factory }`, beside the repository.
fn addon_factory(env: &Env) -> PathBuf {
    let dir = env.root.join("addon-factory");
    copy_dir(&fixture(), &dir);
    let yaml = dir.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    fs::write(
        &yaml,
        text.replacen(
            "x-version: \"1.0.0\"\n",
            "x-version: \"1.0.0\"\nx-addons: { path: factory }\n",
            1,
        ),
    )
    .unwrap();
    dir
}

#[test]
fn a_document_that_is_always_given_must_be_committed() {
    let env = Env::empty("documents");
    env.write("README.md", "A price service.\n");
    env.commit("first");
    let dir = env.root.join("documents-factory");
    copy_dir(&fixture(), &dir);
    let yaml = dir.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    let keys = "x-version: \"1.0.0\"
x-documents:
  - { file: GLOSSARY.md, given: always, workers: [qa] }
  - { file: \"docs/adr/*.md\", given: linked, workers: [qa] }
";
    fs::write(&yaml, text.replacen("x-version: \"1.0.0\"\n", keys, 1)).unwrap();
    env.ok(&["sync", dir.to_str().unwrap()]);
    env.ok(&["init"]);
    // Written, not committed: a run would not have it.
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 1, "{stdout}");
    assert_eq!(
        block(&stdout, "documents"),
        "FAIL documents: not in HEAD: `GLOSSARY.md`, which the factory gives its workers at every start (x-documents); a run doesn't start without\n     fix: write each and commit it; `factory init` has a template for `GLOSSARY.md`, `docs/product-brief.md` and `AGENTS.md`"
    );
    env.commit("documents");
    let (_, stdout) = env.doctor(&["--offline"]);
    assert_eq!(
        line(&stdout, "documents"),
        Some(
            "ok   documents: given, with the files in HEAD: `GLOSSARY.md` always (1), `docs/adr/*.md` when linked (1)"
        ),
        "{stdout}"
    );

    // Longer than a start can hold: no worker would ever have it.
    env.write("GLOSSARY.md", &"word ".repeat(8001));
    env.commit("a long glossary");
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 1, "{stdout}");
    assert_eq!(
        block(&stdout, "documents"),
        "FAIL documents: too long to give, or not text: `GLOSSARY.md` to qa (at most 40000 characters each, 120000 for one start)\n     fix: split it, or give it only when it is linked: a link can name one section"
    );

    // Git holds only the path a symbolic link leads to.
    fs::rename(env.repo.join("GLOSSARY.md"), env.repo.join("WORDS.md")).unwrap();
    std::os::unix::fs::symlink("WORDS.md", env.repo.join("GLOSSARY.md")).unwrap();
    env.commit("a link");
    let (_, stdout) = env.doctor(&["--offline"]);
    assert!(
        block(&stdout, "documents").starts_with("FAIL documents: not in HEAD: `GLOSSARY.md`"),
        "{stdout}"
    );
}

/// The doctor factory naming `DOCTOR_TEST_TOKEN` for every worker, `DOCTOR_QA_TOKEN` for qa and
/// `DOCTOR_WATCHER_TOKEN` for a worker no stage names.
fn secrets_factory(env: &Env) -> PathBuf {
    let dir = env.root.join("secrets-factory");
    copy_dir(&fixture(), &dir);
    for (file, from, to) in [
        (
            "factory.yaml",
            "x-version: \"1.0.0\"\n",
            "x-version: \"1.0.0\"\nsecrets: [DOCTOR_TEST_TOKEN]\n",
        ),
        (
            "workers/qa/worker.md",
            "x-version: \"1.0.0\"\n",
            "x-version: \"1.0.0\"\nsecrets: [DOCTOR_QA_TOKEN]\n",
        ),
    ] {
        let path = dir.join(file);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replacen(from, to, 1)).unwrap();
    }
    // No stage names this worker: a run never starts it, so its secret is not asked for.
    let watcher = dir.join("workers/watcher");
    fs::create_dir_all(&watcher).unwrap();
    fs::write(
        watcher.join("worker.md"),
        "---\ndescription: Watches production; only an automation would start it.\nx-version: \"1.0.0\"\nsecrets: [DOCTOR_WATCHER_TOKEN]\n---\nYou are the watcher.\n",
    )
    .unwrap();
    dir
}

#[test]
fn every_secret_the_factory_names_is_set_where_doctor_runs() {
    let env = Env::empty("secrets");
    env.write("README.md", "A price service.\n");
    env.commit("first");
    let factory = secrets_factory(&env);
    env.ok(&["sync", factory.to_str().unwrap()]);
    env.ok(&["init"]);
    env.follow_hints();
    env.commit("ready for the factory");

    let text = env.only_failure("secrets");
    assert_eq!(
        text,
        "FAIL secrets: not set here: DOCTOR_QA_TOKEN, DOCTOR_TEST_TOKEN\n     fix: set each in the environment where `factory run drive` runs; a worker gets the secrets the factory names for it from there, and the tools inject nothing"
    );

    let output = env
        .command(env!("CARGO_BIN_EXE_factory"))
        .args(["doctor", "--offline"])
        .env("DOCTOR_TEST_TOKEN", "value-one")
        .env("DOCTOR_QA_TOKEN", "value-two")
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert_eq!(
        line(&stdout, "secrets"),
        Some("ok   secrets: 2 set: DOCTOR_QA_TOKEN, DOCTOR_TEST_TOKEN")
    );
    assert!(!stdout.contains("value-"), "never a value: {stdout}");
}

fn accepted(text: &str) -> String {
    format!("---\nstatus: accepted\n---\n{text}\n")
}

#[test]
fn add_ons_pass_with_none_without_x_addons() {
    let env = Env::passing("addons-none");
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
    assert_eq!(
        line(&stdout, "add-ons"),
        Some("ok   add-ons: none: the factory has no x-addons")
    );
}

#[test]
fn add_ons_need_their_folder_and_init_writes_it_with_an_owner_line() {
    let env = Env::empty("addons-init");
    env.write("README.md", "A price service.\n");
    env.commit("first");
    let factory = addon_factory(&env);
    env.ok(&["sync", factory.to_str().unwrap()]);
    let (_, stdout) = env.doctor(&["--offline"]);
    assert_eq!(
        block(&stdout, "add-ons"),
        "FAIL add-ons: no folder `factory/`, which the factory's x-addons names and its write rule for proposing a lesson needs\n     fix: run `factory init` for `factory/README.md`, and commit it"
    );

    let written = env.ok(&["init"]);
    assert!(written.contains("wrote factory/README.md\n"), "{written}");
    let readme = fs::read_to_string(env.repo.join("factory/README.md")).unwrap();
    for part in [
        "`roles/<workerRole>/`",
        "`workers/<worker>/`",
        "`stages/<stage>/`",
        "`lesson`",
        "`guide`",
        "`example`",
        "Only files with `status: accepted` are loaded",
        "A person accepts a lesson by changing its\n`status`",
    ] {
        assert!(readme.contains(part), "{part}\n---\n{readme}");
    }
    let codeowners = fs::read_to_string(env.repo.join(".github/CODEOWNERS")).unwrap();
    assert!(
        codeowners.contains("\n# /factory/** @your-team\n"),
        "{codeowners}"
    );
    // The same form and owner as the protected paths.
    assert!(
        codeowners.contains("\n# /config/lint/** @your-team\n# /.github/** @your-team\n"),
        "{codeowners}"
    );
    let (_, stdout) = env.doctor(&["--offline"]);
    assert_eq!(
        line(&stdout, "add-ons"),
        Some("ok   add-ons: `factory/`, 0 accepted"),
        "{stdout}"
    );
}

#[test]
fn add_ons_report_every_rule_break_from_the_working_tree() {
    let env = Env::empty("addons-breaks");
    env.write("README.md", "A price service.\n");
    env.commit("first");
    let factory = addon_factory(&env);
    env.ok(&["sync", factory.to_str().unwrap()]);
    env.ok(&["init"]);
    env.write("factory/roles/tester/guide-01-x.md", &accepted("A tester."));
    env.write("factory/workers/builder/note-01-x.md", &accepted("A note."));
    env.write("factory/roles/implement/guide-01-a.md", &accepted("One."));
    env.write("factory/roles/implement/guide-01-b.md", &accepted("Two."));
    env.write("factory/roles/review/guide-01-r.md", &accepted("Review."));
    env.write("factory/stages/build/guide-01-c.md", &accepted("One."));
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 1, "{stdout}");
    let expected = [
        "FAIL add-ons: `factory/` breaks the rules of profile §9 7 times; a run doesn't start until each is fixed",
        "     fix: fix each file or folder named below, and commit; a review place needs an owner in CODEOWNERS",
        "     | factory/roles/implement/guide-01-a.md: number 01 of kind guide is also used by `factory/roles/implement/guide-01-b.md` in this place; a number is never reused, retired files included",
        "     | factory/roles/implement/guide-01-a.md: the same text as `factory/stages/build/guide-01-c.md` in another place; file it once, one level up",
        "     | factory/roles/implement/guide-01-b.md: number 01 of kind guide is also used by `factory/roles/implement/guide-01-a.md` in this place; a number is never reused, retired files included",
        "     | factory/roles/review: a review place without an owner in CODEOWNERS",
        "     | factory/roles/tester: a folder that names no role: the roles are foreman, triage, spec, implement, review, verify and custom",
        "     | factory/stages/build/guide-01-c.md: the same text as `factory/roles/implement/guide-01-a.md` in another place; file it once, one level up",
        "     | factory/workers/builder/note-01-x.md: unknown kind `note`: the kinds are lesson, guide and example",
    ];
    assert_eq!(block(&stdout, "add-ons"), expected.join("\n"));

    env.write(".github/CODEOWNERS", "/factory/** @product-team\n");
    let (_, stdout) = env.doctor(&["--offline"]);
    assert!(
        !block(&stdout, "add-ons").contains("factory/roles/review:"),
        "{stdout}"
    );
}

#[test]
fn init_sync_and_the_hints_make_doctor_pass_with_add_ons() {
    let env = Env::empty("addons-done-when");
    env.write("README.md", "A price service.\n");
    env.commit("first");
    let factory = addon_factory(&env);
    env.ok(&["sync", factory.to_str().unwrap()]);
    env.ok(&["init"]);
    env.follow_hints();
    env.commit("ready for the factory");
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
    assert_eq!(
        line(&stdout, "add-ons"),
        Some("ok   add-ons: `factory/`, 0 accepted")
    );
}

// ---- the gate a stack owes (profile §12, DESIGN §11.1)

/// The doctor's factory with `stacks` (an `x-stacks` block) after `x-version`, beside the
/// repository, as `gate-factory`.
fn stack_factory(env: &Env, stacks: &str) -> PathBuf {
    let dir = env.root.join("gate-factory");
    let _ = fs::remove_dir_all(&dir);
    copy_dir(&fixture(), &dir);
    let yaml = dir.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    fs::write(
        &yaml,
        text.replacen(
            "x-version: \"1.0.0\"\n",
            &format!("x-version: \"1.0.0\"\n{stacks}"),
            1,
        ),
    )
    .unwrap();
    dir
}

/// One stack, `shell`, that applies to every repository here (`check.sh` is tracked), with
/// `gate` as its YAML list.
fn shell(gate: &str) -> String {
    format!("x-stacks:\n  shell:\n    when: \"*.sh\"\n    gate:\n{gate}")
}

impl Env {
    /// A repository that passes `doctor --offline`, synced with a factory declaring `stacks`.
    fn gated(name: &str, stacks: &str) -> Env {
        let env = Env::empty(name);
        env.write("README.md", "A price service.\n");
        env.commit("first");
        let factory = stack_factory(&env, stacks);
        env.ok(&["sync", factory.to_str().unwrap()]);
        env.ok(&["init"]);
        env.follow_hints();
        env.commit("ready for the factory");
        env
    }

    /// The gate's lines: the item `gate` and every `gate <stack> …`, with their indented lines.
    fn gate_lines(stdout: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut inside = false;
        for line in stdout.lines() {
            if ["ok   gate", "FAIL gate", "skip gate"]
                .iter()
                .any(|p| line.starts_with(p))
            {
                inside = true;
                found.push(line.to_string());
            } else if inside && line.starts_with("     ") {
                found.push(line.to_string());
            } else {
                inside = false;
            }
        }
        found
    }

    /// What git knows of the repository's files, ignored ones included, and its worktrees.
    fn untouched(&self) -> (String, String) {
        (
            self.git(&[
                "status",
                "--porcelain",
                "--ignored",
                "--untracked-files=all",
            ]),
            self.git(&["worktree", "list", "--porcelain"]),
        )
    }
}

#[test]
fn the_gate_passes_with_none_when_the_factory_declares_no_stack() {
    let env = Env::passing("gate-none");
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
    assert_eq!(
        Env::gate_lines(&stdout),
        ["ok   gate: the factory declares none"]
    );
}

#[test]
fn a_repository_no_stack_applies_to_fails_as_unverified() {
    let env = Env::gated(
        "gate-unmatched",
        "x-stacks:
  kotlin-gradle:
    when: gradlew
    gate: [{ kind: lint, name: detekt, run: \"touch ran\" }]
  node:
    when: \"web/**/package.json\"
    gate: [{ kind: coverage, name: a threshold, run: \"touch ran\" }]
",
    );
    for args in [&["--offline"][..], &["--offline", "--no-run"]] {
        let (code, stdout) = env.doctor(args);
        assert_eq!(code, 1, "{stdout}");
        assert_eq!(
            Env::gate_lines(&stdout),
            [
                "FAIL gate: no stack of the factory applies to this repository, so its check is unverified: `kotlin-gradle` (when `gradlew`), `node` (when `web/**/package.json`)",
                "     fix: add a stack to the factory's x-stacks whose `when` matches a tracked file of this repository, or correct the `when` of the stack it is on; `/factory-doctor` in Claude Code finds out what this project needs and writes that entry",
            ],
            "{args:?}"
        );
    }
}

#[test]
fn each_requirement_holds_or_fails_with_its_output_and_the_missing_kinds_are_named() {
    let env = Env::gated(
        "gate-hold-fail",
        &shell(
            "      - { kind: lint, name: shellcheck is clean, run: \"echo all clean\" }
      - { kind: static-analysis, name: warnings fail, run: \"echo line one; echo rule SC2086 broken >&2; exit 3\" }
",
        ),
    );
    let before = env.untouched();
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 1, "{stdout}");
    let failed: Vec<&str> = stdout.lines().filter(|l| l.starts_with("FAIL")).collect();
    assert_eq!(failed.len(), 1, "{stdout}");
    let lines = Env::gate_lines(&stdout);
    assert_eq!(
        lines[..3],
        [
            "ok   gate shell: applies by `*.sh`; not required by the factory: architecture-test, coverage, dependencies",
            "ok   gate shell lint `shellcheck is clean`",
            "FAIL gate shell static-analysis `warnings fail`: it did not hold; the last lines of its output",
        ],
        "{stdout}"
    );
    assert!(
        lines[3].starts_with(
            "     fix: make it hold in the repository, or correct the requirement in the factory: stack `shell` requires it of every product on it; it ran in a worktree of HEAD"
        ),
        "{stdout}"
    );
    assert_eq!(
        lines[4..],
        ["     | line one", "     | rule SC2086 broken"],
        "{stdout}"
    );
    assert_eq!(
        env.untouched(),
        before,
        "a failed gate left something behind"
    );
}

#[test]
fn every_command_starts_from_head_and_build_output_is_shared() {
    let env = Env::gated(
        "gate-reset",
        &shell(
            "      - { kind: lint, name: changes files, run: \"echo changed >> README.md && echo new > untracked.txt && mkdir -p build && echo cached > build/out.txt && echo $PWD > worktree.txt && cp worktree.txt build/\" }
      - { kind: coverage, name: sees head, run: \"test \\\"$(cat README.md)\\\" = 'A price service.' && test ! -e untracked.txt && test ! -e worktree.txt && test \\\"$(cat build/out.txt)\\\" = cached\" }
",
        ),
    );
    env.write(".gitignore", "build/\n");
    env.commit("build output is ignored");
    let before = env.untouched();
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 0, "{stdout}");
    assert_eq!(
        Env::gate_lines(&stdout),
        [
            "ok   gate shell: applies by `*.sh`; not required by the factory: static-analysis, architecture-test, dependencies",
            "ok   gate shell lint `changes files`",
            "ok   gate shell coverage `sees head`",
        ]
    );
    // The repository's own checkout and its list of worktrees are as they were.
    assert_eq!(env.untouched(), before);
    assert_eq!(
        fs::read_to_string(env.repo.join("README.md")).unwrap(),
        "A price service.\n"
    );
    assert!(!env.repo.join("build").exists());
    assert!(!env.repo.join(".factory/doctor").exists());
}

#[test]
fn factory_dir_names_the_factory_for_the_command() {
    let env = Env::gated(
        "gate-factory-dir",
        &shell(
            "      - { kind: architecture-test, name: a script of the factory, run: \"sh \\\"$FACTORY_DIR/gate/layers.sh\\\"\" }\n",
        ),
    );
    let factory = env.root.join("gate-factory");
    fs::create_dir_all(factory.join("gate")).unwrap();
    fs::write(
        factory.join("gate/layers.sh"),
        format!(
            "test \"$FACTORY_DIR\" = '{}' && test -f \"$FACTORY_DIR/factory.yaml\" && test -f check.sh\n",
            factory.display()
        ),
    )
    .unwrap();
    // Given as a relative path: the command runs elsewhere and still finds it.
    let (code, stdout, stderr) = env.factory_in(
        &env.root,
        &[
            "doctor",
            "product",
            "--offline",
            "--factory",
            "gate-factory",
        ],
    );
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert_eq!(
        status(
            &stdout,
            "gate shell architecture-test `a script of the factory`"
        ),
        "ok",
        "{stdout}"
    );
}

#[test]
fn no_run_skips_the_commands_and_says_so() {
    let mark = "touch \\\"$FACTORY_DIR/../ran\\\"";
    let env = Env::gated(
        "gate-no-run",
        &shell(&format!(
            "      - {{ kind: lint, name: leaves a mark, run: \"{mark}\" }}\n"
        )),
    );
    let before = env.untouched();
    let (code, stdout) = env.doctor(&["--offline", "--no-run"]);
    assert_eq!(code, 0, "{stdout}");
    assert_eq!(
        Env::gate_lines(&stdout),
        [
            "ok   gate shell: applies by `*.sh`; not required by the factory: static-analysis, architecture-test, coverage, dependencies",
            "skip gate shell lint `leaves a mark` (--no-run)",
        ]
    );
    assert!(
        !env.root.join("ran").exists(),
        "--no-run ran a gate command"
    );
    assert_eq!(env.untouched(), before);

    // Unconfined: under bwrap the mark beside the checkout could not be written.
    let (code, stdout) = env.doctor(&["--offline", "--isolation", "none"]);
    assert_eq!(code, 0, "{stdout}");
    assert!(env.root.join("ran").exists(), "{stdout}");
}

#[test]
fn a_requirement_past_its_timeout_fails() {
    let env = Env::gated(
        "gate-timeout",
        &shell(
            "      - { kind: lint, name: hangs, run: \"echo started; sleep 30\", timeout: 1 }\n",
        ),
    );
    let before = env.untouched();
    let started = std::time::Instant::now();
    let (code, stdout) = env.doctor(&["--offline"]);
    assert!(started.elapsed() < std::time::Duration::from_secs(25));
    assert_eq!(code, 1, "{stdout}");
    let failed = block(&stdout, "gate shell lint `hangs`");
    assert!(failed.starts_with("FAIL "), "{failed}");
    assert!(failed.contains("     | started"), "{failed}");
    assert!(
        failed.contains("     | timed out after 1 s; its process group was ended"),
        "{failed}"
    );
    assert_eq!(env.untouched(), before);
}

/// Under bwrap a gate command writes its worktree and nothing else, as a run's check would.
#[test]
fn a_confined_gate_command_cannot_write_outside_its_worktree() {
    if runtime::find_bwrap().is_none() {
        eprintln!(
            "skipped a_confined_gate_command_cannot_write_outside_its_worktree: `bwrap` is not on the PATH"
        );
        return;
    }
    // The factory is `gate-factory` beside the checkout `product`.
    let env = Env::gated(
        "gate-confined",
        &shell(
            "      - { kind: lint, name: writes the checkout, run: \"touch here.txt && touch \\\"$FACTORY_DIR/../product/escaped.txt\\\"\" }
      - { kind: coverage, name: writes beside it, run: \"touch here.txt && touch \\\"$FACTORY_DIR/../escaped.txt\\\"\" }
",
        ),
    );
    let before = env.untouched();
    let (code, stdout) = env.doctor(&["--offline", "--isolation", "bwrap"]);
    assert_eq!(code, 1, "{stdout}");
    for name in [
        "gate shell lint `writes the checkout`",
        "gate shell coverage `writes beside it`",
    ] {
        let failed = block(&stdout, name);
        assert!(failed.starts_with("FAIL "), "{failed}");
        assert!(failed.contains("Read-only file system"), "{failed}");
        assert!(failed.contains("in bwrap (bwrap)"), "{failed}");
    }
    assert!(!env.repo.join("escaped.txt").exists());
    assert!(!env.root.join("escaped.txt").exists());
    assert_eq!(env.untouched(), before);

    // Unconfined, the same commands write where they like.
    let (code, stdout) = env.doctor(&["--offline", "--isolation", "none"]);
    assert_eq!(code, 0, "{stdout}");
    assert!(env.root.join("escaped.txt").exists());
    assert!(env.repo.join("escaped.txt").exists());
}

// ---- analysers (profile §13)

/// An analyser's program must be there; the analyser itself is never run.
#[test]
fn an_analysers_program_must_exist_and_is_not_run() {
    let env = Env::gated(
        "analysers",
        "x-analysers:
  - { id: area, run: \"touch ran\", tags: [attention] }
  - { id: coverage, run: \"A=1 no-such-analyser --all\", tags: [untested] }
  - { id: size, run: \"touch ran\", tags: [attention] }
  - { id: shell, run: \"{ test -f report || touch ran; } && cd build\", tags: [attention] }
",
    );
    let (code, stdout) = env.doctor(&["--offline"]);
    assert_eq!(code, 1, "{stdout}");
    let failed: Vec<&str> = stdout.lines().filter(|l| l.starts_with("FAIL")).collect();
    assert_eq!(
        failed,
        ["FAIL analyser program `A=1 no-such-analyser --all`: `no-such-analyser` was not found"],
        "{stdout}"
    );
    assert!(stdout.contains("     fix: install `no-such-analyser` and put it on the PATH\n"));
    assert_eq!(status(&stdout, "analyser program `touch ran`"), "ok");
    assert_eq!(stdout.matches("analyser program `touch ran`").count(), 1);
    assert!(!env.repo.join("ran").exists());
}

/// A `run` check a stage requires before its worker starts is a check like any other.
#[test]
fn a_required_check_must_exist_and_pass() {
    let env = Env::empty("required");
    env.write("README.md", "A price service.\n");
    env.commit("first");
    let factory = stack_factory(
        &env,
        "x-analysers: [{ id: area, run: \"true\", tags: [attention] }]\n",
    );
    let yaml = factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    let to = "      to: verify\n";
    let analyse = "      x-analyse: { analysers: [area], require: { checks: [{ run: \"echo not yet; exit 1\" }] } }\n";
    fs::write(&yaml, text.replacen(to, &format!("{analyse}{to}"), 1)).unwrap();
    env.ok(&["sync", factory.to_str().unwrap()]);
    let (_, stdout) = env.doctor(&["--offline"]);
    assert_eq!(
        status(&stdout, "check program `echo not yet; exit 1`"),
        "ok"
    );
    assert_eq!(
        status(&stdout, "check passes `echo not yet; exit 1`"),
        "FAIL"
    );
}
