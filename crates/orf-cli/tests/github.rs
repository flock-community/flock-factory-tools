//! `orf github` against a stand-in `gh` (`orf-test-gh`, linked as `gh` first on the `PATH`): the
//! requests of each spec example, and what a post, a second post and a resumed post send. The
//! real `gh` is never run.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};

fn example(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../orf/spec/open-review-format/examples")
        .join(file)
}

fn golden(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/github/{name}.jsonl"))
}

const PR: u64 = 7;

/// A temp directory with the stand-in `gh` on a `PATH` of its own and one pull request.
struct Env {
    root: PathBuf,
    bin: PathBuf,
    gh: PathBuf,
    log: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct Pr<'a> {
    head: &'a str,
    author: &'a str,
    poster: &'a str,
    diff: String,
}

impl Env {
    /// The log of `name`, on a pull request whose diff is the example's own.
    fn example(name: &str) -> Env {
        let view: Value = serde_json::from_str(
            &fs::read_to_string(example(&format!("{name}.review.json"))).unwrap(),
        )
        .unwrap();
        let head = view["diff"]["head"].as_str().unwrap().to_string();
        // `minimal` has no diff of its own; its comment's line is in `full`'s.
        let (head, diff) = if head == "WORKTREE" {
            ("d4e5f6a".to_string(), "full")
        } else {
            (head, name)
        };
        Env::new(
            name,
            &example(&format!("{name}.review.jsonl")),
            Pr {
                head: &head,
                author: "coding-agent-bot",
                poster: "review-bot",
                diff: fs::read_to_string(example(&format!("{diff}.diff"))).unwrap(),
            },
        )
    }

    fn new(name: &str, log: &Path, pr: Pr) -> Env {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "orf-github-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let env = Env {
            bin: root.join("bin"),
            gh: root.join("gh"),
            log: root.join("review.jsonl"),
            root,
        };
        fs::create_dir_all(&env.bin).unwrap();
        fs::create_dir_all(&env.gh).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_orf-test-gh"), env.bin.join("gh")).unwrap();
        fs::copy(log, &env.log).unwrap();
        let pull =
            json!({ "number": PR, "head": { "sha": pr.head }, "user": { "login": pr.author } });
        fs::write(env.gh.join("pull.json"), pull.to_string()).unwrap();
        fs::write(
            env.gh.join("user.json"),
            json!({ "login": pr.poster }).to_string(),
        )
        .unwrap();
        fs::write(env.gh.join("pull.diff"), pr.diff).unwrap();
        env
    }

    fn orf_with_path(&self, args: &[&str], path: &Path) -> (i32, String, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_orf"))
            .arg("github")
            .arg(&self.log)
            .args(["--pr", &PR.to_string()])
            .args(args)
            .current_dir(&self.root)
            .env("PATH", path)
            .env("ORF_TEST_GH_DIR", &self.gh)
            .output()
            .unwrap();
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    fn orf(&self, args: &[&str]) -> (i32, String, String) {
        self.orf_with_path(args, &self.bin)
    }

    fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.gh.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// The POSTs sent so far: (endpoint, body).
    fn posts(&self) -> Vec<(String, Value)> {
        self.calls()
            .iter()
            .filter(|c| c["args"].as_array().unwrap().iter().any(|a| a == "POST"))
            .map(|c| {
                let args = c["args"].as_array().unwrap();
                (
                    args.last().unwrap().as_str().unwrap().to_string(),
                    serde_json::from_str(c["stdin"].as_str().unwrap()).unwrap(),
                )
            })
            .collect()
    }

    fn github_list(&self, name: &str) -> Vec<Value> {
        fs::read_to_string(self.gh.join(name))
            .map(|t| {
                serde_json::from_str::<Value>(&t)
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .clone()
            })
            .unwrap_or_default()
    }

    /// The GitHub id of the inline comment whose hidden block names `orf_id`.
    fn comment_id(&self, orf_id: &str) -> u64 {
        self.github_list("comments.json")
            .iter()
            .find(|c| {
                c["in_reply_to_id"].is_null()
                    && orf::hidden_block(c["body"].as_str().unwrap())
                        .is_some_and(|h| h["id"] == orf_id)
            })
            .and_then(|c| c["id"].as_u64())
            .unwrap_or_else(|| panic!("no inline comment for {orf_id}"))
    }

    fn dry_run(&self) -> Vec<Value> {
        let (code, out, err) = self.orf(&["--dry-run"]);
        assert_eq!(code, 0, "{err}");
        out.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

/// The checked-in requests of an example; `ORF_BLESS=1` writes them.
fn expected(name: &str, out: &str) -> Vec<Value> {
    let file = golden(name);
    if std::env::var_os("ORF_BLESS").is_some() {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, out).unwrap();
    }
    let text = fs::read_to_string(&file).unwrap_or_else(|_| panic!("{} missing", file.display()));
    assert_eq!(
        out,
        text,
        "{name}: the dry run differs from {}",
        file.display()
    );
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Whether a POST is the golden request: the same body, and the same endpoint once a reply's
/// `{comment_id}` is its root's GitHub id.
fn same_request(env: &Env, sent: &(String, Value), golden: &Value) -> bool {
    let mut endpoint = golden["endpoint"].as_str().unwrap().to_string();
    if let Some(root) = golden["comment_id"]["orf"].as_str() {
        endpoint = endpoint.replace("{comment_id}", &env.comment_id(root).to_string());
    }
    sent.0 == endpoint && sent.1 == golden["body"]
}

const EXAMPLES: [&str; 4] = ["full", "rework", "graded", "minimal"];

#[test]
fn the_dry_run_of_each_example_gives_the_checked_in_requests_and_sends_nothing() {
    for name in EXAMPLES {
        let env = Env::example(name);
        let (code, out, err) = env.orf(&["--dry-run"]);
        assert_eq!(code, 0, "{name}: {err}");
        let requests = expected(name, &out);
        assert!(!requests.is_empty(), "{name}");
        assert!(env.posts().is_empty(), "{name}: a dry run sends nothing");
        let reads: Vec<String> = env
            .calls()
            .iter()
            .map(|c| {
                c["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a.as_str().unwrap())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        assert_eq!(
            reads,
            [
                "api repos/{owner}/{repo}/pulls/7",
                "api user",
                "api -H Accept: application/vnd.github.diff repos/{owner}/{repo}/pulls/7",
                "api --paginate repos/{owner}/{repo}/pulls/7/reviews?per_page=100",
                "api --paginate repos/{owner}/{repo}/pulls/7/comments?per_page=100",
            ],
            "{name}"
        );
    }
}

#[test]
fn the_requests_follow_the_mapping_for_graded() {
    let env = Env::example("graded");
    let requests = env.dry_run();
    assert_eq!(requests.len(), 3);
    let r1 = &requests[0]["body"];
    assert_eq!(r1["event"], "REQUEST_CHANGES");
    assert_eq!(r1["commit_id"], "f0e1d2c");
    let ids: Vec<Value> = r1["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| orf::hidden_block(c["body"].as_str().unwrap()).unwrap()["id"].clone())
        .collect();
    assert_eq!(ids, [json!("c2"), json!("c3")]);
    assert!(
        r1["body"]
            .as_str()
            .unwrap()
            .contains("The story's second example")
    );
    assert_eq!(requests[1]["comment_id"], json!({ "orf": "c3" }));
    let own = &requests[2]["body"];
    assert_eq!(own["event"], "COMMENT");
    let text = own["body"].as_str().unwrap();
    assert!(text.contains("1 closed thread is not shown."), "{text}");
    assert!(
        text.contains("<sub>risk 0.7: The highest hunk; it changes a public signature.</sub>"),
        "{text}"
    );
    // The grades are annotations: lines of this body, not threads on their lines.
    assert!(own.get("comments").is_none(), "{own}");
    assert!(
        text.contains("· **risk 0.45**: A path variable goes straight to the service."),
        "{text}"
    );
}

#[test]
fn a_post_sends_the_golden_requests_in_order_and_a_second_post_sends_nothing() {
    for name in EXAMPLES {
        let env = Env::example(name);
        let golden = env.dry_run();
        let (code, out, err) = env.orf(&[]);
        assert_eq!(code, 0, "{name}: {err}");
        assert_eq!(out.lines().count(), golden.len(), "{name}: {out}");
        let posts = env.posts();
        assert_eq!(posts.len(), golden.len(), "{name}");
        for (sent, wanted) in posts.iter().zip(&golden) {
            assert!(
                same_request(&env, sent, wanted),
                "{name}: sent {sent:?}, wanted {wanted}"
            );
        }
        let (code, out, err) = env.orf(&[]);
        assert_eq!(code, 0, "{name}: {err}");
        assert!(out.is_empty(), "{name}: {out}");
        assert!(err.contains("nothing to post"), "{name}: {err}");
        assert_eq!(
            env.posts().len(),
            golden.len(),
            "{name}: the second post sent something"
        );
        assert!(env.dry_run().is_empty(), "{name}");
    }
}

#[test]
fn a_post_that_fails_halfway_is_finished_by_running_it_again() {
    for name in ["full", "graded"] {
        let count = Env::example(name).dry_run().len();
        for k in 1..=count {
            let env = Env::example(name);
            let golden = env.dry_run();
            fs::write(env.gh.join("fail_at"), k.to_string()).unwrap();
            let (code, _, err) = env.orf(&[]);
            assert_eq!(code, 1, "{name} at {k}: {err}");
            assert!(err.contains("HTTP 502"), "{err}");
            assert!(
                err.contains("orf: posted: ") && err.contains("orf: not posted: "),
                "{err}"
            );
            let before = env.posts().len();
            assert_eq!(before, k, "{name}: {k} attempts, the last one failed");
            let (code, _, err) = env.orf(&[]);
            assert_eq!(code, 0, "{name} at {k}: {err}");
            let rest = &env.posts()[before..];
            assert_eq!(rest.len(), count - (k - 1), "{name} at {k}: {rest:?}");
            for (sent, wanted) in rest.iter().zip(&golden[k - 1..]) {
                assert!(
                    same_request(&env, sent, wanted),
                    "{name} at {k}: {sent:?} vs {wanted}"
                );
            }
            assert!(env.dry_run().is_empty(), "{name} at {k}");
        }
    }
}

#[test]
fn the_pull_requests_author_posts_comments_with_the_verdict_first() {
    let env = Env::new(
        "author",
        &example("graded.review.jsonl"),
        Pr {
            head: "f0e1d2c",
            author: "sjors",
            poster: "sjors",
            diff: fs::read_to_string(example("graded.diff")).unwrap(),
        },
    );
    let requests = env.dry_run();
    let r1 = &requests[0]["body"];
    assert_eq!(r1["event"], "COMMENT");
    assert!(
        r1["body"]
            .as_str()
            .unwrap()
            .starts_with("**Verdict: REJECT**\n")
    );
    let (code, _, err) = env.orf(&[]);
    assert_eq!(
        code, 0,
        "the stand-in refuses a verdict from the author: {err}"
    );
}

#[test]
fn a_comment_whose_line_the_pull_requests_diff_lacks_is_a_line_of_the_review_body() {
    let diff = fs::read_to_string(example("graded.diff")).unwrap();
    let cut = diff
        .find("diff --git a/src/main/resources/application.yaml")
        .unwrap();
    let end = diff
        .find("diff --git a/src/test/kotlin/PriceServiceTest.kt")
        .unwrap();
    let without_yaml = format!("{}{}", &diff[..cut], &diff[end..]);
    let env = Env::new(
        "noline",
        &example("graded.review.jsonl"),
        Pr {
            head: "f0e1d2c",
            author: "coding-agent-bot",
            poster: "review-bot",
            diff: without_yaml,
        },
    );
    let requests = env.dry_run();
    let r1 = &requests[0]["body"];
    let inline: Vec<Value> = r1["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| orf::hidden_block(c["body"].as_str().unwrap()).unwrap()["id"].clone())
        .collect();
    assert_eq!(inline, [json!("c3")]);
    let body = r1["body"].as_str().unwrap();
    assert!(
        body.contains("on `src/main/resources/application.yaml` RIGHT 6: **issue (blocking):** `unknown-store-status`"),
        "{body}"
    );
    let (code, _, err) = env.orf(&[]);
    assert_eq!(
        code, 0,
        "the stand-in refuses a line outside the diff: {err}"
    );
}

#[test]
fn a_pull_request_at_another_commit_is_refused_unless_the_diff_is_the_worktree() {
    let env = Env::new(
        "head",
        &example("graded.review.jsonl"),
        Pr {
            head: "9999999",
            author: "a",
            poster: "b",
            diff: fs::read_to_string(example("graded.diff")).unwrap(),
        },
    );
    let (code, out, err) = env.orf(&["--dry-run"]);
    assert_eq!(code, 1, "{err}");
    assert!(out.is_empty());
    assert!(err.contains("f0e1d2c") && err.contains("9999999"), "{err}");
    let minimal = Env::example("minimal");
    let (code, _, err) = minimal.orf(&["--dry-run"]);
    assert_eq!(code, 0, "{err}");
}

#[test]
fn a_missing_or_failing_gh_is_exit_2_with_its_message() {
    let env = Env::example("graded");
    let empty = env.root.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let (code, _, err) = env.orf_with_path(&["--dry-run"], &empty);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("`gh` is not on the PATH"), "{err}");
    fs::write(env.gh.join("fail_read"), "/reviews").unwrap();
    let (code, _, err) = env.orf(&["--dry-run"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("gh: HTTP 502: Bad Gateway"), "{err}");
}

#[test]
fn a_log_without_a_diff_event_is_exit_3_and_reads_nothing() {
    let env = Env::example("graded");
    let first = fs::read_to_string(&env.log).unwrap();
    let no_diff: String = first
        .lines()
        .filter(|l| !l.contains("\"type\":\"diff\"") && !l.contains("\"type\": \"diff\""))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_ne!(no_diff, first);
    fs::write(&env.log, no_diff).unwrap();
    let (code, _, err) = env.orf(&["--dry-run"]);
    assert_eq!(code, 3, "{err}");
    assert!(env.calls().is_empty());
}

/// Every body the export would send: reviews, their inline comments and replies.
fn bodies(requests: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for r in requests {
        out.push(r["body"]["body"].as_str().unwrap().to_string());
        for c in r["body"]["comments"].as_array().into_iter().flatten() {
            out.push(c["body"].as_str().unwrap().to_string());
        }
    }
    out
}

#[test]
fn a_footer_ends_every_body_above_the_hidden_block_and_a_second_post_sends_nothing() {
    let footer = "Posted by the factory.";
    for name in EXAMPLES {
        let env = Env::example(name);
        let plain = env.dry_run();
        let (code, out, err) = env.orf(&["--dry-run", "--footer", footer]);
        assert_eq!(code, 0, "{name}: {err}");
        let footed: Vec<Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(footed.len(), plain.len(), "{name}");
        // GitHub refuses a review whose `comments` is null: a footer adds no key.
        for (with, without) in footed.iter().zip(&plain) {
            let keys = |r: &Value| {
                r["body"]
                    .as_object()
                    .map(|o| o.keys().cloned().collect::<Vec<_>>())
            };
            assert_eq!(keys(with), keys(without), "{name}");
        }
        for (with, without) in bodies(&footed).iter().zip(bodies(&plain)) {
            let mark = without.rfind("<!-- open-review-format: ").unwrap();
            let wanted = format!("{}{footer}\n\n{}", &without[..mark], &without[mark..]);
            assert_eq!(with, &wanted, "{name}");
            assert!(without[..mark].ends_with("\n\n"), "{name}: {without}");
            assert_eq!(
                orf::hidden_block(with),
                orf::hidden_block(&without),
                "{name}"
            );
        }

        let (code, _, err) = env.orf(&["--footer", footer]);
        assert_eq!(code, 0, "{name}: {err}");
        let sent = env.posts().len();
        assert_eq!(sent, plain.len(), "{name}");
        for args in [&["--footer", footer][..], &[]] {
            let (code, out, err) = env.orf(args);
            assert_eq!(code, 0, "{name}: {err}");
            assert_eq!(out, "", "{name}");
            assert_eq!(
                env.posts().len(),
                sent,
                "{name}: posted twice with {args:?}"
            );
        }
    }
}
