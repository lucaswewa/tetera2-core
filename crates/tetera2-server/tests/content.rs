//! The data socket, served: a client asks for content by its handle on `/content/socket`, the
//! highest priority first, and is answered by its session's read check. With `--listen` it
//! fetches a snapshot; managed, a socket authenticates with its first message, and a 200 MB
//! response doesn't hold up commands.

mod common;

use std::net::TcpStream;

use common::{Folder, Server, connect, request};
use serde_json::{Value, json};
use tetera2_protocol::Handle;
use tetera2_protocol::data::{Answer, Request, Requests, Response};
use tungstenite::{Message, WebSocket};

/// The data socket.
const SOCKET: &str = "/content/socket";

/// Sends `requests`' frames in one write, so that the core takes them together.
fn ask(socket: &mut WebSocket<TcpStream>, requests: &[Request]) {
    for request in requests {
        socket.write(Message::binary(request.encode())).unwrap();
    }
    socket.flush().unwrap();
}

/// The next response's frame.
fn response(socket: &mut WebSocket<TcpStream>) -> Vec<u8> {
    match socket.read().unwrap() {
        Message::Binary(frame) => frame.to_vec(),
        other => panic!("{other:?}"),
    }
}

/// The next response: its request's id, and what it means.
fn answer(socket: &mut WebSocket<TcpStream>, requests: &mut Requests) -> (u32, Option<Vec<u8>>) {
    let frame = response(socket);
    let response = Response::decode(&frame).unwrap();
    match requests.answer(&response).unwrap() {
        Answer::Content(content) => (response.id, Some(content.to_vec())),
        Answer::NotFound => (response.id, None),
        other => panic!("{other:?}"),
    }
}

/// Sends `message`, in JSON.
fn say(socket: &mut WebSocket<TcpStream>, message: &Value) {
    socket.send(Message::text(message.to_string())).unwrap();
}

/// The next message, in JSON.
fn next(socket: &mut WebSocket<TcpStream>) -> Value {
    match socket.read().unwrap() {
        Message::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_client_fetches_a_snapshot_on_the_data_socket_the_highest_priority_first() {
    let local = Folder::new("content-listen");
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
    assert_eq!(connect(port, SOCKET, &page).err(), Some(403));

    // A snapshot's handle, which the subscription gives a client with nothing yet.
    let mut subscription = connect(port, "/subscription/socket", &[]).unwrap();
    let subscribe = json!({"type": "subscribe", "topic": "scene", "protocol": "0.1"});
    say(&mut subscription, &subscribe);
    let hex = next(&mut subscription)["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    let handle = Handle::from_hex(hex.as_bytes()).unwrap();

    // Asked for with a handle of nothing, at a higher priority: that's answered first.
    let mut socket = connect(port, SOCKET, &[]).unwrap();
    let mut requests = Requests::new();
    let snapshot = requests.request(handle, 1);
    let nothing = requests.request(Handle::from_bytes([7; 32]), 2);
    ask(&mut socket, &[snapshot, nothing]);
    assert_eq!(answer(&mut socket, &mut requests), (nothing.id, None));
    let fetched = request(port, "GET", &format!("/data/{hex}"), &[]);
    let content = Some(fetched.bytes);
    assert_eq!(answer(&mut socket, &mut requests), (snapshot.id, content));
    assert_eq!(requests.in_flight(), 0);
}

#[cfg(not(feature = "testing"))]
#[test]
#[ignore = "needs the test routes: cargo test --features tetera2-server/testing"]
fn needs_the_test_routes() {}

#[cfg(feature = "testing")]
mod with_the_test_routes {
    use std::time::{Duration, Instant};

    use super::common::{STOPPED_WITHIN, add, closed, send, token};
    use super::*;

    /// A managed server, and the desktop app's session.
    struct Managed {
        server: Server,
        port: u16,
        /// The desktop app's `Authorization`.
        desktop: String,
        _local: Folder,
    }

    impl Managed {
        fn start(test: &str) -> Managed {
            let local = Folder::new(test);
            let data = local.0.join("data");
            let args = ["--managed", "--data-root", data.to_str().unwrap()];
            let server = Server::start(&args, &local.0);
            let ready = server.ready(&local.0);
            Managed {
                server,
                port: ready.port,
                desktop: format!("Bearer {}", token(&ready.token)),
                _local: local,
            }
        }

        /// Puts `bytes` in a document that only the session whose `Authorization` is `session`
        /// may read: their handle.
        fn put(&self, session: &str, bytes: &[u8]) -> Handle {
            let headers = [("Authorization", session)];
            let answer = send(self.port, "POST", "/testing/blobs", &headers, bytes);
            assert_eq!(answer.status, "HTTP/1.1 200 OK", "{answer:?}");
            let put: Value = serde_json::from_str(&answer.body).unwrap();
            Handle::from_hex(put["handle"].as_str().unwrap().as_bytes()).unwrap()
        }

        /// Starts another session: its `Authorization`.
        fn session(&self) -> String {
            let headers = [("Authorization", self.desktop.as_str())];
            let answer = request(self.port, "POST", "/testing/sessions", &headers);
            assert_eq!(answer.status, "HTTP/1.1 200 OK", "{answer:?}");
            let started: Value = serde_json::from_str(&answer.body).unwrap();
            format!("Bearer {}", started["token"].as_str().unwrap())
        }

        /// The data socket, with the desktop app's token in the upgrade request.
        fn socket(&self) -> WebSocket<TcpStream> {
            let headers = [("Authorization", self.desktop.as_str())];
            connect(self.port, SOCKET, &headers).unwrap()
        }

        /// Applies the command `key` and waits for its change on `subscription`: how long that
        /// took.
        fn apply(&self, subscription: &mut WebSocket<TcpStream>, key: &str) -> Duration {
            let headers = [
                ("Authorization", self.desktop.as_str()),
                ("Content-Type", "application/json"),
            ];
            let body = serde_json::to_vec(&add(key)).unwrap();
            let started = Instant::now();
            let posted = send(self.port, "POST", "/document/add_entity", &headers, &body);
            assert_eq!(posted.status, "HTTP/1.1 201 Created", "{posted:?}");
            let changes = next(subscription);
            assert_eq!(changes["changes"][0]["command"], key, "{changes}");
            started.elapsed()
        }
    }

    #[test]
    fn managed_a_socket_authenticates_with_its_first_message_and_reads_its_session_s_content() {
        let mut managed = Managed::start("content-managed");
        let port = managed.port;
        let other = managed.session();
        let theirs = managed.put(&other, b"the other session's");

        // The other session, as a browser: its token in its first message.
        let mut browser = connect(port, SOCKET, &[]).unwrap();
        say(&mut browser, &json!({"authorization": other}));
        let mut requests = Requests::new();
        let asked = requests.request(theirs, 1);
        ask(&mut browser, &[asked]);
        let content = Some(b"the other session's".to_vec());
        assert_eq!(answer(&mut browser, &mut requests), (asked.id, content));

        // The desktop app's session may not read it: it isn't found.
        let mut program = managed.socket();
        let asked = requests.request(theirs, 1);
        ask(&mut program, &[asked]);
        assert_eq!(answer(&mut program, &mut requests), (asked.id, None));

        // Another token is refused: in the first message, or in the upgrade request.
        let mut stranger = connect(port, SOCKET, &[]).unwrap();
        say(&mut stranger, &json!({"authorization": "Bearer another"}));
        assert_eq!(closed(&mut stranger), Some(1008));
        let another = [("Authorization", "Bearer another")];
        assert_eq!(connect(port, SOCKET, &another).err(), Some(401));

        // A stop doesn't wait for the sockets: it closes them.
        managed.server.close_stdin();
        for socket in [&mut browser, &mut program] {
            assert!(matches!(closed(socket), Some(1001) | None));
        }
        let status = managed.server.exited(STOPPED_WITHIN).expect("it stops");
        assert_eq!(status.code(), Some(0));
    }

    /// The median and the longest of `taken`.
    fn spread(taken: &mut [Duration]) -> (Duration, Duration) {
        taken.sort();
        (taken[taken.len() / 2], taken[taken.len() - 1])
    }

    #[test]
    fn a_200_mb_response_doesnt_hold_up_commands() {
        let managed = Managed::start("content-200-mb");
        let blob = (0..=255).collect::<Vec<u8>>().repeat(200 << 12);
        let handle = managed.put(&managed.desktop.clone(), &blob);
        let headers = [("Authorization", managed.desktop.as_str())];
        let mut subscription = connect(managed.port, "/subscription/socket", &headers).unwrap();
        let subscribe = json!({"type": "subscribe", "topic": "doc", "since": 0, "protocol": "0.1"});
        say(&mut subscription, &subscribe);
        assert_eq!(next(&mut subscription)["changes"], json!([]));
        let mut before: Vec<_> = (0..20)
            .map(|n| managed.apply(&mut subscription, &format!("before{n}")))
            .collect();

        // Its response waits unread, as this client doesn't read: once it has started to come,
        // commands go on.
        let mut socket = managed.socket();
        let mut requests = Requests::new();
        let asked = requests.request(handle, 1);
        ask(&mut socket, &[asked]);
        let mut first = [0; 1];
        assert_eq!(
            socket.get_ref().peek(&mut first).unwrap(),
            1,
            "it has started"
        );
        let mut stalled: Vec<_> = (0..20)
            .map(|n| managed.apply(&mut subscription, &format!("stalled{n}")))
            .collect();

        // Then read as fast as this client can, while commands go on.
        let reading = std::thread::spawn(move || {
            let frame = response(&mut socket);
            (frame, Instant::now())
        });
        let mut during = vec![];
        let mut ended = vec![];
        while !reading.is_finished() {
            let n = during.len();
            during.push(managed.apply(&mut subscription, &format!("during{n}")));
            ended.push(Instant::now());
        }
        let (frame, read) = reading.join().unwrap();
        let response = Response::decode(&frame).unwrap();
        assert_eq!(requests.answer(&response), Ok(Answer::Content(&blob)));
        let while_read = ended.iter().filter(|&&ended| ended < read).count();
        assert!(while_read > 0, "commands applied while it was read");

        let (before, stalled, during) = (
            spread(&mut before),
            spread(&mut stalled),
            spread(&mut during),
        );
        eprintln!(
            "command latency, median and longest: before {before:?}; while 200 MB waited \
             {stalled:?}; while it was read {during:?}, {while_read} commands"
        );
    }
}
