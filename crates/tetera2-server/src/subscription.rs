//! The subscription, `GET /subscription/socket`: a WebSocket on which a client follows the
//! document or the scene as it changes, and resumes where it left off (tetera2's ADR-0002,
//! decision 4; tetera2-protocol's `docs/protocol.md`, The subscription).
//!
//! - **The `subscription` Thing's one endpoint,** so that teta-wot checks the token as it does a
//!   Thing's: in the upgrade request, or, without one, in the socket's first message,
//!   `{"authorization": "Bearer …"}`, since a browser can't set a WebSocket's headers.
//! - **The client sends one `subscribe`.** Its `protocol` is read first, alone: another than
//!   this core's is answered `unsupported-protocol`. What isn't a `subscribe`, or anything sent
//!   after it, is answered `invalid-message`. Either closes the socket (1008).
//! - **The first answer comes at once:** the changes after `since`, if the document still
//!   retains them all ([`RETAINED`](tetera2_document::RETAINED)), even none; otherwise a
//!   snapshot. Its content goes in the content store, where the document refers to it, so that
//!   the client fetches it at `/data/{hash}`.
//! - **Then the changes, as they're applied:** those that came while a message was being sent
//!   go in the next.
//! - **Each client's bound is what's retained:** a client whose changes not yet sent are more
//!   than [`RETAINED`](tetera2_document::RETAINED), or
//!   [`RETAINED_BYTES`](tetera2_document::RETAINED_BYTES) of JSON, is sent `resync`, and its
//!   socket is closed (1000). One that has stopped reading is cut off too: the send it waits on
//!   is given up. The others aren't touched: each reads the changes that the writer retains,
//!   with no copy of its own.
//! - **The scene is the document** until something in it isn't drawn: both topics are sent every
//!   change.
//! - **A stop closes the sockets** (1001), so that it doesn't wait for them.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use teta_wot::http::axum::Extension;
use teta_wot::http::axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use teta_wot::http::{Endpoint, FirstMessageAuth, ShutdownToken};
use teta_wot::{EndpointSpec, Thing, ThingDefinition};
use tetera2_content::{Handle, Store};
use tetera2_document::{Batch, Document, Entity, Follower, Job, JobStatus, Snapshot, Version};
use tetera2_protocol::subscription::{
    ClientMessage, PROTOCOL, ServerMessage, Snapshot as Content, Topic, error_code,
};
use tetera2_things::ANONYMOUS;

use crate::admission::{Admission, CLOSE_TIMEOUT};
use crate::sessions::DOCUMENT;

/// The most a client's message may be: its `subscribe`, or its token before it.
const MESSAGE: usize = 64 << 10;

/// The `subscription` Thing: the WebSocket on which clients follow the document.
pub struct Subscription {
    follower: Follower,
    /// Where the snapshots go. None in the contracts' server alone, which serves nothing.
    store: Option<Arc<Store>>,
}

impl Thing for Subscription {
    fn definition() -> ThingDefinition<Self> {
        let socket: EndpointSpec<Self> = Endpoint::new("get", "socket", |thing: Arc<Self>| {
            move |upgrade: WebSocketUpgrade,
                  shutdown: ShutdownToken,
                  deferred: Option<Extension<FirstMessageAuth>>| {
                let thing = Arc::clone(&thing);
                let admission = Admission::of(deferred);
                async move {
                    upgrade
                        .max_message_size(MESSAGE)
                        .on_upgrade(move |socket| serve(socket, thing, shutdown, admission))
                }
            }
        })
        .description(
            "Follow the document, or the scene, as it changes: a WebSocket, whose messages are \
             tetera2-protocol's subscription, in JSON. The token goes in the upgrade request's \
             `Authorization` header or, from a browser, in the first message, \
             `{\"authorization\": \"Bearer …\"}`. Then send one `subscribe`.",
        )
        .into();
        ThingDefinition::new("Subscription")
            .description(
                "Clients follow the document as it changes, and resume where they left off.",
            )
            .endpoint(socket.websocket())
    }
}

/// Serves a client's socket, once it's authenticated.
async fn serve(
    mut socket: WebSocket,
    thing: Arc<Subscription>,
    shutdown: ShutdownToken,
    admission: Admission,
) {
    let Some(principal) = admission.principal(&mut socket, &shutdown).await else {
        return;
    };
    let session = principal.id().unwrap_or(ANONYMOUS);
    thing
        .run(&mut socket, &shutdown, session, CLOSE_TIMEOUT)
        .await;
}

/// What the subscription needs of a WebSocket: axum's, or a test's.
pub(crate) trait Socket: Send {
    /// Sends `text`: `true` once the connection has taken it, `false` if it's gone.
    fn send(&mut self, text: String) -> impl Future<Output = bool> + Send;
    /// The next message the client sends.
    fn recv(&mut self) -> impl Future<Output = Received> + Send;
    /// Closes the socket with `code`, saying why.
    fn close(&mut self, code: u16, reason: &'static str) -> impl Future<Output = ()> + Send;
}

/// What a client sent.
#[derive(Debug, PartialEq)]
pub(crate) enum Received {
    Text(String),
    Binary,
    /// Nothing more: it closed the socket, or the connection is lost.
    Gone,
}

impl Socket for WebSocket {
    async fn send(&mut self, text: String) -> bool {
        WebSocket::send(self, Message::Text(text.into()))
            .await
            .is_ok()
    }

    async fn recv(&mut self) -> Received {
        loop {
            return match WebSocket::recv(self).await {
                Some(Ok(Message::Text(text))) => Received::Text(text.as_str().to_owned()),
                Some(Ok(Message::Binary(_))) => Received::Binary,
                // Answered by tungstenite.
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(Message::Close(_)) | Err(_)) | None => Received::Gone,
            };
        }
    }

    async fn close(&mut self, code: u16, reason: &'static str) {
        let close = CloseFrame {
            code,
            reason: reason.into(),
        };
        let _ = WebSocket::send(self, Message::Close(Some(close))).await;
    }
}

/// How a subscription ended.
#[derive(Debug, PartialEq)]
enum Ended {
    /// The client went.
    Gone,
    /// The client sent what isn't a `subscribe`, or a second message: the `error` it's sent.
    Refused(ServerMessage),
    /// The client fell behind: it's sent `resync`.
    Behind,
    /// The server is stopping, or the document's writer has stopped.
    Stopping,
    /// A snapshot couldn't be made: why.
    Failed(String),
}

impl Subscription {
    /// The subscription to `document`, whose snapshots go in `store`. Without a store, a client
    /// that needs a snapshot is closed (1011): the contracts' server alone has none.
    pub fn new(document: &Document, store: Option<Arc<Store>>) -> Subscription {
        Subscription {
            follower: document.follow(),
            store,
        }
    }

    /// Serves `socket`, the session's, until the client goes, falls behind or is refused, or
    /// the server stops; then sends what ends it, and closes it, within `grace`.
    async fn run(
        &self,
        socket: &mut impl Socket,
        shutdown: &ShutdownToken,
        session: &str,
        grace: Duration,
    ) {
        let ended = self.follow(socket, shutdown, session).await;
        let (message, code, reason) = match ended {
            Ended::Gone => return,
            Ended::Refused(error) => (Some(error), 1008, "refused"),
            Ended::Behind => {
                tracing::info!("{session} fell behind the document: resync");
                (Some(ServerMessage::Resync), 1000, "resync")
            }
            Ended::Stopping => (None, 1001, "the core is stopping"),
            Ended::Failed(why) => {
                tracing::error!("can't make {session} a snapshot: {why}");
                (None, 1011, "can't make a snapshot")
            }
        };
        let _ = tokio::time::timeout(grace, async {
            if let Some(message) = message
                && !socket.send(json(&message)).await
            {
                return;
            }
            socket.close(code, reason).await;
        })
        .await;
    }

    /// Reads the client's `subscribe`, answers it, then sends the changes as they come.
    async fn follow(
        &self,
        socket: &mut impl Socket,
        shutdown: &ShutdownToken,
        session: &str,
    ) -> Ended {
        let mut follower = self.follower.clone();
        let text = tokio::select! {
            received = socket.recv() => match received {
                Received::Text(text) => text,
                Received::Binary => {
                    return Ended::Refused(invalid("a binary message, where a subscribe goes"));
                }
                Received::Gone => return Ended::Gone,
            },
            () = shutdown.cancelled() => return Ended::Stopping,
        };
        let (topic, since) = match read(&text) {
            Ok(subscribe) => subscribe,
            Err(error) => return Ended::Refused(error),
        };
        tracing::debug!("{session} follows the {topic:?} since {since:?}");
        // The first answer: the changes after `since`, even none, or a snapshot.
        let mut answered = false;
        let mut cursor = match since.filter(|&since| !follower.behind(since)) {
            Some(since) => since,
            None => {
                let snapshot = follower.snapshot();
                let version = snapshot.version();
                let handle = tokio::select! {
                    put = self.put(topic, snapshot) => match put {
                        Ok(handle) => handle,
                        Err(why) => return Ended::Failed(why),
                    },
                    () = shutdown.cancelled() => return Ended::Stopping,
                };
                let message = json(&ServerMessage::Snapshot { version, handle });
                if let Err(ended) = send(socket, message, &mut follower, version, shutdown).await {
                    return ended;
                }
                answered = true;
                version
            }
        };
        loop {
            let Some(batch) = follower.after(cursor) else {
                return Ended::Behind;
            };
            if batch.changes.is_empty() && answered {
                tokio::select! {
                    changed = follower.changed() => if !changed {
                        return Ended::Stopping;
                    },
                    received = socket.recv() => return match received {
                        Received::Gone => Ended::Gone,
                        _ => Ended::Refused(invalid("a second message: a subscription takes one")),
                    },
                    () = shutdown.cancelled() => return Ended::Stopping,
                }
                continue;
            }
            if let Err(ended) = send(socket, changes(&batch), &mut follower, cursor, shutdown).await
            {
                return ended;
            }
            (cursor, answered) = (batch.last, true);
        }
    }

    /// Puts the content of `topic` at `snapshot` in the content store, where the document
    /// refers to it, so that each session that may read the document may fetch it: its handle.
    ///
    /// It lists the jobs running at its version, or, when there are none, leaves `jobs` out, as
    /// a 0.1.0 core did: the same entities are then the same content.
    async fn put(&self, topic: Topic, snapshot: Arc<Snapshot>) -> Result<Handle, String> {
        let store = self
            .store
            .clone()
            .ok_or("the server has no content store")?;
        let put = tokio::task::spawn_blocking(move || {
            let content = Content {
                topic,
                version: snapshot.version(),
                entities: snapshot
                    .entities()
                    .map(|entity| Entity::clone(entity))
                    .collect(),
                jobs: (snapshot.jobs().len() > 0).then(|| {
                    let running = |(id, _)| Job {
                        id,
                        status: JobStatus::Running,
                        reason: None,
                    };
                    snapshot.jobs().map(running).collect()
                }),
            };
            let bytes = serde_json::to_vec(&content).map_err(|e| e.to_string())?;
            let handle = store.put(&bytes).map_err(|e| e.to_string())?;
            store.refer(DOCUMENT, &handle).map_err(|e| e.to_string())?;
            Ok(handle)
        });
        put.await.map_err(|e| e.to_string())?
    }
}

/// Sends `text`, until the socket has taken it. Unless the client falls behind first, as the
/// changes after `cursor`, what it has, are no longer all retained; or the server stops.
async fn send(
    socket: &mut impl Socket,
    text: String,
    follower: &mut Follower,
    cursor: Version,
    shutdown: &ShutdownToken,
) -> Result<(), Ended> {
    let mut sending = std::pin::pin!(socket.send(text));
    loop {
        tokio::select! {
            sent = &mut sending => return if sent { Ok(()) } else { Err(Ended::Gone) },
            changed = follower.changed() => {
                if !changed {
                    return Err(Ended::Stopping);
                }
                if follower.behind(cursor) {
                    return Err(Ended::Behind);
                }
            }
            () = shutdown.cancelled() => return Err(Ended::Stopping),
        }
    }
}

/// The topic and `since` of a client's `subscribe`, or the error it's answered with.
fn read(text: &str) -> Result<(Topic, Option<Version>), ServerMessage> {
    let value = serde_json::from_str::<Value>(text).ok();
    let protocol = value
        .as_ref()
        .and_then(|value| value.get("protocol")?.as_str());
    if let Some(protocol) = protocol
        && protocol != PROTOCOL
    {
        return Err(ServerMessage::Error {
            code: error_code::UNSUPPORTED_PROTOCOL.into(),
            message: format!("this core speaks {PROTOCOL}"),
            supported: Some(vec![PROTOCOL.into()]),
        });
    }
    match serde_json::from_str(text) {
        Ok(ClientMessage::Subscribe { topic, since, .. }) => Ok((topic, since)),
        Err(error) => Err(invalid(&format!("not a subscribe: {error}"))),
    }
}

/// The `invalid-message` error, saying why.
fn invalid(why: &str) -> ServerMessage {
    ServerMessage::Error {
        code: error_code::INVALID_MESSAGE.into(),
        message: why.into(),
        supported: None,
    }
}

/// The `changes` message of `batch`: its changes' JSON, as the writer made it.
fn changes(batch: &Batch) -> String {
    let length: usize = batch.changes.iter().map(|change| change.len() + 1).sum();
    let mut text = String::with_capacity(length + 32);
    text.push_str(r#"{"type":"changes","changes":["#);
    for (n, change) in batch.changes.iter().enumerate() {
        if n > 0 {
            text.push(',');
        }
        text.push_str(change);
    }
    text.push_str("]}");
    text
}

/// `message` in JSON.
fn json(message: &ServerMessage) -> String {
    serde_json::to_string(message).expect("a message is JSON")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;
    use tetera2_document::{Change, Data, Edit, IDENTITY, Material, RETAINED, Transaction};
    use tokio::sync::{mpsc, oneshot};
    use tokio::task::JoinHandle;

    use super::*;

    /// Long enough that a test never waits on it: each waits for what it expects instead.
    const GRACE: Duration = Duration::from_secs(60);

    /// How long a test waits for what it expects before it fails.
    const FAIL_AFTER: Duration = Duration::from_secs(10);

    /// What `future` gives, unless it takes longer than [`FAIL_AFTER`].
    async fn within<T>(future: impl Future<Output = T>) -> T {
        let ended = tokio::time::timeout(FAIL_AFTER, future).await;
        ended.unwrap_or_else(|_| panic!("nothing within {FAIL_AFTER:?}"))
    }

    /// A socket of the test's own. What the subscription sends goes in a channel with room for
    /// `room` messages, which a client that doesn't read fills; each also goes to `tried` as
    /// its send starts. What the client sends comes from `received`.
    struct Pipe {
        tried: mpsc::UnboundedSender<String>,
        sent: mpsc::Sender<String>,
        received: mpsc::UnboundedReceiver<Received>,
    }

    /// The client's end of a [`Pipe`].
    struct Client {
        tried: mpsc::UnboundedReceiver<String>,
        sent: mpsc::Receiver<String>,
        send: mpsc::UnboundedSender<Received>,
    }

    fn pipe(room: usize) -> (Pipe, Client) {
        let (tried, tries) = mpsc::unbounded_channel();
        let (sent, sends) = mpsc::channel(room);
        let (send, received) = mpsc::unbounded_channel();
        let pipe = Pipe {
            tried,
            sent,
            received,
        };
        let client = Client {
            tried: tries,
            sent: sends,
            send,
        };
        (pipe, client)
    }

    impl Socket for Pipe {
        async fn send(&mut self, text: String) -> bool {
            let _ = self.tried.send(text.clone());
            self.sent.send(text).await.is_ok()
        }

        async fn recv(&mut self) -> Received {
            self.received.recv().await.unwrap_or(Received::Gone)
        }

        async fn close(&mut self, code: u16, reason: &'static str) {
            let _ = self.sent.send(format!("close {code} {reason}")).await;
        }
    }

    impl Client {
        /// Sends `text`.
        fn say(&self, text: &str) {
            self.send.send(Received::Text(text.into())).unwrap();
        }

        /// Subscribes to the scene since `since`.
        fn subscribe(&self, since: Option<u64>) {
            let since = since.map_or(String::new(), |since| format!(r#","since":{since}"#));
            self.say(&format!(
                r#"{{"type":"subscribe","topic":"scene"{since},"protocol":"0.1"}}"#
            ));
        }

        /// The next message sent, as JSON; a close, as its text.
        async fn next(&mut self) -> Value {
            let text = within(self.sent.recv()).await.expect("a message");
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        }

        /// The next message whose send started.
        async fn tried(&mut self) -> Value {
            serde_json::from_str(&within(self.tried.recv()).await.unwrap()).unwrap()
        }
    }

    /// Runs the subscription on `pipe`, with `grace` to end it.
    fn run(
        thing: &Arc<Subscription>,
        pipe: Pipe,
        shutdown: &ShutdownToken,
        grace: Duration,
    ) -> JoinHandle<()> {
        let (thing, shutdown, mut pipe) = (Arc::clone(thing), shutdown.clone(), pipe);
        tokio::spawn(async move { thing.run(&mut pipe, &shutdown, "s1", grace).await })
    }

    /// The session `s1`'s command `key`, with `edits`.
    fn command(key: String, edits: Vec<Edit>) -> Transaction {
        Transaction {
            session: "s1".into(),
            command: key,
            base: Version::new(0).unwrap(),
            edits,
            job: None,
        }
    }

    /// An edit that adds a marker.
    fn marker() -> Edit {
        Edit::Add {
            kind: "marker".into(),
            transform: IDENTITY,
            material: Material {
                color: [1.0, 0.5, 0.0],
                opacity: 1.0,
            },
            data: Data::new(),
        }
    }

    /// Applies the commands `k{first}` to `k{last}`, which each add a marker: their changes.
    async fn apply(document: &Document, first: u64, last: u64) -> Vec<Change> {
        let mut changes = vec![];
        for n in first..=last {
            let transaction = command(format!("k{n}"), vec![marker()]);
            let applied = document.apply(transaction).await.unwrap();
            changes.push((*applied.change).clone());
        }
        changes
    }

    /// The changes of a `changes` message.
    fn changes_of(message: &Value) -> Vec<Change> {
        match serde_json::from_value(message.clone()).unwrap() {
            ServerMessage::Changes { changes } => changes,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_client_up_to_date_is_answered_at_once_then_sent_each_change() {
        let document = Document::start();
        let thing = Arc::new(Subscription::new(&document, None));
        let (socket, mut client) = pipe(16);
        let running = run(&thing, socket, &ShutdownToken::new(), GRACE);
        client.subscribe(Some(0));
        assert_eq!(
            client.next().await,
            json!({"type": "changes", "changes": []})
        );

        let applied = apply(&document, 1, 3).await;
        let mut sent = vec![];
        while sent.len() < applied.len() {
            sent.extend(changes_of(&client.next().await));
        }
        assert_eq!(sent, applied);
        drop(client);
        within(running).await.unwrap();
    }

    #[tokio::test]
    async fn a_client_resumes_after_the_last_version_it_applied() {
        let document = Document::start();
        let thing = Arc::new(Subscription::new(&document, None));
        let applied = apply(&document, 1, 3).await;
        let (socket, mut client) = pipe(16);
        let running = run(&thing, socket, &ShutdownToken::new(), GRACE);
        client.subscribe(Some(1));
        assert_eq!(changes_of(&client.next().await), applied[1..]);
        let more = apply(&document, 4, 4).await;
        assert_eq!(changes_of(&client.next().await), more);

        // Once the writer stops, the socket is closed.
        drop(document);
        assert_eq!(client.next().await, "close 1001 the core is stopping");
        within(running).await.unwrap();
    }

    /// A folder of the test's own, removed when this is dropped.
    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn beyond_the_changes_retained_a_client_is_sent_a_snapshot_then_those_after_it() {
        let folder = Folder(std::env::temp_dir().join(format!(
            "tetera2-server-subscription-{}",
            std::process::id()
        )));
        let store = Arc::new(Store::open(&folder.0, 1 << 20).unwrap());
        let document = Document::start();
        let thing = Arc::new(Subscription::new(&document, Some(Arc::clone(&store))));
        let latest = RETAINED as u64 + 1;
        apply(&document, 1, latest).await;

        // From the start, with nothing yet, and from a version to come.
        let mut handles = vec![];
        for since in [Some(0), None, Some(latest + 1)] {
            let (socket, mut client) = pipe(16);
            let running = run(&thing, socket, &ShutdownToken::new(), GRACE);
            client.subscribe(since);
            let snapshot = client.next().await;
            assert_eq!(snapshot["type"], "snapshot", "{since:?}");
            assert_eq!(snapshot["version"], latest, "{since:?}");
            handles.push(snapshot["handle"].clone());
            drop(client);
            within(running).await.unwrap();
        }
        assert!(
            handles.iter().all(|handle| *handle == handles[0]),
            "one content"
        );

        // The content, which every session may read through the document.
        let handle = Handle::from_hex(handles[0].as_str().unwrap().as_bytes()).unwrap();
        let read = store
            .read(&handle, |document| document == DOCUMENT)
            .unwrap();
        let content: Content = serde_json::from_slice(&read.unwrap()).unwrap();
        assert_eq!(
            (content.topic, content.version.get()),
            (Topic::Scene, latest)
        );
        assert_eq!(content.jobs, None, "no job runs: as a 0.1.0 core's");
        let entities: Vec<Entity> = document
            .snapshot()
            .entities()
            .map(|e| Entity::clone(e))
            .collect();
        assert_eq!(content.entities, entities);

        // Then the changes after it.
        let (socket, mut client) = pipe(16);
        let running = run(&thing, socket, &ShutdownToken::new(), GRACE);
        client.subscribe(Some(0));
        assert_eq!(client.next().await["type"], "snapshot");
        let more = apply(&document, latest + 1, latest + 1).await;
        assert_eq!(changes_of(&client.next().await), more);
        drop(client);
        within(running).await.unwrap();
    }

    #[tokio::test]
    async fn a_jobs_finish_is_never_missed_by_a_subscriber() {
        let folder = Folder(std::env::temp_dir().join(format!(
            "tetera2-server-subscription-jobs-{}",
            std::process::id()
        )));
        let store = Arc::new(Store::open(&folder.0, 1 << 20).unwrap());
        let document = Document::start();
        let thing = Arc::new(Subscription::new(&document, Some(Arc::clone(&store))));
        let (socket, mut following) = pipe(16);
        let first = run(&thing, socket, &ShutdownToken::new(), GRACE);
        following.subscribe(Some(0));
        assert_eq!(changes_of(&following.next().await), []);
        let (finish, finished) = oneshot::channel();
        let work = async move { finished.await.map_err(|e| e.to_string()) };
        let start = command("import".into(), vec![]);
        let asked = serde_json::json!("work");
        let started = document.run_job(start, asked, work).await.unwrap();
        assert_eq!(
            changes_of(&following.next().await),
            [(*started.change).clone()]
        );

        // Another joins as it runs: its snapshot lists the job.
        let (socket, mut joining) = pipe(16);
        let second = run(&thing, socket, &ShutdownToken::new(), GRACE);
        joining.subscribe(None);
        let snapshot = joining.next().await;
        assert_eq!(snapshot["type"], "snapshot", "{snapshot}");
        let handle = Handle::from_hex(snapshot["handle"].as_str().unwrap().as_bytes()).unwrap();
        let read = store.read(&handle, |document| document == DOCUMENT);
        let content: Content = serde_json::from_slice(&read.unwrap().unwrap()).unwrap();
        let id = started.job().unwrap();
        let running = Job {
            id,
            status: JobStatus::Running,
            reason: None,
        };
        assert_eq!(content.jobs, Some(vec![running]));

        // Its finish reaches both.
        finish.send(vec![marker()]).unwrap();
        let completed = changes_of(&following.next().await);
        assert_eq!(changes_of(&joining.next().await), completed);
        let status = completed[0].job.as_ref().map(|job| (job.id, job.status));
        assert_eq!(status, Some((id, JobStatus::Completed)));
        drop((following, joining));
        within(first).await.unwrap();
        within(second).await.unwrap();
    }

    #[tokio::test]
    async fn the_client_that_falls_behind_is_sent_resync_and_the_others_arent_touched() {
        let document = Document::start();
        let thing = Arc::new(Subscription::new(&document, None));
        let shutdown = ShutdownToken::new();
        // A client that reads, one that stops until it's sent resync, and one that never reads
        // again, given no time to end.
        let (reading, mut keeping_up) = pipe(2 * RETAINED + 16);
        let (stalled, mut behind) = pipe(1);
        let (frozen, mut never) = pipe(1);
        let running = [
            run(&thing, reading, &shutdown, GRACE),
            run(&thing, stalled, &shutdown, GRACE),
            run(&thing, frozen, &shutdown, Duration::ZERO),
        ];
        for client in [&keeping_up, &behind, &never] {
            client.subscribe(Some(0));
        }
        let up_to_date = json!({"type": "changes", "changes": []});
        assert_eq!(behind.tried().await, up_to_date);
        assert_eq!(never.tried().await, up_to_date);
        // Room for one message, the first: change 1's waits.
        apply(&document, 1, 1).await;
        assert_eq!(behind.tried().await["changes"][0]["version"], 1);
        assert_eq!(never.tried().await["changes"][0]["version"], 1);

        // Change 1 is no longer retained once the next RETAINED are applied.
        let last = RETAINED as u64 + 1;
        apply(&document, 2, last).await;
        assert_eq!(behind.tried().await, json!({"type": "resync"}));
        assert_eq!(behind.next().await, up_to_date);
        assert_eq!(behind.next().await, json!({"type": "resync"}));
        assert_eq!(behind.next().await, "close 1000 resync");
        assert_eq!(never.tried().await, json!({"type": "resync"}));
        let [keeping, stalled, frozen] = running;
        within(stalled).await.unwrap();
        within(frozen).await.unwrap();

        // The one that reads has each change, in order, and no resync.
        assert_eq!(keeping_up.next().await, up_to_date);
        let mut versions = vec![];
        while versions.last() != Some(&last) {
            let message = keeping_up.next().await;
            versions.extend(
                changes_of(&message)
                    .iter()
                    .map(|change| change.version.get()),
            );
        }
        assert_eq!(versions, (1..=last).collect::<Vec<u64>>());
        shutdown.shut_down();
        assert_eq!(keeping_up.next().await, "close 1001 the core is stopping");
        within(keeping).await.unwrap();
    }

    #[tokio::test]
    async fn what_isnt_one_subscribe_is_refused_and_the_socket_closed() {
        let document = Document::start();
        let thing = Arc::new(Subscription::new(&document, None));
        let unsupported = json!({
            "type": "error",
            "code": "unsupported-protocol",
            "message": "this core speaks 0.1",
            "supported": ["0.1"],
        });
        for (sent, code) in [
            (Received::Text("subscribe".into()), "invalid-message"),
            (Received::Binary, "invalid-message"),
            (
                Received::Text(
                    r#"{"type":"subscribe","topic":"telemetry","protocol":"0.1"}"#.into(),
                ),
                "invalid-message",
            ),
            (
                Received::Text(
                    r#"{"type":"subscribe","topic":"scene","since":-1,"protocol":"0.1"}"#.into(),
                ),
                "invalid-message",
            ),
            (
                Received::Text(r#"{"type":"subscribe","topic":"scene"}"#.into()),
                "invalid-message",
            ),
            (
                Received::Text(r#"{"type":"subscribe","topic":"scene","protocol":"0.2"}"#.into()),
                "unsupported-protocol",
            ),
            // Its protocol is read first: a newer minor's subscribe can be anything.
            (
                Received::Text(r#"{"type":"follow","protocol":"1.0"}"#.into()),
                "unsupported-protocol",
            ),
        ] {
            let about = format!("{sent:?}");
            let (socket, mut client) = pipe(16);
            let running = run(&thing, socket, &ShutdownToken::new(), GRACE);
            client.send.send(sent).unwrap();
            let error = client.next().await;
            assert_eq!(error["code"], code, "{about}");
            if code == "unsupported-protocol" {
                assert_eq!(error, unsupported, "{about}");
            }
            assert_eq!(client.next().await, "close 1008 refused", "{about}");
            within(running).await.unwrap();
        }

        // Without a content store, as in the contracts' server, no snapshot.
        let (socket, mut client) = pipe(16);
        let running = run(&thing, socket, &ShutdownToken::new(), GRACE);
        client.subscribe(None);
        assert_eq!(client.next().await, "close 1011 can't make a snapshot");
        within(running).await.unwrap();

        // A second message, even another subscribe.
        let (socket, mut client) = pipe(16);
        let running = run(&thing, socket, &ShutdownToken::new(), GRACE);
        client.subscribe(Some(0));
        client.subscribe(Some(0));
        assert_eq!(client.next().await["type"], "changes");
        let error = client.next().await;
        assert_eq!(error["code"], "invalid-message");
        assert_eq!(client.next().await, "close 1008 refused");
        within(running).await.unwrap();
    }
}
