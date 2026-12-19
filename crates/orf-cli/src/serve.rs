//! `orf serve`: the review page, written once or served on 127.0.0.1 (DESIGN §6).

use std::fs;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use orf::{
    Diagnostic, FoldOptions, RefLog, check_anchors, fold, parse_log, parse_unified_diff,
    render_incomplete, render_page, to_pretty,
};
use serde_json::Value;

use crate::{FAILED, Log, OK, USAGE_OR_IO, has_errors, outcome, report};

/// Gives the diff's text; called on every request, so a page shown during a run follows its
/// head.
pub type DiffText = Box<dyn Fn() -> Result<String, String>>;

/// The page of the log under `git_ref` in `repo`, ordered by the default tag: `factory view`.
pub fn serve_ref(
    repo: PathBuf,
    git_ref: &str,
    diff: DiffText,
    port: Option<u16>,
    out: Option<&Path>,
) -> ExitCode {
    let code = match RefLog::new(repo, git_ref) {
        Ok(log) => run(Log::Ref(log), Some(diff), orf::DEFAULT_TAG, port, out),
        Err(error) => {
            eprintln!("orf: {error}");
            USAGE_OR_IO
        }
    };
    ExitCode::from(code)
}

pub(crate) fn diff_file(path: PathBuf) -> DiffText {
    Box::new(move || {
        fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))
    })
}

pub(crate) fn run(
    log: Log,
    diff: Option<DiffText>,
    tag: &str,
    port: Option<u16>,
    out: Option<&Path>,
) -> u8 {
    match out {
        Some(out) => write_once(&log, diff.as_ref(), tag, out),
        None => listen(&log, diff.as_ref(), tag, port),
    }
}

struct Rendered {
    view: Option<Value>,
    diagnostics: Vec<Diagnostic>,
    html: String,
}

/// `Err` is a log or diff that can't be read or parsed: no page at all.
fn render(log: &Log, diff: Option<&DiffText>, tag: &str) -> Result<Rendered, String> {
    let diff = match diff {
        Some(text) => {
            Some(parse_unified_diff(&text()?).map_err(|error| format!("the diff: {error}"))?)
        }
        None => None,
    };
    let (events, mut diagnostics) = parse_log(&log.read_text()?);
    let folded = fold(&events, FoldOptions::default());
    diagnostics.extend(folded.diagnostics);
    let html = match &folded.view {
        Some(view) => {
            if let Some(diff) = &diff {
                diagnostics.extend(check_anchors(view, diff));
            }
            render_page(view, diff.as_ref(), &diagnostics, tag)
        }
        None => render_incomplete(&diagnostics),
    };
    Ok(Rendered {
        view: folded.view,
        diagnostics,
        html,
    })
}

fn write_once(log: &Log, diff: Option<&DiffText>, tag: &str, out: &Path) -> u8 {
    let rendered = match render(log, diff, tag) {
        Ok(rendered) => rendered,
        Err(message) => {
            eprintln!("orf: {message}");
            return USAGE_OR_IO;
        }
    };
    report(&rendered.diagnostics);
    if rendered.view.is_none() {
        if !has_errors(&rendered.diagnostics) {
            eprintln!("orf: the log has no `diff` event yet, so there is no view");
        }
        return outcome(&rendered.diagnostics);
    }
    let written = if out == Path::new("-") {
        io::stdout().lock().write_all(rendered.html.as_bytes())
    } else {
        fs::write(out, &rendered.html)
    };
    if let Err(error) = written {
        eprintln!("orf: cannot write {}: {error}", out.display());
        return USAGE_OR_IO;
    }
    // The page lists the errors, so it is written anyway; the exit code still says so.
    if has_errors(&rendered.diagnostics) {
        FAILED
    } else {
        OK
    }
}

fn listen(log: &Log, diff: Option<&DiffText>, tag: &str, port: Option<u16>) -> u8 {
    let asked = port.unwrap_or(0);
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, asked)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("orf: cannot listen on 127.0.0.1:{asked}: {error}");
            return USAGE_OR_IO;
        }
    };
    let port = match listener.local_addr() {
        Ok(address) => address.port(),
        Err(error) => {
            eprintln!("orf: {error}");
            return USAGE_OR_IO;
        }
    };
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "http://127.0.0.1:{port}/");
    let _ = stdout.flush();
    drop(stdout);
    // One request at a time: a person reloading a page. Ctrl-C's default action ends the loop.
    for stream in listener.incoming() {
        let answered = stream.and_then(|stream| answer(stream, port, log, diff, tag));
        if let Err(error) = answered {
            eprintln!("orf: a request failed: {error}");
        }
    }
    OK
}

/// Larger than any request a browser sends for this page.
const MAX_HEAD: usize = 16 * 1024;
/// A client that sends nothing must not hold the only request slot for long.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The page has no script and loads nothing; the browser is told to hold it to that.
const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn answer(
    mut stream: TcpStream,
    port: u16,
    log: &Log,
    diff: Option<&DiffText>,
    tag: &str,
) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let head = read_head(&mut stream)?;
    let response = respond(head.as_deref(), port, || render(log, diff, tag));
    stream.write_all(&response)?;
    stream.flush()
}

/// The request line and headers; `None` when they are too long or not UTF-8.
fn read_head(stream: &mut TcpStream) -> io::Result<Option<String>> {
    let mut buffer = Vec::new();
    let mut chunk = [0; 2048];
    while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
        if buffer.len() > MAX_HEAD {
            return Ok(None);
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..n]);
    }
    Ok(String::from_utf8(buffer).ok())
}

fn respond(
    head: Option<&str>,
    port: u16,
    render: impl FnOnce() -> Result<Rendered, String>,
) -> Vec<u8> {
    let bad = || response(400, "text/plain", "Bad request.\n", &[]);
    let Some(head) = head else {
        return bad();
    };
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return bad();
    };
    if !version.starts_with("HTTP/1.") {
        return bad();
    }
    // A page on 127.0.0.1 can still be reached by a web page through a DNS name rebound to
    // it; such a request carries that name as its Host.
    let host = lines
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("host"))
        .map(|(_, value)| value.trim());
    let ours = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    if !host.is_some_and(|host| ours.iter().any(|o| o == host)) {
        return response(400, "text/plain", "Unexpected Host.\n", &[]);
    }
    if method != "GET" {
        return response(405, "text/plain", "Only GET.\n", &[("Allow", "GET")]);
    }
    let path = target.split('?').next().unwrap_or_default();
    match path {
        "/" => match render() {
            Ok(rendered) => response(200, "text/html; charset=utf-8", &rendered.html, &[]),
            Err(message) => response(
                500,
                "text/plain; charset=utf-8",
                &format!("{message}\n"),
                &[],
            ),
        },
        "/view.json" => match render() {
            Ok(Rendered {
                view: Some(view), ..
            }) => response(200, "application/json", &to_pretty(&view), &[]),
            Ok(_) => response(
                404,
                "text/plain",
                "The log has no `diff` event yet, so there is no view.\n",
                &[],
            ),
            Err(message) => response(
                500,
                "text/plain; charset=utf-8",
                &format!("{message}\n"),
                &[],
            ),
        },
        _ => response(404, "text/plain", "Not found.\n", &[]),
    }
}

fn response(status: u16, content_type: &str, body: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Internal Server Error",
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: {CSP}\r\n",
        body.len()
    );
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body.as_bytes());
    bytes
}
