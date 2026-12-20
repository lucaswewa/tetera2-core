//! The document's journal, in the data root: what the server acknowledged survives its being
//! killed, and a journal it can't replay, or that another server has open, stops its start.

mod common;

use std::fs;
use std::path::PathBuf;

use common::{Folder, READY_WITHIN, Server, add, command};
use serde_json::json;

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
