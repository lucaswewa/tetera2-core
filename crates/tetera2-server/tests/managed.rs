//! The managed mode, as tetera2's desktop app sees it (tetera2's ADR-0004): the ready line, the
//! port answering, the token, and stopping when stdin closes. A sidecar whose data root another
//! core has writes no ready line.

mod common;

use std::path::Path;

use common::{Folder, READY_WITHIN, STOPPED_WITHIN, Server, get, token};

#[test]
fn the_sidecar_is_ready_answers_and_stops_when_stdin_closes() {
    let local = Folder::new("sidecar");
    let mut server = Server::start(&["--managed"], &local.0);
    let ready = server.ready(&local.0);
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
    // Each with its own data root: a journal is one core's at a time.
    let (a, b) = (local.0.join("a"), local.0.join("b"));
    let mut first = Server::start(&["--managed", "--data-root", a.to_str().unwrap()], &local.0);
    let mut second = Server::start(&["--managed", "--data-root", b.to_str().unwrap()], &local.0);
    let (a, b) = (first.ready(&local.0), second.ready(&local.0));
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
fn a_second_sidecar_on_the_data_root_exits_without_a_ready_line() {
    let local = Folder::new("second-sidecar");
    let mut first = Server::start(&["--managed"], &local.0);
    let ready = first.ready(&local.0);
    let mut second = Server::start(&["--managed"], &local.0);
    let status = second.exited(READY_WITHIN).expect("it exits");
    assert_eq!(status.code(), Some(1));
    assert!(second.no_more_lines(), "no ready line");
    let tokens: Vec<_> = std::fs::read_dir(ready.token.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(
        tokens,
        std::slice::from_ref(&ready.token),
        "the first's token alone"
    );

    // The first serves on.
    assert_eq!(get(ready.port, "/.well-known/wot"), "HTTP/1.1 200 OK");
    first.close_stdin();
    assert_eq!(first.exited(STOPPED_WITHIN).and_then(|s| s.code()), Some(0));
}

#[test]
fn without_somewhere_for_the_token_it_fails() {
    let mut server = Server::start(&["--managed"], Path::new(""));
    let status = server.exited(READY_WITHIN).expect("it exits");
    assert_eq!(status.code(), Some(1));
    assert!(server.no_more_lines(), "no ready line");
}
