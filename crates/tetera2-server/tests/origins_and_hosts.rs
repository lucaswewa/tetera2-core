//! Which web pages may use the server (CORS: the desktop app's and the server's own), and which
//! `Host` it answers to (against DNS rebinding).

mod common;

use common::{Answer, Folder, Server, request, token};

const DESKTOP: &str = "http://tauri.localhost";
const API_VERSION: &str = "\"0.1.0\"";

/// A preflight from `origin` for a `GET` with the token.
fn preflight(port: u16, origin: &str) -> Answer {
    request(
        port,
        "OPTIONS",
        "/system/api_version",
        &[
            ("Origin", origin),
            ("Access-Control-Request-Method", "GET"),
            ("Access-Control-Request-Headers", "authorization"),
        ],
    )
}

#[test]
fn managed_the_desktop_page_and_the_servers_own_may_use_it() {
    let local = Folder::new("origins-allowed");
    let server = Server::start(&["--managed"], &local.0);
    let ready = server.ready(&local.0);
    let bearer = format!("Bearer {}", token(&ready.token));
    let port = ready.port;
    let own = format!("http://127.0.0.1:{port}");

    for origin in [DESKTOP, own.as_str()] {
        let answer = preflight(port, origin);
        assert_eq!(answer.status, "HTTP/1.1 200 OK", "{origin}: {answer:?}");
        assert_eq!(answer.header("access-control-allow-origin"), Some(origin));
        assert_eq!(
            answer.header("access-control-allow-headers"),
            Some("authorization")
        );

        let answer = request(
            port,
            "GET",
            "/system/api_version",
            &[("Origin", origin), ("Authorization", &bearer)],
        );
        assert_eq!(answer.status, "HTTP/1.1 200 OK", "{origin}: {answer:?}");
        assert_eq!(answer.header("access-control-allow-origin"), Some(origin));
        assert_eq!(
            answer.header("access-control-allow-credentials"),
            Some("true")
        );
        assert_eq!(answer.body, API_VERSION);
    }

    // A program, rather than a page, sends no `Origin`.
    let answer = request(
        port,
        "GET",
        "/system/api_version",
        &[("Authorization", &bearer)],
    );
    assert_eq!(answer.status, "HTTP/1.1 200 OK", "{answer:?}");
    assert_eq!(answer.header("access-control-allow-origin"), None);
}

#[test]
fn managed_other_pages_may_not() {
    let local = Folder::new("origins-refused");
    let server = Server::start(&["--managed"], &local.0);
    let ready = server.ready(&local.0);
    let bearer = format!("Bearer {}", token(&ready.token));
    let port = ready.port;

    for origin in [
        "http://example.com",
        "https://tauri.localhost",
        "http://tauri.localhost:8080",
        "http://127.0.0.1:1",
        "null",
    ] {
        let answer = preflight(port, origin);
        assert_eq!(
            answer.status, "HTTP/1.1 400 Bad Request",
            "{origin}: {answer:?}"
        );
        assert_eq!(
            answer.header("access-control-allow-origin"),
            None,
            "{origin}"
        );

        // Not even sent: a page's form could otherwise invoke an action without a preflight.
        let answer = request(
            port,
            "GET",
            "/system/api_version",
            &[("Origin", origin), ("Authorization", &bearer)],
        );
        assert_eq!(
            answer.status, "HTTP/1.1 403 Forbidden",
            "{origin}: {answer:?}"
        );
        assert_eq!(
            answer.header("access-control-allow-origin"),
            None,
            "{origin}"
        );
        assert!(!answer.body.contains(API_VERSION), "{origin}: {answer:?}");
    }
}

#[test]
fn managed_only_loopbacks_names_are_answered() {
    let local = Folder::new("hosts-managed");
    let server = Server::start(&["--managed"], &local.0);
    let ready = server.ready(&local.0);
    let bearer = format!("Bearer {}", token(&ready.token));
    let port = ready.port;

    for host in ["localhost", "127.0.0.1", "[::1]"] {
        let host = format!("{host}:{port}");
        let answer = request(
            port,
            "GET",
            "/system/api_version",
            &[("Host", &host), ("Authorization", &bearer)],
        );
        assert_eq!(answer.status, "HTTP/1.1 200 OK", "{host}: {answer:?}");
    }

    // A page whose name now resolves to this computer names itself, and is refused before
    // anything else, even what is public.
    for host in [
        "rebound.example".to_owned(),
        format!("rebound.example:{port}"),
        format!("tauri.localhost:{port}"),
    ] {
        for path in ["/system/api_version", "/.well-known/wot", "/openapi.json"] {
            let answer = request(
                port,
                "GET",
                path,
                &[("Host", &host), ("Authorization", &bearer)],
            );
            assert_eq!(
                answer.status, "HTTP/1.1 421 Misdirected Request",
                "{host}{path}: {answer:?}"
            );
        }
    }
}

#[test]
fn listening_the_names_allowed_are_answered_and_no_other() {
    let local = Folder::new("hosts-listen");
    let web = local.0.join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
    let server = Server::start(
        &[
            "--listen",
            "127.0.0.1:0",
            "--allow-host",
            "lab-pc.local",
            "--web-root",
            web.to_str().unwrap(),
        ],
        &local.0,
    );
    let port = server.listening();

    for host in [format!("lab-pc.local:{port}"), format!("localhost:{port}")] {
        let answer = request(port, "GET", "/system/api_version", &[("Host", &host)]);
        assert_eq!(answer.status, "HTTP/1.1 200 OK", "{host}: {answer:?}");
        assert_eq!(answer.body, API_VERSION);
        let page = request(port, "GET", "/", &[("Host", &host)]);
        assert_eq!(page.body, "<!doctype html>", "{host}: {page:?}");
    }
    for host in [format!("other.local:{port}"), "rebound.example".to_owned()] {
        for path in ["/system/api_version", "/"] {
            let answer = request(port, "GET", path, &[("Host", &host)]);
            assert_eq!(
                answer.status, "HTTP/1.1 421 Misdirected Request",
                "{host}{path}: {answer:?}"
            );
            assert!(!answer.body.contains("<!doctype html>"), "{host}{path}");
        }
    }

    // The desktop page may use a server started by hand, as TETERA2_CORE_URL names one.
    let answer = request(port, "GET", "/system/api_version", &[("Origin", DESKTOP)]);
    assert_eq!(answer.header("access-control-allow-origin"), Some(DESKTOP));
    let answer = request(
        port,
        "GET",
        "/system/api_version",
        &[("Origin", "http://example.com")],
    );
    assert_eq!(answer.status, "HTTP/1.1 403 Forbidden", "{answer:?}");
}

#[test]
fn a_name_that_isnt_a_host_is_a_wrong_command_line() {
    let local = Folder::new("hosts-wrong");
    let mut server = Server::start(
        &[
            "--listen",
            "127.0.0.1:0",
            "--allow-host",
            "http://lab-pc.local",
        ],
        &local.0,
    );
    let status = server.exited(common::READY_WITHIN).expect("it exits");
    assert_eq!(status.code(), Some(2));
    assert!(server.no_more_lines(), "it serves nothing");
}
