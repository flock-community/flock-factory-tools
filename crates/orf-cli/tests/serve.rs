//! `orf serve`: the review page written with `--out`, or served on 127.0.0.1.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

fn example(file: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../orf/spec/open-review-format/examples")
        .join(file)
        .to_str()
        .unwrap()
        .to_string()
}

fn orf(args: &[&str]) -> (i32, Vec<u8>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_orf"))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        output.stdout,
        String::from_utf8(output.stderr).unwrap(),
    )
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "orf-serve-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn file(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A running `orf serve`, killed when dropped.
struct Server {
    child: Child,
    port: u16,
}

impl Server {
    fn start(args: &[&str]) -> Server {
        let mut child = Command::new(env!("CARGO_BIN_EXE_orf"))
            .arg("serve")
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line
            .strip_prefix("http://127.0.0.1:")
            .and_then(|rest| rest.strip_suffix("/\n"))
            .unwrap_or_else(|| panic!("printed {line:?}"))
            .parse()
            .unwrap();
        Server { child, port }
    }

    fn request(&self, raw: &str) -> (u16, String, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.write_all(raw.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head.to_string(), body.to_string())
    }

    fn get(&self, path: &str) -> (u16, String, String) {
        self.request(&format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            self.port
        ))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn graded_args() -> [String; 3] {
    [
        example("graded.review.jsonl"),
        "--diff".into(),
        example("graded.diff"),
    ]
}

// ---- --out

#[test]
fn out_writes_the_page_to_a_file_or_standard_output() {
    let scratch = Scratch::new("out");
    let page = scratch.file("page.html");
    let [log, flag, diff] = graded_args();
    let (code, stdout, stderr) = orf(&["serve", &log, &flag, &diff, "--out", &page]);
    assert_eq!(
        (code, stdout.as_slice(), stderr.as_str()),
        (0, &b""[..], "")
    );
    let written = fs::read_to_string(&page).unwrap();
    assert!(written.starts_with("<!DOCTYPE html>"));
    assert!(written.contains("Read carefully"));

    let (code, stdout, _) = orf(&["serve", &log, &flag, &diff, "--out", "-"]);
    assert_eq!(code, 0);
    assert_eq!(String::from_utf8(stdout).unwrap(), written, "same bytes");
}

#[test]
fn out_orders_by_another_tag() {
    let (code, stdout, _) = orf(&[
        "serve",
        &example("full.review.jsonl"),
        "--diff",
        &example("full.diff"),
        "--tag",
        "attention",
        "--out",
        "-",
    ]);
    assert_eq!(code, 0);
    assert!(
        String::from_utf8(stdout)
            .unwrap()
            .contains("A decision the story did not cover")
    );
}

#[test]
fn out_without_a_diff_event_exits_3_and_writes_nothing() {
    let scratch = Scratch::new("incomplete");
    let log = scratch.file("x.review.jsonl");
    let full = fs::read_to_string(example("full.review.jsonl")).unwrap();
    let without: String = full.lines().skip(1).map(|l| format!("{l}\n")).collect();
    fs::write(&log, without).unwrap();
    let page = scratch.file("page.html");
    let (code, _, stderr) = orf(&["serve", &log, "--out", &page]);
    assert_eq!(code, 3, "{stderr}");
    assert!(!Path::new(&page).exists());
}

#[test]
fn out_with_errors_still_writes_the_page_and_exits_1() {
    // `minimal` comments on line 44 of PriceService.kt; this diff shows only lines 1 to 3.
    let scratch = Scratch::new("errors");
    let diff = scratch.file("short.diff");
    let path = "src/main/kotlin/PriceService.kt";
    fs::write(
        &diff,
        // An added file of three lines: the comment's line 44 is past its end.
        format!("diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,3 @@\n+a\n+b\n+c\n"),
    )
    .unwrap();
    let page = scratch.file("page.html");
    let (code, _, stderr) = orf(&[
        "serve",
        &example("minimal.review.jsonl"),
        "--diff",
        &diff,
        "--out",
        &page,
    ]);
    assert_eq!(code, 1);
    assert!(stderr.contains("error[line-not-in-file]"), "{stderr}");
    let written = fs::read_to_string(&page).unwrap();
    assert!(written.contains("error[line-not-in-file]"));
    assert!(
        written.contains("class=\"lost\""),
        "the thread is listed last"
    );
}

#[test]
fn serve_usage_errors_exit_2() {
    let [log, flag, diff] = graded_args();
    assert_eq!(orf(&["serve"]).0, 2);
    assert_eq!(
        orf(&["serve", &log, "--diff", "/nonexistent.diff", "--out", "-"]).0,
        2
    );
    assert_eq!(
        orf(&["serve", &log, &flag, &diff, "--out", "-", "--port", "1"]).0,
        2
    );
    let scratch = Scratch::new("bad-diff");
    let bad = scratch.file("bad.diff");
    fs::write(
        &bad,
        "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ nonsense @@\n",
    )
    .unwrap();
    assert_eq!(orf(&["serve", &log, "--diff", &bad, "--out", "-"]).0, 2);
}

// ---- the server

#[test]
fn the_served_page_is_the_written_page() {
    let [log, flag, diff] = graded_args();
    let server = Server::start(&[&log, &flag, &diff]);
    let (status, head, body) = server.get("/");
    assert_eq!(status, 200, "{head}");
    assert!(head.contains("Content-Type: text/html; charset=utf-8"));
    assert!(head.contains("Content-Security-Policy: default-src 'none'"));
    let (_, written, _) = orf(&["serve", &log, &flag, &diff, "--out", "-"]);
    assert_eq!(body.as_bytes(), written.as_slice());
}

#[test]
fn every_request_reads_the_log_again() {
    let scratch = Scratch::new("reload");
    let log = scratch.file("x.review.jsonl");
    fs::copy(example("graded.review.jsonl"), &log).unwrap();
    let server = Server::start(&[&log, "--diff", &example("graded.diff")]);
    assert!(!server.get("/").2.contains("Added after the first look."));
    let event = r#"{"eid":"e99","type":"comment","at":"2026-12-19T10:00:00+01:00","actor":{"name":"sjors","type":"human"},"comment":{"id":"c99","body":"Added after the first look."}}"#;
    let mut file = OpenOptions::new().append(true).open(&log).unwrap();
    writeln!(file, "{event}").unwrap();
    assert!(server.get("/").2.contains("Added after the first look."));
}

#[test]
fn view_json_is_the_folded_view() {
    let [log, flag, diff] = graded_args();
    let server = Server::start(&[&log, &flag, &diff]);
    let (status, head, body) = server.get("/view.json");
    assert_eq!(status, 200);
    assert!(head.contains("Content-Type: application/json"));
    assert_eq!(
        body,
        fs::read_to_string(example("graded.review.json")).unwrap()
    );
}

#[test]
fn nothing_else_is_served() {
    let [log, flag, diff] = graded_args();
    let server = Server::start(&[&log, &flag, &diff]);
    for path in [
        "/x",
        "/../../etc/passwd",
        "/graded.diff",
        "//etc/passwd",
        "/view.json/",
    ] {
        assert_eq!(server.get(path).0, 404, "{path}");
    }
    assert_eq!(server.get("/?reload=1").0, 200, "a query is ignored");
    let port = server.port;
    let (status, head, _) = server.request(&format!(
        "POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n"
    ));
    assert_eq!(status, 405);
    assert!(head.contains("Allow: GET"));
    assert_eq!(
        server
            .request("GET / HTTP/1.1\r\nHost: evil.example:80\r\n\r\n")
            .0,
        400,
        "another Host, as a rebound DNS name would send"
    );
    assert_eq!(server.request("nonsense\r\n\r\n").0, 400);
    assert_eq!(server.get("/").0, 200, "still serving");
}

#[test]
fn a_log_without_a_diff_event_is_served_as_a_page_that_says_so() {
    let scratch = Scratch::new("serve-incomplete");
    let log = scratch.file("x.review.jsonl");
    fs::write(&log, "").unwrap();
    let server = Server::start(&[&log]);
    let (status, _, body) = server.get("/");
    assert_eq!(status, 200);
    assert!(body.contains("no `diff` event"));
    assert_eq!(server.get("/view.json").0, 404);
}

#[test]
fn a_given_port_is_used() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let [log, flag, diff] = graded_args();
    let server = Server::start(&[&log, &flag, &diff, "--port", &port.to_string()]);
    assert_eq!(server.port, port);
    assert_eq!(server.get("/").0, 200);
}
