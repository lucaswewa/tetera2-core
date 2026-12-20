//! C2.6's Try it: a client of the data socket. It takes the handles of ten snapshots of the
//! document from the subscription, one a version, asks for them on `/content/socket` at mixed
//! priorities, cancels two, and prints the answers as they come. Against a server on `--listen`,
//! at the address it's given:
//!
//! ```powershell
//! cargo run -p tetera2-server -- --listen 127.0.0.1:5000 --data-root try-c2.6
//! cargo run -p tetera2-server --example data_socket -- 127.0.0.1:5000
//! ```

use std::io::{Read, Write};
use std::net::TcpStream;

use serde_json::{Value, json};
use tetera2_protocol::Handle;
use tetera2_protocol::data::{Answer, Request, Requests, Response};
use tungstenite::{Message, WebSocket};

type Socket = WebSocket<TcpStream>;

fn main() {
    let address = std::env::args().nth(1).unwrap_or("127.0.0.1:5000".into());

    // A snapshot of each version: the first answer to a client with nothing yet. A subscription
    // that follows the document says when each command is applied.
    let (mut following, snapshot) = subscribe(&address);
    let mut snapshots = vec![handle(&snapshot)];
    for n in 1..10 {
        command(&address, &format!("try-c2.6-{}-{n}", std::process::id()));
        next(&mut following);
        snapshots.push(handle(&subscribe(&address).1));
    }
    let first = snapshot["version"].as_u64().unwrap();
    println!("snapshots of versions {first} to {}", first + 9);

    // Ten requests, then two cancellations, in one write.
    let mut socket = connect(&address, "/content/socket");
    let mut requests = Requests::new();
    let priorities = [3, 1, 4, 1, 5, 9, 2, 6, 5, 3];
    let asked: Vec<Request> = snapshots
        .into_iter()
        .zip(priorities)
        .map(|(handle, priority)| requests.request(handle, priority))
        .collect();
    for request in &asked {
        socket.write(Message::binary(request.encode())).unwrap();
    }
    let cancelled = [asked[3].id, asked[7].id];
    for id in cancelled {
        let cancel = requests.cancel(id).unwrap();
        socket.write(Message::binary(cancel.encode())).unwrap();
    }
    socket.flush().unwrap();
    println!("asked for them at priorities {priorities:?}, and cancelled requests {cancelled:?}");

    while requests.in_flight() > 0 {
        let Message::Binary(frame) = socket.read().unwrap() else {
            continue;
        };
        let response = Response::decode(&frame).unwrap();
        let priority = asked[response.id as usize - 1].priority;
        let what = match requests.answer(&response).unwrap() {
            Answer::Content(content) => {
                let snapshot: Value = serde_json::from_slice(content).unwrap();
                let entities = match snapshot["entities"].as_array().unwrap().len() {
                    1 => "1 entity".to_owned(),
                    n => format!("{n} entities"),
                };
                let version = &snapshot["version"];
                format!("version {version}, {entities}, {} bytes", content.len())
            }
            Answer::NotFound => "not found".into(),
            Answer::Cancelled => "cancelled".into(),
            Answer::Failed => "failed".into(),
        };
        println!("request {:>2}, priority {priority}: {what}", response.id);
    }
}

/// A WebSocket on `path` of the server at `address`.
fn connect(address: &str, path: &str) -> Socket {
    let stream = TcpStream::connect(address).unwrap();
    let (socket, _) = tungstenite::client(format!("ws://{address}{path}"), stream).unwrap();
    socket
}

/// A subscription to the document, with nothing yet: its socket, and the snapshot it's sent.
fn subscribe(address: &str) -> (Socket, Value) {
    let mut socket = connect(address, "/subscription/socket");
    let subscribe = json!({"type": "subscribe", "topic": "doc", "protocol": "0.1"});
    socket.send(Message::text(subscribe.to_string())).unwrap();
    let snapshot = next(&mut socket);
    (socket, snapshot)
}

/// The next message, in JSON.
fn next(socket: &mut Socket) -> Value {
    match socket.read().unwrap() {
        Message::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
        other => panic!("{other:?}"),
    }
}

/// A snapshot's handle.
fn handle(snapshot: &Value) -> Handle {
    Handle::from_hex(snapshot["handle"].as_str().unwrap().as_bytes()).unwrap()
}

/// Applies `add_entity` as the command `key`.
fn command(address: &str, key: &str) {
    let body = json!({
        "key": key,
        "base": 0,
        "kind": "marker",
        "transform": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
        "material": {"color": [1, 0.5, 0], "opacity": 1},
    })
    .to_string();
    let mut stream = TcpStream::connect(address).unwrap();
    let length = body.len();
    write!(
        stream,
        "POST /document/add_entity HTTP/1.1\r\nHost: {address}\r\nContent-Type: \
         application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 201"), "{answer}");
}
