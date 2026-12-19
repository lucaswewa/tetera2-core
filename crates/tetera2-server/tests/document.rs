//! The `document` Thing as a client meets it over HTTP: a command sent twice with one key is
//! applied once, managed or on the network.

mod common;

use std::time::{Duration, Instant};

use common::{Folder, Server, request, send, token};
use serde_json::{Value, json};
use tetera2_document::IDENTITY;

/// How long a command's invocation may take to end.
const ENDED_WITHIN: Duration = Duration::from_secs(10);

/// Sends the command `name` with `input` and `headers`, and waits for its invocation to end.
fn command(port: u16, headers: &[(&str, &str)], name: &str, input: &Value) -> Value {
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
fn add(key: &str) -> Value {
    json!({
        "key": key,
        "base": 0,
        "kind": "marker",
        "transform": IDENTITY,
        "material": {"color": [1, 0.5, 0], "opacity": 1},
    })
}

#[test]
fn managed_a_command_sent_twice_with_one_key_is_applied_once() {
    let local = Folder::new("document-managed");
    let server = Server::start(&["--managed"], &local.0);
    let ready = server.ready(&local.0);
    let bearer = format!("Bearer {}", token(&ready.token));
    let session = [("Authorization", bearer.as_str())];

    let first = command(ready.port, &session, "add_entity", &add("k1"));
    assert_eq!(first["status"], "completed", "{first:#}");
    assert_eq!(first["output"], json!({"version": 1, "id": 1}));
    let again = command(ready.port, &session, "add_entity", &add("k1"));
    assert_eq!(again["output"], first["output"], "the same acknowledgement");
    let next = command(ready.port, &session, "add_entity", &add("k2"));
    assert_eq!(
        next["output"],
        json!({"version": 2, "id": 2}),
        "one change before it"
    );

    let body = serde_json::to_vec(&add("k3")).unwrap();
    let json = [("Content-Type", "application/json")];
    let refused = send(ready.port, "POST", "/document/add_entity", &json, &body);
    assert_eq!(refused.status, "HTTP/1.1 401 Unauthorized", "no token");
}

#[test]
fn on_the_network_every_client_is_the_anonymous_session() {
    let local = Folder::new("document-listen");
    let server = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
    let port = server.listening();
    let first = command(port, &[], "add_entity", &add("k1"));
    assert_eq!(first["output"], json!({"version": 1, "id": 1}), "{first:#}");
    // Each request comes on a connection of its own: one session all the same, whose key it is.
    let again = command(port, &[], "add_entity", &add("k1"));
    assert_eq!(again["output"], first["output"]);
}
