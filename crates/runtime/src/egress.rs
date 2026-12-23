//! The one way out of a confined process whose factory has a `networkPolicy` (DESIGN §8). The
//! process has a network of its own with nothing in it but itself. The driver listens on a unix
//! socket, which is a file and so reaches inside; a bridge inside ([`enter`]) offers it as an
//! HTTP proxy on the process's own localhost. The driver opens a connection only to a host on
//! the list: it sees names, never what is sent, which stays encrypted end to end.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use profile::Factory;

/// The longest request head read: a `CONNECT` line and a client's few headers.
const HEAD_BYTES: usize = 16 * 1024;
const DIAL: Duration = Duration::from_secs(20);
/// How long an address gets before the next is tried beside it (RFC 8305).
const HEAD_START: Duration = Duration::from_millis(250);
/// How long a client gets to send its request, so one that says nothing holds nothing.
const ASK: Duration = Duration::from_secs(30);

/// The hidden command of `factory` that [`enter`]s.
pub const ENTER: &str = "enter-network";
/// The hidden command of `factory` that [`bridge`]s.
pub const BRIDGE: &str = "bridge-network";

/// An open way out: listens until dropped.
pub struct Egress {
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    refused: Arc<Mutex<BTreeSet<String>>>,
}

impl Egress {
    /// Listens for one confined process that may reach `allowed` and nothing else. `vars` is the
    /// driver's environment: its own proxy, where it has one, is used to go out.
    pub fn open(allowed: Vec<String>, vars: &[(OsString, OsString)]) -> io::Result<Egress> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Not in the run's directory: a socket's path has at most 107 bytes.
        let dir = std::env::temp_dir().join(format!(
            "factory-net-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let egress = Egress {
            stop: Arc::default(),
            refused: Arc::default(),
            dir,
        };
        let listener = UnixListener::bind(egress.socket())?;
        let (stop, refused) = (egress.stop.clone(), egress.refused.clone());
        let route = Arc::new(Route {
            allowed,
            proxy: Proxy::of(vars),
        });
        thread::spawn(move || {
            for client in listener.incoming() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(client) = client else { continue };
                let (route, refused) = (route.clone(), refused.clone());
                // One that breaks is that client's trouble only.
                thread::spawn(move || {
                    let _ = serve(client, &route, &refused);
                });
            }
        });
        Ok(egress)
    }

    /// The folder the confined process must see.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The socket in it.
    pub fn socket(&self) -> PathBuf {
        self.dir.join("s")
    }

    /// The hosts asked for and refused so far, in order.
    pub fn refused(&self) -> Vec<String> {
        self.refused
            .lock()
            .map(|refused| refused.iter().cloned().collect())
            .unwrap_or_default()
    }
}

impl Drop for Egress {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = UnixStream::connect(self.socket());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Route {
    allowed: Vec<String>,
    proxy: Option<Proxy>,
}

/// The driver's own proxy, from the variables every tool reads.
struct Proxy {
    address: String,
    authorization: Option<String>,
    direct: Vec<String>,
}

impl Proxy {
    fn of(vars: &[(OsString, OsString)]) -> Option<Proxy> {
        let get = |names: [&str; 2]| {
            names.iter().find_map(|name| {
                vars.iter()
                    .rev()
                    .find(|(n, value)| n == name && !value.is_empty())
                    .map(|(_, value)| value.to_string_lossy().into_owned())
            })
        };
        let url = get(["HTTPS_PROXY", "https_proxy"])?;
        let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
        let rest = rest.split('/').next().unwrap_or(rest);
        let (user, address) = match rest.rsplit_once('@') {
            Some((user, address)) => (Some(user), address),
            None => (None, rest),
        };
        let has_port = address
            .rsplit_once(':')
            .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
        Some(Proxy {
            address: if has_port {
                address.to_string()
            } else {
                format!("{address}:80")
            },
            authorization: user.map(|user| {
                let decoded: Vec<u8> = percent_encoding::percent_decode_str(user).collect();
                format!("Proxy-Authorization: Basic {}\r\n", base64(&decoded))
            }),
            direct: get(["NO_PROXY", "no_proxy"])
                .unwrap_or_default()
                .split(',')
                .map(|name| name.trim().trim_start_matches('*').to_lowercase())
                .filter(|name| !name.is_empty())
                .collect(),
        })
    }

    /// Whether `host` is on the list of those reached without it: itself or a name below one.
    fn skips(&self, host: &str) -> bool {
        self.direct.iter().any(|name| {
            let below = name.trim_start_matches('.');
            host == below || host.ends_with(&format!(".{below}"))
        })
    }
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let n = three
            .iter()
            .chain([0, 0].iter())
            .take(3)
            .fold(0u32, |n, byte| n << 8 | u32::from(*byte));
        for place in 0..4 {
            if place <= three.len() {
                text.push(DIGITS[(n >> (18 - 6 * place) & 63) as usize] as char);
            } else {
                text.push('=');
            }
        }
    }
    text
}

/// The hosts `policy`, an OFS `networkPolicy`, lets through; `None` without one, which leaves the
/// machine's network. An object without `allowedHosts` lets nothing through.
pub fn allowed_hosts(policy: Option<&serde_json::Value>) -> Option<Vec<String>> {
    let policy = policy.filter(|policy| policy.is_object())?;
    let names = |key: &str| -> Vec<String> {
        policy[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_lowercase)
            .collect()
    };
    let denied = names("deniedHosts");
    let mut allowed = names("allowedHosts");
    allowed.retain(|host| !denied.contains(host));
    Some(allowed)
}

/// The hosts `factory` lets its checks, analysers and any worker without a policy of its own
/// reach.
pub fn factory_network(factory: &Factory) -> Option<Vec<String>> {
    allowed_hosts(factory.document.get("networkPolicy"))
}

/// The hosts each worker may reach besides its model's provider: its own `networkPolicy`, else
/// the factory's. A worker that has neither is not in it.
pub fn worker_networks(factory: &Factory) -> BTreeMap<String, Vec<String>> {
    factory
        .workers
        .iter()
        .filter_map(|(name, worker)| {
            let hosts = allowed_hosts(worker.frontmatter.get("networkPolicy"))
                .or_else(|| factory_network(factory))?;
            Some((name.clone(), hosts))
        })
        .collect()
}

fn serve(
    mut client: UnixStream,
    route: &Route,
    refused: &Mutex<BTreeSet<String>>,
) -> io::Result<()> {
    client.set_read_timeout(Some(ASK))?;
    let Some(head) = read_head(&mut client)? else {
        return Ok(());
    };
    client.set_read_timeout(None)?;
    let Some((host, port, tunnel)) = target(&head) else {
        return answer(
            &mut client,
            "400 Bad Request",
            "this is a proxy: ask it for a host",
        );
    };
    if !route.allowed.contains(&host) {
        if let Ok(mut refused) = refused.lock() {
            refused.insert(host.clone());
        }
        return answer(
            &mut client,
            "403 Forbidden",
            &format!("the factory's networkPolicy does not allow {host}"),
        );
    }
    if !tunnel {
        return answer(
            &mut client,
            "403 Forbidden",
            &format!("the factory lets {host} through over https only"),
        );
    }
    let server = match dial(&host, port, route.proxy.as_ref()) {
        Ok(server) => server,
        Err(error) => {
            return answer(
                &mut client,
                "502 Bad Gateway",
                &format!("cannot reach {host}: {error}"),
            );
        }
    };
    client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?;
    join(client, server)
}

fn answer(client: &mut UnixStream, status: &str, why: &str) -> io::Result<()> {
    // The reason is in the status line too: most clients show that and drop the body.
    let (code, phrase) = status.split_once(' ').unwrap_or((status, ""));
    client.write_all(
        format!(
            "HTTP/1.1 {code} {phrase}: {why}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{why}\n",
            why.len() + 1
        )
        .as_bytes(),
    )
}

/// Everything up to and with the empty line, read byte by byte so nothing after it is lost;
/// `None` when the client left first.
fn read_head(stream: &mut impl Read) -> io::Result<Option<String>> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= HEAD_BYTES {
            return Err(io::Error::other("the request head is too long"));
        }
        if stream.read(&mut byte)? == 0 {
            return Ok(None);
        }
        head.push(byte[0]);
    }
    Ok(Some(String::from_utf8_lossy(&head).into_owned()))
}

/// Host, port and whether a tunnel is asked for: `CONNECT host:port`, or `GET http://host/…`.
fn target(head: &str) -> Option<(String, u16, bool)> {
    let mut words = head.lines().next()?.split(' ');
    let (method, address) = (words.next()?, words.next()?);
    let tunnel = method == "CONNECT";
    let authority = if tunnel {
        address
    } else {
        address.split_once("://")?.1.split(['/', '?']).next()?
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (authority, if tunnel { 443 } else { 80 }),
    };
    let host = host
        .trim_start_matches('[')
        .trim_end_matches([']', '.'])
        .to_lowercase();
    (!host.is_empty()).then_some((host, port, tunnel))
}

fn dial(host: &str, port: u16, proxy: Option<&Proxy>) -> io::Result<TcpStream> {
    let Some(proxy) = proxy.filter(|proxy| !proxy.skips(host)) else {
        return connect(&resolve(&(host, port))?);
    };
    let mut server = connect(&resolve(&proxy.address)?)?;
    let name = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    server.write_all(
        format!(
            "CONNECT {name} HTTP/1.1\r\nHost: {name}\r\n{}\r\n",
            proxy.authorization.as_deref().unwrap_or_default()
        )
        .as_bytes(),
    )?;
    server.set_read_timeout(Some(DIAL))?;
    let head = read_head(&mut server)?.unwrap_or_default();
    server.set_read_timeout(None)?;
    let status = head.lines().next().unwrap_or("no answer").to_string();
    if status.split(' ').nth(1) == Some("200") {
        Ok(server)
    } else {
        Err(io::Error::other(format!(
            "this machine's proxy said `{status}`"
        )))
    }
}

fn resolve(address: &impl ToSocketAddrs) -> io::Result<Vec<SocketAddr>> {
    Ok(address.to_socket_addrs()?.collect())
}

/// IPv6 and IPv4 by turns, the kind the system put first in front.
fn in_turns(addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let first = addresses.first().is_some_and(SocketAddr::is_ipv6);
    let (one, other): (Vec<_>, Vec<_>) = addresses.into_iter().partition(|a| a.is_ipv6() == first);
    let (mut one, mut other) = (one.into_iter(), other.into_iter());
    let mut turns = Vec::new();
    loop {
        let pair = [one.next(), other.next()];
        if pair == [None, None] {
            return turns;
        }
        turns.extend(pair.into_iter().flatten());
    }
}

/// The first of the addresses to answer. They are tried beside each other, each a moment after
/// the one before: many a machine has an IPv6 address and no way out with it, and waiting for
/// one such address after the other takes longer than a client does.
fn connect(addresses: &[SocketAddr]) -> io::Result<TcpStream> {
    let (tell, told) = mpsc::channel();
    let mut left = in_turns(addresses.to_vec()).into_iter();
    let mut trying = 0;
    let mut last = io::Error::other("no address found");
    loop {
        if let Some(address) = left.next() {
            let tell = tell.clone();
            // One that answers after another did is closed as it is dropped.
            thread::spawn(move || tell.send(TcpStream::connect_timeout(&address, DIAL)));
            trying += 1;
        } else if trying == 0 {
            return Err(last);
        }
        let wait = if left.len() > 0 { HEAD_START } else { DIAL * 2 };
        match told.recv_timeout(wait) {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) => {
                last = error;
                trying -= 1;
            }
            Err(_) => {}
        }
    }
}

/// Passes bytes both ways until both sides are done.
fn join(client: UnixStream, server: TcpStream) -> io::Result<()> {
    let (mut from_client, mut to_server) = (client.try_clone()?, server.try_clone()?);
    let up = thread::spawn(move || {
        let _ = io::copy(&mut from_client, &mut to_server);
        let _ = to_server.shutdown(Shutdown::Write);
    });
    let (mut from_server, mut to_client) = (server, client);
    let _ = io::copy(&mut from_server, &mut to_client);
    let _ = to_client.shutdown(Shutdown::Write);
    let _ = up.join();
    Ok(())
}

/// Inside the confinement: starts the bridge to `socket`, points `command` at it and becomes
/// `command`. Returns only when that fails.
pub fn enter(socket: &Path, command: &[OsString]) -> io::Error {
    match prepare(socket, command) {
        Ok(mut command) => command.exec(),
        Err(error) => error,
    }
}

fn prepare(socket: &Path, command: &[OsString]) -> io::Result<Command> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| io::Error::other("no command given"))?;
    // Bound here and handed over open, so `command` never comes before its proxy.
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    Command::new(std::env::current_exe()?)
        .arg(BRIDGE)
        .arg(socket)
        .stdin(Stdio::from(OwnedFd::from(listener)))
        // `command`'s output would stay open for as long as the bridge holds it.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let mut next = Command::new(program);
    next.args(args);
    let proxy = format!("http://127.0.0.1:{port}");
    for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        next.env(name, &proxy);
    }
    for name in ["ALL_PROXY", "all_proxy"] {
        next.env_remove(name);
    }
    for name in ["NO_PROXY", "no_proxy"] {
        next.env(name, "localhost,127.0.0.1,::1");
    }
    // The JVM reads none of those. `JAVA_TOOL_OPTIONS` would reach every JVM and make each print
    // a line on stderr, which a product's own tests read.
    let jvm = format!(
        "-Dhttps.proxyHost=127.0.0.1 -Dhttps.proxyPort={port} -Dhttp.proxyHost=127.0.0.1 -Dhttp.proxyPort={port} -Dhttp.nonProxyHosts=localhost|127.*|[::1]"
    );
    for name in ["GRADLE_OPTS", "MAVEN_OPTS"] {
        let mut options = std::env::var_os(name).unwrap_or_default();
        if !options.is_empty() {
            options.push(" ");
        }
        options.push(&jvm);
        next.env(name, options);
    }
    Ok(next)
}

/// Inside the confinement: takes each connection on stdin, an open listener, to `socket`.
pub fn bridge(socket: &Path) -> io::Result<()> {
    let listener = TcpListener::from(io::stdin().as_fd().try_clone_to_owned()?);
    for client in listener.incoming() {
        let Ok(client) = client else { continue };
        let socket = socket.to_path_buf();
        thread::spawn(move || {
            if let Ok(driver) = UnixStream::connect(socket) {
                let _ = join(driver, client);
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that says who called it: it echoes what it reads after its name.
    fn server(name: &'static str) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for client in listener.incoming() {
                let mut client = client.unwrap();
                let mut text = String::new();
                client.read_to_string(&mut text).unwrap();
                client
                    .write_all(format!("{name} got {text}").as_bytes())
                    .unwrap();
            }
        });
        port
    }

    fn hosts(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn vars(list: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        list.iter().map(|(n, v)| (n.into(), v.into())).collect()
    }

    /// What the way out answers to `request`, with `after` sent once it has answered.
    fn ask(egress: &Egress, request: &str, after: &str) -> String {
        let mut stream = UnixStream::connect(egress.socket()).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = read_head(&mut stream).unwrap().unwrap();
        let _ = stream.write_all(after.as_bytes());
        let _ = stream.shutdown(Shutdown::Write);
        let _ = stream.read_to_string(&mut answer);
        answer
    }

    /// A machine whose IPv6 leads nowhere: those addresses come first and never answer.
    #[test]
    fn addresses_that_never_answer_hold_nothing_up() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let alive = server.local_addr().unwrap();
        // Set aside for documentation, so nothing is there.
        let dead = |last: u8| SocketAddr::from(([192, 0, 2, last], 443));
        let since = std::time::Instant::now();
        let stream = connect(&[dead(1), dead(2), dead(3), dead(4), alive][..]).unwrap();
        assert_eq!(stream.peer_addr().unwrap(), alive);
        assert!(since.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn when_no_address_answers_the_reason_is_told() {
        let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
        let refused = connect(&[gone.unwrap()][..]).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::ConnectionRefused);
        assert!(connect(&[]).is_err());
    }

    #[test]
    fn the_kinds_of_address_take_turns() {
        let of = |text: &str| text.parse::<SocketAddr>().unwrap();
        let (a6, b6, c6) = (of("[::1]:1"), of("[::2]:1"), of("[::3]:1"));
        let (a4, b4) = (of("127.0.0.1:1"), of("127.0.0.2:1"));
        assert_eq!(in_turns(vec![a6, b6, c6, a4, b4]), [a6, a4, b6, b4, c6]);
        assert_eq!(in_turns(vec![a4, a6]), [a4, a6]);
    }

    #[test]
    fn a_host_on_the_list_is_reached_and_any_other_is_refused_and_named() {
        let port = server("registry");
        let egress = Egress::open(hosts(&["localhost"]), &[]).unwrap();
        let reached = ask(
            &egress,
            &format!("CONNECT LocalHost:{port} HTTP/1.1\r\nHost: x\r\n\r\n"),
            "hello",
        );
        assert!(reached.starts_with("HTTP/1.1 200 "), "{reached}");
        assert!(reached.ends_with("registry got hello"), "{reached}");
        assert!(egress.refused().is_empty());

        // By another name of the same machine too: the list holds names.
        for (request, host) in [
            (
                format!("CONNECT 127.0.0.1:{port} HTTP/1.1\r\n\r\n"),
                "127.0.0.1",
            ),
            (
                "CONNECT evil.example:443 HTTP/1.1\r\n\r\n".into(),
                "evil.example",
            ),
            (
                "GET http://plain.example/x HTTP/1.1\r\n\r\n".into(),
                "plain.example",
            ),
        ] {
            let refused = ask(&egress, &request, "hello");
            assert!(refused.starts_with("HTTP/1.1 403 "), "{refused}");
            assert!(refused.contains(&format!("does not allow {host}")));
            assert!(!refused.contains("got"), "{refused}");
        }
        assert_eq!(
            egress.refused(),
            ["127.0.0.1", "evil.example", "plain.example"]
        );
    }

    #[test]
    fn nothing_listens_once_it_is_dropped() {
        let egress = Egress::open(Vec::new(), &[]).unwrap();
        let (socket, dir) = (egress.socket(), egress.dir().to_path_buf());
        assert!(UnixStream::connect(&socket).is_ok());
        drop(egress);
        assert!(UnixStream::connect(&socket).is_err());
        assert!(!dir.exists());
    }

    #[test]
    fn the_drivers_own_proxy_is_used_except_for_the_hosts_it_skips() {
        // Stands in for a proxy: answers 200 and names the host it was asked for.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for client in listener.incoming() {
                let mut client = client.unwrap();
                let head = read_head(&mut client).unwrap().unwrap();
                client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
                client.write_all(head.as_bytes()).unwrap();
            }
        });
        let direct = server("direct");
        let vars = vars(&[
            (
                "HTTPS_PROXY",
                &format!("http://ann:p%40ss@127.0.0.1:{port}"),
            ),
            ("NO_PROXY", "localhost, *.inner.example"),
        ]);
        let egress = Egress::open(hosts(&["repo.example", "localhost"]), &vars).unwrap();
        let through = ask(&egress, "CONNECT repo.example:443 HTTP/1.1\r\n\r\n", "");
        assert!(through.contains("CONNECT repo.example:443 "), "{through}");
        assert!(through.contains("Proxy-Authorization: Basic YW5uOnBAc3M=\r\n"));
        let around = ask(
            &egress,
            &format!("CONNECT localhost:{direct} HTTP/1.1\r\n\r\n"),
            "hi",
        );
        assert!(around.ends_with("direct got hi"), "{around}");
        let proxy = Proxy::of(&vars).unwrap();
        assert!(proxy.skips("a.inner.example"));
        assert!(!proxy.skips("notinner.example"));
        assert!(!proxy.skips("repo.example"));
    }

    #[test]
    fn a_policy_says_what_the_open_factory_spec_says_it_does() {
        let policy = |text: &str| allowed_hosts(serde_json::from_str(text).ok().as_ref());
        assert_eq!(allowed_hosts(None), None);
        assert_eq!(policy("null"), None);
        assert_eq!(policy("{}"), Some(Vec::new()));
        assert_eq!(policy(r#"{"deniedHosts":["a.example"]}"#), Some(Vec::new()));
        assert_eq!(
            policy(r#"{"allowedHosts":["A.example","b.example"],"deniedHosts":["b.example"]}"#),
            Some(hosts(&["a.example"]))
        );
    }

    #[test]
    fn base64_as_the_standard_writes_it() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
    }
}
