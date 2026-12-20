//! The document's journal, in the data root: what the server acknowledged survives its being
//! killed, and a journal it can't replay, or that another server has open, stops its start.

mod common;

use std::fs;
use std::path::PathBuf;

use common::{Folder, READY_WITHIN, Server, add, command, connect, request};
use serde_json::{Value, json};
use tungstenite::Message;

/// The journal of the server whose `%LOCALAPPDATA%` is `local`, in the default data root.
fn journal(local: &Folder) -> PathBuf {
    local.0.join("tetera2").join("data").join("journal.jsonl")
}

#[test]
fn what_a_killed_server_acknowledged_is_there_when_its_started_again() {
    let local = Folder::new("journal-killed");
    let server = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
    let port = server.listening();
    let first = command(port, &[], "add_entity", &add("k1"));
    assert_eq!(first["output"], json!({"version": 1, "id": 1}), "{first:#}");
    command(port, &[], "add_entity", &add("k2"));
    let moved = json!({
        "key": "k3",
        "base": 2,
        "id": 1,
        "transform": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 2.5, 0, 0, 1],
    });
    let third = command(port, &[], "set_transform", &moved);
    assert_eq!(third["output"], json!({"version": 3}), "{third:#}");
    // Killed, as by the Task Manager: nothing of it runs to stop it.
    drop(server);

    let server = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
    let port = server.listening();
    let again = command(port, &[], "add_entity", &add("k1"));
    assert_eq!(again["output"], first["output"], "answered as it was");
    let next = command(port, &[], "add_entity", &add("k4"));
    assert_eq!(next["output"], json!({"version": 4, "id": 3}), "{next:#}");
    let lines = fs::read_to_string(journal(&local)).unwrap();
    assert_eq!(lines.lines().count(), 4);
}

#[test]
fn a_job_running_when_the_server_stopped_fails_as_it_starts_again() {
    let local = Folder::new("journal-job");
    let path = journal(&local);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // As a server left it, stopped as the command `import` ran its job.
    let start = json!({"version": 1, "session": "anonymous", "command": "import", "base": 0,
        "edits": [], "job": {"start": {"import": {"upload": "…", "format": "ply"}}}});
    fs::write(&path, format!("{start}\n")).unwrap();
    let server = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
    let port = server.listening();

    // A client that has the start is sent the failure.
    let mut socket = connect(port, "/subscription/socket", &[]).unwrap();
    let subscribe = json!({"type": "subscribe", "topic": "doc", "protocol": "0.1", "since": 1});
    socket.send(Message::text(subscribe.to_string())).unwrap();
    let Message::Text(text) = socket.read().unwrap() else {
        panic!("not text")
    };
    let changes: Value = serde_json::from_str(text.as_str()).unwrap();
    let reason = "the core stopped before the job finished";
    let failure = json!({"version": 2, "session": "anonymous", "command": "import",
        "operations": [], "job": {"id": 1, "status": "error", "reason": reason}});
    assert_eq!(changes, json!({"type": "changes", "changes": [failure]}));
    assert_eq!(request(port, "GET", "/jobs/running", &[]).body, "[]");

    // The next command's line comes after the failure's.
    let added = command(port, &[], "add_entity", &add("k1"));
    assert_eq!(added["output"], json!({"version": 3, "id": 1}), "{added:#}");
    let journal = fs::read_to_string(&path).unwrap();
    let versions: Vec<Value> = journal
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["version"].clone())
        .collect();
    assert_eq!(versions, [1, 2, 3]);
}

#[test]
fn a_damaged_journal_stops_the_start_and_is_left_as_it_is() {
    let local = Folder::new("journal-damaged");
    let path = journal(&local);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let damaged = "{\"version\": 1,\nnot a line\n";
    fs::write(&path, damaged).unwrap();
    let mut server = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
    let status = server.exited(READY_WITHIN).expect("it exits");
    assert_eq!(status.code(), Some(1));
    assert!(server.no_more_lines(), "it never said it was serving");
    assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
}

#[test]
fn a_second_server_on_the_data_root_is_refused() {
    let local = Folder::new("journal-second");
    let first = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
    let port = first.listening();
    let mut second = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
    let status = second.exited(READY_WITHIN).expect("it exits");
    assert_eq!(status.code(), Some(1));
    let added = command(port, &[], "add_entity", &add("k1"));
    assert_eq!(
        added["output"],
        json!({"version": 1, "id": 1}),
        "the first serves on"
    );
}
