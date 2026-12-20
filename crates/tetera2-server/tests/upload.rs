//! Uploads, served: `POST /content/upload` puts a file into the core as content, answers its
//! handle, and changes nothing else.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use common::{Answer, Folder, Server, add, command, request, send, token};
use serde_json::{Value, json};

/// Where uploads go.
const UPLOAD: &str = "/content/upload";

/// Uploads `bytes`, with `headers`: the answer.
fn upload(port: u16, headers: &[(&str, &str)], bytes: &[u8]) -> Answer {
    let mut sent = headers.to_vec();
    sent.push(("Content-Type", "application/octet-stream"));
    send(port, "POST", UPLOAD, &sent, bytes)
}

/// The handle an upload was answered with.
fn handle(answer: &Answer) -> String {
    assert_eq!(answer.status, "HTTP/1.1 200 OK", "{answer:?}");
    let answer: Value = serde_json::from_str(&answer.body).unwrap();
    answer["handle"].as_str().unwrap().to_owned()
}

/// The status line of an upload whose `Content-Length` says it's `length` bytes, none of which
/// are sent.
fn announced(port: u16, length: usize) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let head = format!(
        "POST {UPLOAD} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {length}\r\n\
         Connection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer.lines().next().unwrap_or_default().to_owned()
}

/// The blobs in the content store of the data root `data`.
fn blobs(data: &std::path::Path) -> Vec<std::path::PathBuf> {
    let folders = std::fs::read_dir(data.join("content")).unwrap();
    let mut blobs: Vec<_> = folders
        .map(|folder| folder.unwrap().path())
        .filter(|folder| !folder.ends_with("partial"))
        .flat_map(|folder| std::fs::read_dir(folder).unwrap())
        .map(|blob| blob.unwrap().path())
        .collect();
    blobs.sort();
    blobs
}

#[test]
fn an_upload_creates_a_blob_and_nothing_else() {
    let local = Folder::new("upload-listen");
    let data = local.0.join("data");
    let args = [
        "--listen",
        "127.0.0.1:0",
        "--data-root",
        data.to_str().unwrap(),
    ];
    let server = Server::start(&args, &local.0);
    let port = server.listening();

    // Its handle names the file that the store wrote in the data root.
    let bytes = b"ply\nformat ascii 1.0\nend_header\n";
    let hex = handle(&upload(port, &[], bytes));
    let file = data.join("content").join(&hex[..2]).join(&hex);
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert_eq!(handle(&upload(port, &[], bytes)), hex, "the same bytes");

    // No document refers to it, so no session may read it.
    let fetched = request(port, "GET", &format!("/data/{hex}"), &[]);
    assert_eq!(fetched.status, "HTTP/1.1 404 Not Found");

    // The document made no version: the next command makes the first.
    let invocation = command(port, &[], "add_entity", &add("k1"));
    assert_eq!(
        invocation["output"],
        json!({"version": 1, "id": 1}),
        "{invocation}"
    );

    // A page from another origin can't upload: nothing is put.
    let page = [("Origin", "http://example.com")];
    let before = blobs(&data);
    let refused = upload(port, &page, b"another page's");
    assert_eq!(refused.status, "HTTP/1.1 403 Forbidden");
    assert_eq!(blobs(&data), before);

    // An upload that says it's past 1 GiB is refused before it's sent.
    let past = announced(port, (1 << 30) + 1);
    assert_eq!(past, "HTTP/1.1 413 Payload Too Large");
}

#[test]
fn managed_an_upload_needs_the_token_and_its_session_may_not_read_it_either() {
    let local = Folder::new("upload-managed");
    let data = local.0.join("data");
    let args = ["--managed", "--data-root", data.to_str().unwrap()];
    let server = Server::start(&args, &local.0);
    let ready = server.ready(&local.0);
    let port = ready.port;

    let refused = upload(port, &[], b"a mesh");
    assert_eq!(refused.status, "HTTP/1.1 401 Unauthorized", "{refused:?}");
    let bearer = format!("Bearer {}", token(&ready.token));
    let headers = [("Authorization", bearer.as_str())];
    let hex = handle(&upload(port, &headers, b"a mesh"));
    let fetched = request(port, "GET", &format!("/data/{hex}"), &headers);
    assert_eq!(fetched.status, "HTTP/1.1 404 Not Found");
}
