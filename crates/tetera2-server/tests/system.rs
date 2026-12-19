//! The `system` Thing, and the token in front of it: tetera2's version check (tetera2's ADR-0004).

mod common;

use common::{Folder, STOPPED_WITHIN, Server, request, token};

/// The API's version, as `GET /system/api_version` answers it: a JSON string.
const API_VERSION: &str = "\"0.1.0\"";

#[test]
fn managed_the_api_version_needs_the_token() {
    let local = Folder::new("system-token");
    let mut server = Server::start(&["--managed"], &local.0);
    let ready = server.ready(&local.0);
    let secret = token(&ready.token);
    let api_version = |authorization: Option<&str>| {
        let headers: Vec<(&str, &str)> = authorization
            .map(|value| ("Authorization", value))
            .into_iter()
            .collect();
        request(ready.port, "GET", "/system/api_version", &headers)
    };

    let refused = api_version(None);
    assert_eq!(refused.status, "HTTP/1.1 401 Unauthorized", "{refused:?}");
    assert!(
        refused
            .header("www-authenticate")
            .is_some_and(|challenge| challenge.starts_with("Bearer")),
        "{refused:?}"
    );
    let wrong = "0".repeat(64);
    for authorization in [
        format!("Bearer {wrong}"),
        format!("Bearer {}", &secret[..63]),
        format!("Basic {secret}"),
        secret.clone(),
    ] {
        let refused = api_version(Some(&authorization));
        assert_eq!(
            refused.status, "HTTP/1.1 401 Unauthorized",
            "{authorization}"
        );
    }

    let answered = api_version(Some(&format!("Bearer {secret}")));
    assert_eq!(answered.status, "HTTP/1.1 200 OK", "{answered:?}");
    assert_eq!(answered.header("content-type"), Some("application/json"));
    assert_eq!(answered.body, API_VERSION);

    server.close_stdin();
    assert_eq!(
        server.exited(STOPPED_WITHIN).and_then(|s| s.code()),
        Some(0)
    );
}

#[test]
fn the_description_is_public_and_says_what_to_send() {
    let local = Folder::new("system-td");
    let server = Server::start(&["--managed"], &local.0);
    let ready = server.ready(&local.0);
    let td = request(ready.port, "GET", "/system/", &[]);
    assert_eq!(td.status, "HTTP/1.1 200 OK", "{td:?}");
    let td: serde_json::Value = serde_json::from_str(&td.body).unwrap();
    assert_eq!(td["title"], "System", "{td}");
    assert_eq!(td["securityDefinitions"]["bearer_sc"]["scheme"], "bearer");
    assert_eq!(td["securityDefinitions"]["bearer_sc"]["in"], "header");
    let api_version = &td["properties"]["api_version"];
    assert_eq!(api_version["type"], "string", "{td}");
    assert_eq!(api_version["readOnly"], true, "{td}");
}

#[test]
fn on_the_network_no_token_is_asked_for_yet() {
    let local = Folder::new("system-listen");
    let server = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
    let port = server.listening();
    let answered = request(port, "GET", "/system/api_version", &[]);
    assert_eq!(answered.status, "HTTP/1.1 200 OK", "{answered:?}");
    assert_eq!(answered.body, API_VERSION);
}
