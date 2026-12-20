//! Imports, served: a file uploaded, then imported, is a mesh entity that the subscription shows,
//! whose chunks a client fetches, after a restart too.

mod common;

use common::{Folder, Server, command, connect, request, send};
use serde_json::{Value, json};
use tetera2_protocol::mesh::{Cluster, Mesh};
use tungstenite::Message;

const PLY: &[u8] = include_bytes!("../../tetera2-io/tests/fixtures/cube.ply");

/// Uploads `bytes`: their handle.
fn upload(port: u16, bytes: &[u8]) -> String {
    let headers = [("Content-Type", "application/octet-stream")];
    let answer = send(port, "POST", "/content/upload", &headers, bytes);
    assert_eq!(answer.status, "HTTP/1.1 200 OK", "{answer:?}");
    let answer: Value = serde_json::from_str(&answer.body).unwrap();
    answer["handle"].as_str().unwrap().to_owned()
}

/// The content `hex` names, fetched: or the status it's refused with.
fn fetched(port: u16, hex: &str) -> Result<Vec<u8>, String> {
    let answer = request(port, "GET", &format!("/data/{hex}"), &[]);
    match answer.status.as_str() {
        "HTTP/1.1 200 OK" => Ok(answer.bytes),
        _ => Err(answer.status),
    }
}

/// The mesh that `hex` names, and each of its clusters, fetched: their counts of vertices and
/// triangles.
fn chunks(port: u16, hex: &str) -> Vec<(u32, u32)> {
    let mesh = Mesh::decode(&fetched(port, hex).unwrap()).unwrap();
    let clusters = mesh.levels[0].clusters.iter();
    let fetch = |handle: String| fetched(port, &handle).unwrap();
    let frames: Vec<Vec<u8>> = clusters.map(|c| fetch(c.handle.to_string())).collect();
    let counts = frames.iter().map(|frame| Cluster::decode(frame).unwrap());
    counts
        .map(|c| (c.vertices.count, c.triangles.count))
        .collect()
}

/// The first change after `since` on `topic`, once it comes.
fn next_change(port: u16, topic: &str, since: u64) -> Value {
    let mut socket = connect(port, "/subscription/socket", &[]).unwrap();
    let subscribe = json!({"type": "subscribe", "topic": topic, "protocol": "0.1", "since": since});
    socket.send(Message::text(subscribe.to_string())).unwrap();
    loop {
        let Message::Text(text) = socket.read().unwrap() else {
            panic!("not text")
        };
        let changes: Value = serde_json::from_str(text.as_str()).unwrap();
        if let Some(change) = changes["changes"].as_array().unwrap().first() {
            return change.clone();
        }
    }
}

#[test]
fn an_uploaded_ply_imported_is_a_mesh_whose_chunks_are_fetched_after_a_restart_too() {
    let local = Folder::new("import");
    let data = local.0.join("data");
    let args = [
        "--listen",
        "127.0.0.1:0",
        "--data-root",
        data.to_str().unwrap(),
    ];
    let server = Server::start(&args, &local.0);
    let port = server.listening();
    let hex = upload(port, PLY);
    let input = json!({"key": "k1", "base": 0, "upload": hex, "format": "ply"});
    let invocation = command(port, &[], "import", &input);
    assert_eq!(
        invocation["output"],
        json!({"version": 1, "job": 1}),
        "{invocation:#}"
    );

    // The scene shows the entity when the job's finish comes, which names its mesh.
    let finish = next_change(port, "scene", 1);
    assert_eq!(
        finish["job"],
        json!({"id": 1, "status": "completed"}),
        "{finish:#}"
    );
    let added = &finish["operations"][0];
    let entity = &added["entity"];
    assert_eq!(
        (&added["op"], &entity["kind"]),
        (&json!("entity-added"), &json!("mesh"))
    );
    let mesh = entity["data"]["mesh"].as_str().unwrap().to_owned();

    // Its chunks are fetched, the cube's 24 vertices and 12 triangles; the upload itself isn't.
    assert_eq!(chunks(port, &mesh), [(24, 12)]);
    assert_eq!(
        fetched(port, &hex),
        Err("HTTP/1.1 404 Not Found".to_owned())
    );

    // Started again, the document refers to them again.
    drop(server);
    let server = Server::start(&args, &local.0);
    let port = server.listening();
    assert_eq!(chunks(port, &mesh), [(24, 12)]);

    // A broken file fails its job, with why: the subscription has it.
    let broken = upload(port, b"ply\nformat ascii 1.0\n");
    let input = json!({"key": "k2", "base": 2, "upload": broken, "format": "ply"});
    let invocation = command(port, &[], "import", &input);
    assert_eq!(invocation["output"], json!({"version": 3, "job": 2}));
    let failure = next_change(port, "doc", 3);
    let why = "not a PLY mesh: its header has no line `end_header`";
    assert_eq!(
        failure["job"],
        json!({"id": 2, "status": "error", "reason": why})
    );
    assert_eq!(failure["operations"], json!([]));
}
