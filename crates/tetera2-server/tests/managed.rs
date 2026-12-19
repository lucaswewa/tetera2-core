//! The managed mode, as tetera2's desktop app sees it (tetera2's ADR-0004): the ready line, the
//! port answering, the token, and stopping when stdin closes.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{Folder, Server, get};

/// How long the shell waits for the ready line.
const READY_WITHIN: Duration = Duration::from_secs(30);

/// How long the shell waits after closing stdin before it kills the server.
const STOPPED_WITHIN: Duration = Duration::from_secs(5);

/// The ready line's fields, checked as tetera2's shell checks them.
struct Ready {
    port: u16,
    token: PathBuf,
}

/// Reads and checks the ready line of `server`, whose `%LOCALAPPDATA%` is `local`.
fn ready(server: &Server, local: &Path) -> Ready {
    let line = server.line(READY_WITHIN);
    let ready: serde_json::Value =
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
    assert_eq!(ready["ready"], true, "{line}");
    assert_eq!(ready["version"], env!("CARGO_PKG_VERSION"), "{line}");
    assert_eq!(ready["pid"], server.child.id(), "{line}");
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

/// The token in `path`: 32 bytes of hex.
fn token(path: &Path) -> String {
    let token = std::fs::read_to_string(path).expect("the token is readable");
    assert_eq!(token.len(), 64, "{token}");
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()), "{token}");
    token
}

#[test]
fn the_sidecar_is_ready_answers_and_stops_when_stdin_closes() {
    let local = Folder::new("sidecar");
    let mut server = Server::start(&["--managed"], &local.0);
    let ready = ready(&server, &local.0);
    token(&ready.token);
    assert_eq!(get(ready.port, "/.well-known/wot"), "HTTP/1.1 200 OK");

    server.close_stdin();
    let status = server
        .exited(STOPPED_WITHIN)
        .expect("stopped within 5 seconds of stdin closing");
    assert_eq!(status.code(), Some(0));
    assert!(server.no_more_lines(), "stdout holds the ready line alone");
    assert!(!ready.token.exists(), "the token is removed");
}

#[test]
fn two_sidecars_have_their_own_ports_and_tokens() {
    let local = Folder::new("two");
    let mut first = Server::start(&["--managed"], &local.0);
    let mut second = Server::start(&["--managed"], &local.0);
    let (a, b) = (ready(&first, &local.0), ready(&second, &local.0));
    assert_ne!(a.port, b.port);
    assert_ne!(a.token, b.token);
    assert_ne!(token(&a.token), token(&b.token));

    first.close_stdin();
    assert_eq!(first.exited(STOPPED_WITHIN).and_then(|s| s.code()), Some(0));
    // The second still serves, with its token.
    assert_eq!(get(b.port, "/.well-known/wot"), "HTTP/1.1 200 OK");
    token(&b.token);
    second.close_stdin();
    assert_eq!(
        second.exited(STOPPED_WITHIN).and_then(|s| s.code()),
        Some(0)
    );
}

#[test]
fn without_somewhere_for_the_token_it_fails() {
    let mut server = Server::start(&["--managed"], Path::new(""));
    let status = server.exited(READY_WITHIN).expect("it exits");
    assert_eq!(status.code(), Some(1));
    assert!(server.no_more_lines(), "no ready line");
}
