//! The subscription, served: a client follows the document on `/subscription/socket`, resumes
//! after its socket is killed, and fetches a snapshot at `/data/{hash}`. Managed, a socket
//! authenticates with its upgrade request or its first message, and a stop closes the sockets.

mod common;

use std::net::TcpStream;
use std::time::Duration;

use common::{Folder, STOPPED_WITHIN, Server, add, command, request, token};
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::HandshakeError;
use tungstenite::{Message, WebSocket};

/// How long a test waits for a message before it fails.
const READ_WITHIN: Duration = Duration::from_secs(10);

/// A socket on the subscription of the server on `port`, with `headers` in the upgrade request:
/// or the status it's refused with.
fn connect(port: u16, headers: &[(&'static str, &str)]) -> Result<WebSocket<TcpStream>, u16> {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(READ_WITHIN)).unwrap();
    let url = format!("ws://127.0.0.1:{port}/subscription/socket");
    let mut upgrade = url.into_client_request().unwrap();
    for (name, value) in headers {
        upgrade.headers_mut().insert(*name, value.parse().unwrap());
    }
    match tungstenite::client(upgrade, stream) {
        Ok((socket, _)) => Ok(socket),
        Err(HandshakeError::Failure(tungstenite::Error::Http(refused))) => {
            Err(refused.status().as_u16())
        }
        Err(e) => panic!("{e}"),
    }
}

/// Sends `message`, in JSON.
fn say(socket: &mut WebSocket<TcpStream>, message: &Value) {
    socket.send(Message::text(message.to_string())).unwrap();
}

/// Subscribes to `topic` since `since`.
fn subscribe(socket: &mut WebSocket<TcpStream>, topic: &str, since: Option<u64>) {
    let mut subscribe = json!({"type": "subscribe", "topic": topic, "protocol": "0.1"});
    if let Some(since) = since {
        subscribe["since"] = since.into();
    }
    say(socket, &subscribe);
}

/// The next message, in JSON.
fn next(socket: &mut WebSocket<TcpStream>) -> Value {
    match socket.read().unwrap() {
        Message::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
        other => panic!("{other:?}"),
    }
}

/// How the server closes `socket`: its close frame's code, or none if the connection just ends.
fn closed(socket: &mut WebSocket<TcpStream>) -> Option<u16> {
    match socket.read() {
        Ok(Message::Close(frame)) => frame.map(|frame| frame.code.into()),
        Err(tungstenite::Error::Io(_) | tungstenite::Error::ConnectionClosed) => None,
        other => panic!("{other:?}"),
    }
}

/// The versions of a `changes` message's changes.
fn versions(changes: &Value) -> Vec<u64> {
    assert_eq!(changes["type"], "changes", "{changes}");
    let changes = changes["changes"].as_array().unwrap();
    changes
        .iter()
        .map(|change| change["version"].as_u64().unwrap())
        .collect()
}

#[test]
fn a_client_follows_the_document_and_resumes_after_its_socket_is_killed() {
    let local = Folder::new("subscription-follows");
    let data = local.0.join("data");
    let args = [
        "--listen",
        "127.0.0.1:0",
        "--data-root",
        data.to_str().unwrap(),
    ];
    let server = Server::start(&args, &local.0);
    let port = server.listening();

    // A page from another origin can't open it, though no token is asked for.
    let page = [("Origin", "http://example.com")];
    assert_eq!(connect(port, &page).err(), Some(403));

    // A client with nothing yet is sent a snapshot, which it fetches.
    let mut socket = connect(port, &[]).unwrap();
    subscribe(&mut socket, "scene", None);
    let snapshot = next(&mut socket);
    assert_eq!(
        (&snapshot["type"], &snapshot["version"]),
        (&json!("snapshot"), &json!(0))
    );
    let path = format!("/data/{}", snapshot["handle"].as_str().unwrap());
    let fetched = request(port, "GET", &path, &[]);
    assert_eq!(fetched.status, "HTTP/1.1 200 OK", "{fetched:?}");
    let content: Value = serde_json::from_str(&fetched.body).unwrap();
    assert_eq!(
        content,
        json!({"topic": "scene", "version": 0, "entities": []})
    );

    // A command is applied: its change comes.
    let applied = command(port, &[], "add_entity", &add("k1"));
    assert_eq!(applied["output"]["version"], 1, "{applied}");
    let change = next(&mut socket);
    assert_eq!(versions(&change), [1]);
    assert_eq!(change["changes"][0]["command"], "k1");

    // Its socket killed, the client misses a change, then resumes after the last it applied.
    drop(socket);
    command(port, &[], "add_entity", &add("k2"));
    let mut socket = connect(port, &[]).unwrap();
    subscribe(&mut socket, "scene", Some(1));
    assert_eq!(versions(&next(&mut socket)), [2], "only the later change");
    command(port, &[], "add_entity", &add("k3"));
    assert_eq!(versions(&next(&mut socket)), [3]);

    // Up to date, it's told so at once.
    let mut doc = connect(port, &[]).unwrap();
    subscribe(&mut doc, "doc", Some(3));
    assert_eq!(versions(&next(&mut doc)), Vec::<u64>::new());
}

#[test]
fn managed_a_socket_authenticates_with_its_first_message_and_a_stop_closes_it() {
    let local = Folder::new("subscription-managed");
    let data = local.0.join("data");
    let args = ["--managed", "--data-root", data.to_str().unwrap()];
    let mut server = Server::start(&args, &local.0);
    let ready = server.ready(&local.0);
    let token = token(&ready.token);
    let port = ready.port;

    // As a browser does: its token in its first message.
    let mut browser = connect(port, &[]).unwrap();
    say(
        &mut browser,
        &json!({"authorization": format!("Bearer {token}")}),
    );
    subscribe(&mut browser, "doc", Some(0));
    assert_eq!(versions(&next(&mut browser)), Vec::<u64>::new());

    // Another token is refused: in the first message, or in the upgrade request.
    let mut stranger = connect(port, &[]).unwrap();
    say(&mut stranger, &json!({"authorization": "Bearer another"}));
    assert_eq!(closed(&mut stranger), Some(1008));
    let another = [("Authorization", "Bearer another")];
    assert_eq!(connect(port, &another).err(), Some(401));

    // With it in the upgrade request, the first message is the subscribe.
    let bearer = format!("Bearer {token}");
    let mut program = connect(port, &[("Authorization", &bearer)]).unwrap();
    subscribe(&mut program, "scene", Some(0));
    assert_eq!(versions(&next(&mut program)), Vec::<u64>::new());
    command(
        port,
        &[("Authorization", &bearer)],
        "add_entity",
        &add("k1"),
    );
    assert_eq!(versions(&next(&mut browser)), [1]);
    assert_eq!(versions(&next(&mut program)), [1]);

    // A stop doesn't wait for the sockets: it closes them.
    server.close_stdin();
    for socket in [&mut browser, &mut program] {
        assert!(matches!(closed(socket), Some(1001) | None));
    }
    let status = server.exited(STOPPED_WITHIN).expect("it stops");
    assert_eq!(status.code(), Some(0));
}
