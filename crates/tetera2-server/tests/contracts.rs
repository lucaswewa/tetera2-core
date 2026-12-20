//! The contracts the server prints (`--print-openapi`, `--print-thing-descriptions`) are what a
//! managed server serves.

mod common;

use std::process::Command;

use common::{Folder, Server, request};
use serde_json::Value;

/// What the server prints with `flag`, as JSON.
fn printed(flag: &str) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_tetera2-server"))
        .arg(flag)
        .output()
        .expect("the server starts");
    assert!(output.status.success(), "{flag}: {output:?}");
    let json = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(
        json.ends_with("}\n"),
        "{flag}: one document, with a final newline"
    );
    serde_json::from_str(&json).unwrap_or_else(|e| panic!("{flag}: {e}"))
}

/// A served document, as JSON.
fn served(port: u16, path: &str, headers: &[(&str, &str)]) -> Value {
    let answer = request(port, "GET", path, headers);
    assert_eq!(answer.status, "HTTP/1.1 200 OK", "{path}: {answer:?}");
    serde_json::from_str(&answer.body).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn the_printed_contracts_are_what_the_managed_server_serves() {
    let openapi = printed("--print-openapi");
    let mut descriptions = printed("--print-thing-descriptions");

    let local = Folder::new("contracts");
    let server = Server::start(&["--managed"], &local.0);
    let ready = server.ready(&local.0);
    assert_eq!(served(ready.port, "/openapi.json", &[]), openapi);

    // Asked for at the contract's base, the served descriptions differ only in their `id`s: a
    // running server's are its computer's.
    let mut at_base = served(
        ready.port,
        "/thing_descriptions/",
        &[("Host", "localhost:5000")],
    );
    let things: Vec<String> = descriptions.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        things,
        ["content", "document", "jobs", "subscription", "system"]
    );
    for thing in &things {
        for all in [&mut descriptions, &mut at_base] {
            all[thing].as_object_mut().unwrap().remove("id");
        }
    }
    assert_eq!(at_base, descriptions);
}

#[test]
fn printing_needs_no_token_folder() {
    let output = Command::new(env!("CARGO_BIN_EXE_tetera2-server"))
        .arg("--print-openapi")
        .env("LOCALAPPDATA", "")
        .output()
        .expect("the server starts");
    assert!(output.status.success(), "{output:?}");
}
