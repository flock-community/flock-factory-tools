//! The one thing that listens: on 127.0.0.1, for GET, and only for a fixed list of addresses. No
//! address is ever made into a path of a file.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use serde::Serialize;

use crate::board::Board;
use crate::pages;

/// Larger than any request a browser sends here.
const MAX_HEAD: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
/// Connections answered at the same time; one more is closed.
const MAX_OPEN: usize = 64;
/// The page loads its own two files and asks this server, and the browser holds it to that: what a
/// model wrote can neither run nor send anything.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

const HTML: &str = "text/html; charset=utf-8";
const PLAIN: &str = "text/plain; charset=utf-8";

/// The built page (README, "The page").
const FILES: [(&str, &str, &[u8]); 4] = [
    ("/", HTML, include_bytes!("../web/dist/index.html")),
    (
        "/app.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/dist/app.js"),
    ),
    (
        "/app.css",
        "text/css; charset=utf-8",
        include_bytes!("../web/dist/app.css"),
    ),
    (
        "/icon.svg",
        "image/svg+xml",
        include_bytes!("../web/dist/icon.svg"),
    ),
];

/// Answers until the process ends.
pub fn serve(listener: &TcpListener, port: u16, board: Board) {
    let board = Mutex::new(board);
    let open = AtomicUsize::new(0);
    thread::scope(|scope| {
        for stream in listener.incoming().flatten() {
            if open.fetch_add(1, Ordering::Relaxed) >= MAX_OPEN {
                open.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            scope.spawn(|| {
                // A browser that went away is no news.
                let _ = answer(stream, port, &board);
                open.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
}

fn answer(mut stream: TcpStream, port: u16, board: &Mutex<Board>) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let response = match read_head(&mut stream)? {
        Some(head) => respond(&head, port, board),
        None => text(400, "Bad request.\n"),
    };
    stream.write_all(&response)?;
    stream.flush()
}

/// The request line and headers; `None` when they are too long, cut off or not UTF-8.
fn read_head(stream: &mut impl Read) -> io::Result<Option<String>> {
    let mut buffer = Vec::new();
    let mut chunk = [0; 2048];
    while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk)?;
        if n == 0 || buffer.len() + n > MAX_HEAD {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..n]);
    }
    Ok(String::from_utf8(buffer).ok())
}

/// The whole answer to a request with this head.
pub fn respond(head: &str, port: u16, board: &Mutex<Board>) -> Vec<u8> {
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return text(400, "Bad request.\n");
    };
    if !version.starts_with("HTTP/1.") {
        return text(400, "Bad request.\n");
    }
    let headers: Vec<(&str, &str)> = lines
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim(), value.trim()))
        .collect();
    let header = |wanted: &str| {
        let mut all = headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(wanted));
        all.next()
            .map(|(_, value)| *value)
            .filter(|_| all.next().is_none())
    };
    // A web page can reach 127.0.0.1 through a name of its own that it points there; its requests
    // carry that name.
    let ours = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    if !header("host").is_some_and(|host| ours.iter().any(|our| our == host)) {
        return text(400, "Unexpected Host.\n");
    }
    if method != "GET" {
        return response(405, PLAIN, b"Only GET.\n", &[("Allow", "GET")]);
    }
    let path = target.split('?').next().unwrap_or_default();
    if let Some((_, kind, bytes)) = FILES.iter().find(|(at, ..)| *at == path) {
        return response(200, kind, bytes, &[]);
    }
    // A panic while another request had it leaves only what is read again anyway.
    let mut board = board.lock().unwrap_or_else(PoisonError::into_inner);
    let known = header("if-none-match");
    let parts: Vec<&str> = path.split('/').skip(1).collect();
    match parts.as_slice() {
        ["api", "overview"] => json(Some(pages::overview(&mut board)), known),
        ["api", "products", id] => json(pages::product(&mut board, id), known),
        ["api", "products", id, "runs", run] => json(pages::run(&mut board, id, run), known),
        ["api", "factories", id] => json(pages::factory(&mut board, id), known),
        _ => text(404, "Not found.\n"),
    }
}

/// The page as JSON; nothing when the browser has the same already.
fn json<T: Serialize>(page: Option<T>, known: Option<&str>) -> Vec<u8> {
    let Some(page) = page else {
        return text(404, "Not found.\n");
    };
    let Ok(body) = serde_json::to_vec(&page) else {
        return text(500, "The page can't be written.\n");
    };
    let mut hasher = DefaultHasher::new();
    body.hash(&mut hasher);
    let tag = format!("\"{:016x}\"", hasher.finish());
    if known == Some(tag.as_str()) {
        return response(304, "application/json", &[], &[("ETag", &tag)]);
    }
    response(200, "application/json", &body, &[("ETag", &tag)])
}

fn text(status: u16, body: &str) -> Vec<u8> {
    response(status, PLAIN, body.as_bytes(), &[])
}

fn response(status: u16, kind: &str, body: &[u8], extra: &[(&str, &str)]) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        304 => "Not Modified",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Internal Server Error",
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: {CSP}\r\n",
        body.len()
    );
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}
