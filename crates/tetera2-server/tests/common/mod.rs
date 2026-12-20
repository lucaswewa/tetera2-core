//! What the server's tests share: the binary started as a test needs it, and its own folder.

#![allow(dead_code, reason = "each test file uses some of these")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tetera2_document::IDENTITY;
use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::HandshakeError;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

/// How long the shell waits for the ready line, and the tests for any first line.
pub const READY_WITHIN: Duration = Duration::from_secs(30);

/// How long the shell waits after closing stdin before it kills the server.
pub const STOPPED_WITHIN: Duration = Duration::from_secs(5);

/// A folder of the test's own, removed when this is dropped.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(test: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("tetera2-server-test-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The server, started with `args`, killed if a test ends before it stops.
pub struct Server {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
}

impl Server {
    /// Starts the server with `args`, its `%LOCALAPPDATA%` in `local`.
    pub fn start(args: &[&str], local: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tetera2-server"))
            .args(args)
            .env("LOCALAPPDATA", local)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("the server starts");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
        }
    }

    /// The next line on the server's stdout, waiting for it up to `within`.
    pub fn line(&self, within: Duration) -> String {
        self.lines
            .recv_timeout(within)
            .unwrap_or_else(|e| panic!("no line on stdout within {within:?}: {e}"))
    }

    /// Whether the server writes nothing more on stdout before it ends.
    pub fn no_more_lines(&self) -> bool {
        self.lines.try_recv().is_err()
    }

    /// Closes the server's stdin, as the desktop app does to stop it.
    pub fn close_stdin(&mut self) {
        drop(self.stdin.take());
    }

    /// Waits up to `within` for the server to exit.
    pub fn exited(&mut self, within: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The ready line's fields, checked as tetera2's shell checks them.
pub struct Ready {
    pub port: u16,
    pub token: PathBuf,
}

impl Server {
    /// Reads and checks the ready line of a managed server, whose `%LOCALAPPDATA%` is `local`.
    pub fn ready(&self, local: &Path) -> Ready {
        let line = self.line(READY_WITHIN);
        let ready: serde_json::Value =
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_eq!(ready["ready"], true, "{line}");
        assert_eq!(ready["version"], env!("CARGO_PKG_VERSION"), "{line}");
        assert_eq!(ready["pid"], self.child.id(), "{line}");
        let port = ready["port"].as_u64().expect("a port") as u16;
        assert_ne!(port, 0, "{line}");
        let token = PathBuf::from(ready["token"].as_str().expect("a token's path"));
        assert!(token.is_absolute(), "{line}");
        assert_eq!(
            token.parent(),
            Some(local.join("tetera2").join("tokens").as_path()),
            "{line}"
        );
        Ready { port, token }
    }

    /// Reads the line of a server started with `--listen 127.0.0.1:0`: its port.
    pub fn listening(&self) -> u16 {
        let line = self.line(READY_WITHIN);
        let prefix = format!(
            "tetera2-server {} serving on http://127.0.0.1:",
            env!("CARGO_PKG_VERSION")
        );
        line.strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix('/'))
            .and_then(|port| port.parse().ok())
            .unwrap_or_else(|| panic!("{line}"))
    }
}

/// The token in `path`: 32 bytes of hex.
pub fn token(path: &Path) -> String {
    let token = std::fs::read_to_string(path).expect("the token is readable");
    assert_eq!(token.len(), 64, "{token}");
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()), "{token}");
    token
}

/// An HTTP response.
#[derive(Debug)]
pub struct Answer {
    /// Its status line, such as `HTTP/1.1 200 OK`.
    pub status: String,
    /// Its headers, names in lower case.
    pub headers: Vec<(String, String)>,
    /// Its body, as text: bytes that aren't UTF-8 are replaced.
    pub body: String,
    /// Its body, as it came.
    pub bytes: Vec<u8>,
}

impl Answer {
    /// The value of the header `name`, in lower case, if there is one.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// `method path` on `127.0.0.1:port` over HTTP/1.1, with `headers`, and `Host: 127.0.0.1:port`
/// unless they name another.
pub fn request(port: u16, method: &str, path: &str, headers: &[(&str, &str)]) -> Answer {
    send(port, method, path, headers, b"")
}

/// [`request`], with `body`.
pub fn send(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Answer {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("the port answers");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut head = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("host"))
    {
        head.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if method == "POST" || !body.is_empty() {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(response.len());
    let head = String::from_utf8_lossy(&response[..split]).into_owned();
    let received = response.get(split + 4..).unwrap_or_default();
    let mut lines = head.lines();
    let status = lines.next().unwrap_or_default().to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let chunked = headers
        .iter()
        .any(|(n, v)| n == "transfer-encoding" && v.eq_ignore_ascii_case("chunked"));
    let bytes = if chunked {
        dechunked(received)
    } else {
        received.to_owned()
    };
    Answer {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
        bytes,
    }
}

/// A chunked body's chunks, joined.
fn dechunked(mut body: &[u8]) -> Vec<u8> {
    let mut joined = Vec::new();
    while let Some(end) = body.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&body[..end]).expect("a chunk's size");
        let size = usize::from_str_radix(size.trim(), 16).expect("a chunk's size");
        if size == 0 {
            break;
        }
        let rest = &body[end + 2..];
        joined.extend_from_slice(&rest[..size]);
        body = &rest[size + 2..];
    }
    joined
}

/// `GET path` on `127.0.0.1:port`, over HTTP/1.1: the response's status line.
pub fn get(port: u16, path: &str) -> String {
    request(port, "GET", path, &[]).status
}

/// How long a command's invocation may take to end.
pub const ENDED_WITHIN: Duration = Duration::from_secs(10);

/// Sends the `document` Thing's command `name` with `input` and `headers`, and waits for its
/// invocation to end.
pub fn command(port: u16, headers: &[(&str, &str)], name: &str, input: &Value) -> Value {
    let mut sent = headers.to_vec();
    sent.push(("Content-Type", "application/json"));
    let body = serde_json::to_vec(input).unwrap();
    let posted = send(port, "POST", &format!("/document/{name}"), &sent, &body);
    assert_eq!(posted.status, "HTTP/1.1 201 Created", "{posted:?}");
    let invocation: Value = serde_json::from_str(&posted.body).unwrap();
    let path = format!("/action_invocations/{}", invocation["id"].as_str().unwrap());
    let deadline = Instant::now() + ENDED_WITHIN;
    loop {
        let answer = request(port, "GET", &path, headers);
        let invocation: Value =
            serde_json::from_str(&answer.body).unwrap_or_else(|e| panic!("{e}: {answer:?}"));
        match invocation["status"].as_str() {
            Some("pending" | "running") if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => return invocation,
        }
    }
}

/// `add_entity`'s input, for the command `key`.
pub fn add(key: &str) -> Value {
    json!({
        "key": key,
        "base": 0,
        "kind": "marker",
        "transform": IDENTITY,
        "material": {"color": [1, 0.5, 0], "opacity": 1},
    })
}

/// How long a test waits for a WebSocket's message before it fails.
pub const READ_WITHIN: Duration = Duration::from_secs(10);

/// A WebSocket on `path` of the server on `port`, with `headers` in the upgrade request: or the
/// status it's refused with. It takes messages of up to 256 MiB.
pub fn connect(
    port: u16,
    path: &str,
    headers: &[(&'static str, &str)],
) -> Result<WebSocket<TcpStream>, u16> {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(READ_WITHIN)).unwrap();
    let url = format!("ws://127.0.0.1:{port}{path}");
    let mut upgrade = url.into_client_request().unwrap();
    for (name, value) in headers {
        upgrade.headers_mut().insert(*name, value.parse().unwrap());
    }
    let config = WebSocketConfig::default()
        .max_message_size(Some(256 << 20))
        .max_frame_size(Some(256 << 20));
    match tungstenite::client::client_with_config(upgrade, stream, Some(config)) {
        Ok((socket, _)) => Ok(socket),
        Err(HandshakeError::Failure(tungstenite::Error::Http(refused))) => {
            Err(refused.status().as_u16())
        }
        Err(e) => panic!("{e}"),
    }
}

/// How the server closes `socket`: its close frame's code, or none if the connection just ends.
pub fn closed(socket: &mut WebSocket<TcpStream>) -> Option<u16> {
    match socket.read() {
        Ok(Message::Close(frame)) => frame.map(|frame| frame.code.into()),
        Err(tungstenite::Error::Io(_) | tungstenite::Error::ConnectionClosed) => None,
        other => panic!("{other:?}"),
    }
}
