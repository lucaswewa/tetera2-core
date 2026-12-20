//! The data socket, `GET /content/socket`: a WebSocket on which a client asks for content by its
//! handle, cancels what it no longer wants, and gets it back (tetera2's ADR-0002, decisions 1 and
//! 5; tetera2-protocol's `docs/protocol.md`, The data socket).
//!
//! - **The `content` Thing's one endpoint,** so that teta-wot checks the token as for the
//!   subscription: in the upgrade request or, from a browser, in the first message
//!   ([`Admission`]).
//! - **A socket a client, apart from the subscription's,** so that bulk bytes never hold up a
//!   change, and on tasks of its own: the connection's, and the blocking pool's to read each
//!   content and frame it. No command waits for them.
//! - **Each message is one binary frame:** the client's requests and cancellations, the core's
//!   responses.
//! - **A queue a connection:** the highest priority first, and of equal ones the earliest. The
//!   next is chosen among all the requests that have come, and one is read and sent at a time,
//!   while the client's frames are taken.
//! - **A cancellation** answers `cancelled` a request whose content isn't being sent yet, ahead
//!   of any content, which is then never sent. A request being sent, or answered already, is
//!   passed over, as is an id the client never asked for.
//! - **The read check is the store's,** request by request: content the session may not read is
//!   `not-found`, as is content the core hasn't. Content it can't read is `failed`.
//! - **The socket is closed** on a frame it can't read, or a request whose id is in flight
//!   (1002); a text message (1003); more than [`IN_FLIGHT`] requests in flight (1008); and at a
//!   stop (1001).
//!
//! The Thing's other endpoint is for uploads, `POST /content/upload` ([`upload`](crate::upload)).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{FutureExt, SinkExt, StreamExt};
use teta_wot::http::axum::Extension;
use teta_wot::http::axum::body::Bytes;
use teta_wot::http::axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use teta_wot::http::{Endpoint, FirstMessageAuth, ShutdownToken};
use teta_wot::{EndpointSpec, Thing, ThingDefinition};
use tetera2_content::{DocumentId, Handle, Store};
use tetera2_protocol::data::{ClientFrame, Request, Response, Status};
use tetera2_things::{ANONYMOUS, Uploads};

use crate::admission::{Admission, CLOSE_TIMEOUT};
use crate::sessions::Sessions;

/// The most a client's message may be: a request, a cancellation, or the token before them.
const MESSAGE: usize = 64 << 10;

/// The most requests a client may have in flight. Past it, its socket is closed.
pub const IN_FLIGHT: usize = 65_536;

/// The `content` Thing: the WebSocket on which clients fetch content, and its uploads.
pub struct Content {
    /// Where content is read from. None in the contracts' server alone, which serves nothing:
    /// every request is `not-found` there.
    source: Option<Arc<dyn Source>>,
    /// The uploads, put in the same store, or none.
    uploads: Option<Arc<Uploads>>,
    sessions: Sessions,
}

impl Thing for Content {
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
            "Fetch content by its handle: a WebSocket of tetera2-protocol's binary frames, on \
             which a client sends requests and cancellations and is answered the highest \
             priority first. The token goes in the upgrade request's `Authorization` header or, \
             from a browser, in the first message, `{\"authorization\": \"Bearer …\"}`.",
        )
        .into();
        ThingDefinition::new("Content")
            .description(
                "Clients fetch content by its handle on a socket of their own, by priority, and \
                 cancel what they no longer want. They upload files as content, which a command \
                 then commits.",
            )
            .endpoint(socket.websocket())
            .endpoint(crate::upload::endpoint())
    }
}

/// Serves a client's socket, once it's authenticated.
async fn serve(
    mut socket: WebSocket,
    thing: Arc<Content>,
    shutdown: ShutdownToken,
    admission: Admission,
) {
    let Some(principal) = admission.principal(&mut socket, &shutdown).await else {
        return;
    };
    let session = principal.id().map(str::to_owned);
    let (mut outgoing, mut incoming) = socket.split();
    let session = session.as_deref();
    thing
        .run(
            &mut outgoing,
            &mut incoming,
            &shutdown,
            session,
            CLOSE_TIMEOUT,
        )
        .await;
}

/// Where content is read from: the content store, or a test's.
pub(crate) trait Source: Send + Sync {
    /// The content that `handle` names, if a document in `readable` refers to it: the store's
    /// read check ([`Store::read`]). It blocks.
    fn read(
        &self,
        handle: &Handle,
        readable: &BTreeSet<DocumentId>,
    ) -> Result<Option<Arc<[u8]>>, String>;
}

impl Source for Store {
    fn read(
        &self,
        handle: &Handle,
        readable: &BTreeSet<DocumentId>,
    ) -> Result<Option<Arc<[u8]>>, String> {
        Store::read(self, handle, |document| readable.contains(&document))
            .map_err(|e| e.to_string())
    }
}

/// What the data socket sends on: the half of axum's WebSocket, or a test's.
pub(crate) trait Outgoing: Send {
    /// Sends `frame`: `true` once the connection has taken it, `false` if it's gone.
    fn send(&mut self, frame: Vec<u8>) -> impl Future<Output = bool> + Send;
    /// Closes the socket with `code`, saying why.
    fn close(&mut self, code: u16, reason: String) -> impl Future<Output = ()> + Send;
}

/// What it reads the client's frames from.
pub(crate) trait Incoming: Send {
    /// The client's next message.
    fn recv(&mut self) -> impl Future<Output = Received> + Send;
}

/// What a client sent.
#[derive(Debug)]
pub(crate) enum Received {
    Binary(Bytes),
    Text,
    /// Nothing more: it closed the socket, or the connection is lost.
    Gone,
}

impl Outgoing for SplitSink<WebSocket, Message> {
    async fn send(&mut self, frame: Vec<u8>) -> bool {
        SinkExt::send(self, Message::Binary(frame.into()))
            .await
            .is_ok()
    }

    async fn close(&mut self, code: u16, reason: String) {
        let close = CloseFrame {
            code,
            reason: reason.into(),
        };
        let _ = SinkExt::send(self, Message::Close(Some(close))).await;
    }
}

impl Incoming for SplitStream<WebSocket> {
    async fn recv(&mut self) -> Received {
        loop {
            return match self.next().await {
                Some(Ok(Message::Binary(bytes))) => Received::Binary(bytes),
                Some(Ok(Message::Text(_))) => Received::Text,
                // Answered by tungstenite.
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(Message::Close(_)) | Err(_)) | None => Received::Gone,
            };
        }
    }
}

/// How a connection ended.
#[derive(Debug, PartialEq)]
enum Ended {
    /// The client went.
    Gone,
    /// The client sent what the socket can't take: the close's code, and why.
    Refused(u16, String),
    /// The server is stopping.
    Stopping,
}

/// A request's place in the queue: by its priority, the highest first, then by when it came.
type Place = (Reverse<u32>, u64);

/// A connection's requests in flight, each from when it comes until its response is sent.
#[derive(Default)]
struct Requests {
    /// Their ids.
    in_flight: HashSet<u32>,
    /// Those queued, by their places.
    queued: BTreeMap<Place, Request>,
    /// The place of each one queued, by its id.
    places: HashMap<u32, Place>,
    /// How many have come: the next one's place among equals.
    count: u64,
    /// Responses ready, sent ahead of any content: those of requests cancelled while queued.
    answers: VecDeque<(u32, Vec<u8>)>,
}

/// What to send next.
enum Next {
    /// A response ready: its request's id, and its frame.
    Answer(u32, Vec<u8>),
    /// A request whose content is to be read.
    Request(Request),
}

impl Requests {
    /// Takes a message the client sent. `reading` is the request whose content is being read, if
    /// one is: `true` if the message cancels it.
    fn take(&mut self, received: Received, reading: Option<u32>) -> Result<bool, Ended> {
        let bytes = match received {
            Received::Binary(bytes) => bytes,
            Received::Text => {
                let why = "a text message: the data socket takes binary frames".into();
                return Err(Ended::Refused(1003, why));
            }
            Received::Gone => return Err(Ended::Gone),
        };
        match ClientFrame::decode(&bytes) {
            Ok(ClientFrame::Request(request)) => self.push(request).map(|()| false),
            Ok(ClientFrame::Cancel(cancel)) => {
                if let Some(place) = self.places.remove(&cancel.id) {
                    let request = self.queued.remove(&place).expect("each place is queued");
                    let answer = empty(&request, Status::Cancelled);
                    self.answers.push_back((request.id, answer));
                }
                // Otherwise it's being read, being sent or answered, or it was never asked for.
                Ok(reading == Some(cancel.id))
            }
            Err(error) => Err(Ended::Refused(
                1002,
                format!("can't read a frame: {}", error.code()),
            )),
        }
    }

    /// Queues `request`.
    fn push(&mut self, request: Request) -> Result<(), Ended> {
        if self.in_flight.contains(&request.id) {
            let why = format!("a request whose id is in flight: {}", request.id);
            return Err(Ended::Refused(1002, why));
        }
        if self.in_flight.len() >= IN_FLIGHT {
            let why = format!("more than {IN_FLIGHT} requests in flight");
            return Err(Ended::Refused(1008, why));
        }
        self.in_flight.insert(request.id);
        let place = (Reverse(request.priority), self.count);
        self.count += 1;
        self.queued.insert(place, request);
        self.places.insert(request.id, place);
        Ok(())
    }

    /// What to send next: a response ready, then the first request queued.
    fn next(&mut self) -> Option<Next> {
        if let Some((id, frame)) = self.answers.pop_front() {
            return Some(Next::Answer(id, frame));
        }
        let (_, request) = self.queued.pop_first()?;
        self.places.remove(&request.id);
        Some(Next::Request(request))
    }
}

impl Content {
    /// The data socket of `store`'s content, for the documents each of `sessions` may read, and
    /// its uploads.
    pub fn new(store: Option<Arc<Store>>, sessions: Sessions) -> Content {
        Content {
            source: store.clone().map(|store| store as Arc<dyn Source>),
            uploads: store.map(|store| Arc::new(Uploads::new(store))),
            sessions,
        }
    }

    /// Its uploads, which the commands read: none without a store.
    pub fn uploads(&self) -> Option<Arc<Uploads>> {
        self.uploads.clone()
    }

    /// Serves the session's connection until the client goes or is refused, or the server
    /// stops; then closes it, within `grace`.
    async fn run(
        &self,
        outgoing: &mut impl Outgoing,
        incoming: &mut impl Incoming,
        shutdown: &ShutdownToken,
        session: Option<&str>,
        grace: Duration,
    ) {
        let Err(ended) = self.answer(outgoing, incoming, shutdown, session).await;
        let (code, reason) = match ended {
            Ended::Gone => return,
            Ended::Refused(code, why) => {
                let session = session.unwrap_or(ANONYMOUS);
                tracing::info!("closing the data socket of {session}: {why}");
                (code, why)
            }
            Ended::Stopping => (1001, "the core is stopping".to_owned()),
        };
        let _ = tokio::time::timeout(grace, outgoing.close(code, reason)).await;
    }

    /// Answers the client's requests, one at a time.
    async fn answer(
        &self,
        outgoing: &mut impl Outgoing,
        incoming: &mut impl Incoming,
        shutdown: &ShutdownToken,
        session: Option<&str>,
    ) -> Result<Infallible, Ended> {
        let mut requests = Requests::default();
        loop {
            // The frames that have come, so that the next is chosen among all the requests sent.
            while let Some(received) = incoming.recv().now_or_never() {
                requests.take(received, None)?;
            }
            let (id, frame) = match requests.next() {
                Some(Next::Answer(id, frame)) => (id, frame),
                Some(Next::Request(request)) => {
                    let response = self.respond(request, session, incoming, &mut requests);
                    let frame = tokio::select! {
                        biased;
                        () = shutdown.cancelled() => return Err(Ended::Stopping),
                        frame = response => frame?,
                    };
                    (request.id, frame)
                }
                None => {
                    tokio::select! {
                        biased;
                        () = shutdown.cancelled() => return Err(Ended::Stopping),
                        received = incoming.recv() => {
                            requests.take(received, None)?;
                        }
                    }
                    continue;
                }
            };
            // In flight until it's sent: until then, a request with its id is refused.
            let mut sending = pin!(outgoing.send(frame));
            loop {
                tokio::select! {
                    biased;
                    () = shutdown.cancelled() => return Err(Ended::Stopping),
                    received = incoming.recv() => {
                        requests.take(received, None)?;
                    }
                    sent = &mut sending => {
                        if sent {
                            break;
                        }
                        return Err(Ended::Gone);
                    }
                }
            }
            requests.in_flight.remove(&id);
        }
    }

    /// The response to `request`, read while the client's frames are taken: `cancelled` if one of
    /// them cancels it.
    async fn respond(
        &self,
        request: Request,
        session: Option<&str>,
        incoming: &mut impl Incoming,
        requests: &mut Requests,
    ) -> Result<Vec<u8>, Ended> {
        let mut reading = pin!(self.read(request, session));
        let mut cancelled = false;
        let frame = loop {
            tokio::select! {
                biased;
                received = incoming.recv() => {
                    cancelled |= requests.take(received, Some(request.id))?;
                }
                frame = &mut reading => break frame,
            }
        };
        Ok(if cancelled {
            empty(&request, Status::Cancelled)
        } else {
            frame
        })
    }

    /// The response to `request`: its content, if the session may read it, read and framed on
    /// the blocking pool.
    async fn read(&self, request: Request, session: Option<&str>) -> Vec<u8> {
        let Some(source) = self.source.clone() else {
            return empty(&request, Status::NotFound);
        };
        let readable = self.sessions.documents(session);
        let framed =
            tokio::task::spawn_blocking(move || match source.read(&request.handle, &readable)? {
                Some(content) => {
                    let response = Response {
                        id: request.id,
                        status: Status::Ok,
                        handle: request.handle,
                        content: &content,
                    };
                    response.encode().map_err(|e| e.to_string())
                }
                None => Ok(empty(&request, Status::NotFound)),
            })
            .await;
        let why = match framed {
            Ok(Ok(frame)) => return frame,
            Ok(Err(why)) => why,
            Err(e) => e.to_string(),
        };
        tracing::error!("can't send {}: {why}", request.handle);
        empty(&request, Status::Failed)
    }
}

/// The frame of `request`'s response without content: `status`.
fn empty(request: &Request, status: Status) -> Vec<u8> {
    let response = Response {
        id: request.id,
        status,
        handle: request.handle,
        content: &[],
    };
    response
        .encode()
        .expect("a response without content is a frame")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use tetera2_protocol::data::Cancel;
    use tokio::sync::mpsc;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::sessions::DOCUMENT;

    /// Long enough that a test never waits on it: each waits for what it expects instead.
    const GRACE: Duration = Duration::from_secs(60);

    /// How long a test waits for what it expects before it fails.
    const FAIL_AFTER: Duration = Duration::from_secs(10);

    /// What `future` gives, unless it takes longer than [`FAIL_AFTER`].
    async fn within<T>(future: impl Future<Output = T>) -> T {
        let ended = tokio::time::timeout(FAIL_AFTER, future).await;
        ended.unwrap_or_else(|_| panic!("nothing within {FAIL_AFTER:?}"))
    }

    /// What the core sent.
    #[derive(Debug)]
    enum Sent {
        Frame(Vec<u8>),
        Close(u16, String),
    }

    /// The core's end of a socket of the test's own. What it sends goes in a channel with room
    /// for so many, which a client that doesn't read fills; each frame also goes to `tried` as
    /// its send starts.
    struct Out {
        tried: mpsc::UnboundedSender<Vec<u8>>,
        sent: mpsc::Sender<Sent>,
    }

    /// What the client sends, to the core.
    struct In(mpsc::UnboundedReceiver<Received>);

    impl Outgoing for Out {
        async fn send(&mut self, frame: Vec<u8>) -> bool {
            let _ = self.tried.send(frame.clone());
            self.sent.send(Sent::Frame(frame)).await.is_ok()
        }

        async fn close(&mut self, code: u16, reason: String) {
            let _ = self.sent.send(Sent::Close(code, reason)).await;
        }
    }

    impl Incoming for In {
        async fn recv(&mut self) -> Received {
            self.0.recv().await.unwrap_or(Received::Gone)
        }
    }

    /// The client's end.
    struct Client {
        tried: mpsc::UnboundedReceiver<Vec<u8>>,
        sent: mpsc::Receiver<Sent>,
        send: mpsc::UnboundedSender<Received>,
        /// The connection's task.
        task: JoinHandle<()>,
    }

    /// A response, as the client reads it: its id, status and content.
    type Answered = (u32, Status, Vec<u8>);

    impl Client {
        /// Asks for `handle`'s content, as the request `id`.
        fn request(&self, id: u32, priority: u32, handle: Handle) {
            self.frame(
                Request {
                    id,
                    priority,
                    handle,
                }
                .encode(),
            );
        }

        /// Cancels the request `id`.
        fn cancel(&self, id: u32) {
            self.frame(Cancel { id }.encode());
        }

        fn frame(&self, bytes: Vec<u8>) {
            self.send.send(Received::Binary(bytes.into())).unwrap();
        }

        /// The next response.
        async fn next(&mut self) -> Answered {
            match within(self.sent.recv()).await.expect("a response") {
                Sent::Frame(frame) => answered(&frame),
                close @ Sent::Close(..) => panic!("{close:?}"),
            }
        }

        /// Waits until the response to `id` starts to be sent.
        async fn sending(&mut self, id: u32) {
            while answered(&within(self.tried.recv()).await.unwrap()).0 != id {}
        }

        /// How the socket is closed, after any responses; then the connection's task ends.
        async fn closed(mut self) -> (u16, String) {
            loop {
                if let Sent::Close(code, why) = within(self.sent.recv()).await.expect("a close") {
                    within(self.task).await.unwrap();
                    return (code, why);
                }
            }
        }
    }

    fn answered(frame: &[u8]) -> Answered {
        let response = Response::decode(frame).unwrap();
        (response.id, response.status, response.content.to_vec())
    }

    /// Serves `thing` to a client of the test's own, with room for `room` frames sent but not
    /// read, as the anonymous session.
    fn connect(thing: &Arc<Content>, room: usize, shutdown: &ShutdownToken) -> Client {
        let (tried, tries) = mpsc::unbounded_channel();
        let (sent, sends) = mpsc::channel(room);
        let (send, received) = mpsc::unbounded_channel();
        let (thing, shutdown) = (Arc::clone(thing), shutdown.clone());
        let task = tokio::spawn(async move {
            let (mut outgoing, mut incoming) = (Out { tried, sent }, In(received));
            let run = thing.run(&mut outgoing, &mut incoming, &shutdown, None, GRACE);
            run.await;
        });
        Client {
            tried: tries,
            sent: sends,
            send,
            task,
        }
    }

    /// A folder of the test's own, removed when this is dropped.
    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A store of the test's own, which keeps nothing in memory, holding `blobs`: each referred
    /// to by the core's document, which every session may read. Their handles.
    fn store(test: &str, blobs: &[Vec<u8>]) -> (Folder, Arc<Store>, Vec<Handle>) {
        let folder = Folder(std::env::temp_dir().join(format!(
            "tetera2-server-content-{test}-{}",
            std::process::id()
        )));
        let store = Arc::new(Store::open(&folder.0, 0).unwrap());
        let handles = blobs
            .iter()
            .map(|blob| {
                let handle = store.put(blob).unwrap();
                store.refer(DOCUMENT, &handle).unwrap();
                handle
            })
            .collect();
        (folder, store, handles)
    }

    /// `n` blobs, each of its own bytes and length.
    fn blobs(n: u8) -> Vec<Vec<u8>> {
        (0..n).map(|n| vec![n; 100 + usize::from(n)]).collect()
    }

    /// The store's, each read held until the test lets it go: `started` says which began.
    struct Held {
        store: Arc<Store>,
        started: mpsc::UnboundedSender<Handle>,
        go: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl Source for Held {
        fn read(
            &self,
            handle: &Handle,
            readable: &BTreeSet<DocumentId>,
        ) -> Result<Option<Arc<[u8]>>, String> {
            let _ = self.started.send(*handle);
            let _ = self.go.lock().unwrap().recv();
            Source::read(&*self.store, handle, readable)
        }
    }

    /// A `content` Thing of `store`'s whose reads each wait for the test.
    struct Holding {
        thing: Arc<Content>,
        starts: mpsc::UnboundedReceiver<Handle>,
        go: std::sync::mpsc::Sender<()>,
    }

    fn holding(store: Arc<Store>) -> Holding {
        let (started, starts) = mpsc::unbounded_channel();
        let (go, gone) = std::sync::mpsc::channel();
        let held = Held {
            store,
            started,
            go: Mutex::new(gone),
        };
        let thing = Arc::new(Content {
            source: Some(Arc::new(held) as Arc<dyn Source>),
            uploads: None,
            sessions: Sessions::default(),
        });
        Holding { thing, starts, go }
    }

    impl Holding {
        /// Waits until the read of `handle` starts.
        async fn started(&mut self, handle: Handle) {
            assert_eq!(within(self.starts.recv()).await, Some(handle));
        }

        /// Lets the read go.
        fn go(&self) {
            self.go.send(()).unwrap();
        }
    }

    #[tokio::test]
    async fn requests_sent_together_are_answered_the_highest_priority_first_then_the_earliest() {
        let blobs = blobs(10);
        let (_folder, store, handles) = store("order", &blobs);
        let thing = Arc::new(Content::new(Some(store), Sessions::default()));
        let mut client = connect(&thing, 16, &ShutdownToken::new());
        let priorities = [3, 1, 4, 1, 5, 9, 2, 6, 5, 3];
        for (id, (priority, handle)) in (1..).zip(priorities.into_iter().zip(handles)) {
            client.request(id, priority, handle);
        }
        let mut order = vec![];
        for _ in 0..10 {
            let (id, status, content) = client.next().await;
            assert_eq!(
                (status, content),
                (Status::Ok, blobs[id as usize - 1].clone())
            );
            order.push(id);
        }
        // 9 and 6, then the two 5s as they came, 4, the two 3s, 2, and the two 1s.
        assert_eq!(order, [6, 8, 5, 9, 3, 1, 10, 7, 2, 4]);
    }

    #[tokio::test]
    async fn a_cancelled_request_is_answered_cancelled_and_its_content_never_sent() {
        let blobs = blobs(6);
        let (_folder, store, h) = store("cancelled", &blobs);
        let mut held = holding(store);
        // Room for one response that isn't read: the next waits.
        let mut client = connect(&held.thing, 1, &ShutdownToken::new());

        // Cancelled while its content is read.
        client.request(1, 1, h[0]);
        held.started(h[0]).await;
        client.cancel(1);
        held.go();
        assert_eq!(client.next().await, (1, Status::Cancelled, vec![]));

        // Cancelled while queued: answered ahead of any content.
        client.request(2, 1, h[1]);
        held.started(h[1]).await;
        client.request(3, 9, h[2]);
        client.request(4, 5, h[3]);
        client.cancel(4);
        held.go();
        assert_eq!(client.next().await, (2, Status::Ok, blobs[1].clone()));
        assert_eq!(client.next().await, (4, Status::Cancelled, vec![]));
        held.started(h[2]).await;
        held.go();
        assert_eq!(client.next().await, (3, Status::Ok, blobs[2].clone()));

        // Being sent, it's sent; an id never asked for is passed over.
        client.request(5, 1, h[4]);
        held.started(h[4]).await;
        held.go();
        client.request(6, 1, h[5]);
        held.started(h[5]).await;
        held.go();
        client.sending(6).await;
        client.cancel(6);
        client.cancel(99);
        client.request(7, 1, h[0]);
        assert_eq!(client.next().await, (5, Status::Ok, blobs[4].clone()));
        assert_eq!(client.next().await, (6, Status::Ok, blobs[5].clone()));
        held.started(h[0]).await;
        held.go();
        assert_eq!(client.next().await, (7, Status::Ok, blobs[0].clone()));
    }

    #[tokio::test]
    async fn content_a_session_may_not_read_is_not_found_as_content_the_core_hasnt() {
        let blobs = blobs(2);
        let (_folder, store, h) = store("not-found", &blobs[..1]);
        // Only another document refers to the second blob.
        let other = store.put(&blobs[1]).unwrap();
        store.refer(DocumentId(7), &other).unwrap();
        let nothing = Handle::from_bytes([7; 32]);
        let thing = Arc::new(Content::new(Some(store), Sessions::default()));
        let mut client = connect(&thing, 16, &ShutdownToken::new());
        client.request(1, 3, h[0]);
        client.request(2, 2, other);
        client.request(3, 1, nothing);
        assert_eq!(client.next().await, (1, Status::Ok, blobs[0].clone()));
        assert_eq!(client.next().await, (2, Status::NotFound, vec![]));
        assert_eq!(client.next().await, (3, Status::NotFound, vec![]));

        // Nor in the contracts' server, without a store.
        let thing = Arc::new(Content::new(None, Sessions::default()));
        let mut client = connect(&thing, 16, &ShutdownToken::new());
        client.request(1, 1, h[0]);
        assert_eq!(client.next().await, (1, Status::NotFound, vec![]));
    }

    #[tokio::test]
    async fn content_the_core_cant_read_is_failed_and_the_socket_carries_on() {
        let blobs = blobs(2);
        let (folder, store, h) = store("failed", &blobs);
        // On disk, the first blob's bytes are no longer the content its handle names.
        let name = h[0].to_string();
        std::fs::write(folder.0.join(&name[..2]).join(&name), b"other bytes").unwrap();
        let thing = Arc::new(Content::new(Some(store), Sessions::default()));
        let mut client = connect(&thing, 16, &ShutdownToken::new());
        client.request(1, 2, h[0]);
        client.request(2, 1, h[1]);
        assert_eq!(client.next().await, (1, Status::Failed, vec![]));
        assert_eq!(client.next().await, (2, Status::Ok, blobs[1].clone()));
    }

    #[tokio::test]
    async fn what_the_socket_cant_take_closes_it() {
        let nothing = Handle::from_bytes([7; 32]);
        let a_response = empty(
            &Request {
                id: 1,
                priority: 1,
                handle: nothing,
            },
            Status::Ok,
        );
        let request = Request {
            id: 1,
            priority: 1,
            handle: nothing,
        }
        .encode();
        let thing = Arc::new(Content::new(None, Sessions::default()));
        let cases = [
            (
                vec![b"not a frame".to_vec()],
                1002,
                "can't read a frame: bad-magic",
            ),
            (vec![a_response], 1002, "can't read a frame: unknown-kind"),
            (
                vec![request.clone(), request],
                1002,
                "a request whose id is in flight: 1",
            ),
        ];
        for (frames, code, why) in cases {
            let client = connect(&thing, 16, &ShutdownToken::new());
            for frame in frames {
                client.frame(frame);
            }
            assert_eq!(client.closed().await, (code, why.to_owned()));
        }

        let client = connect(&thing, 16, &ShutdownToken::new());
        client.send.send(Received::Text).unwrap();
        let why = "a text message: the data socket takes binary frames";
        assert_eq!(client.closed().await, (1003, why.to_owned()));

        // The first read held, so that none is answered.
        let (_folder, store, _) = store("refused", &[]);
        let held = holding(store);
        let client = connect(&held.thing, 16, &ShutdownToken::new());
        for id in 0..=u32::try_from(IN_FLIGHT).unwrap() {
            client.request(id, 1, nothing);
        }
        let why = format!("more than {IN_FLIGHT} requests in flight");
        assert_eq!(client.closed().await, (1008, why));
    }

    #[tokio::test]
    async fn a_stop_closes_the_socket_and_a_client_that_goes_ends_it() {
        let thing = Arc::new(Content::new(None, Sessions::default()));
        let shutdown = ShutdownToken::new();
        let client = connect(&thing, 16, &shutdown);
        shutdown.shut_down();
        let stopping = (1001, "the core is stopping".to_owned());
        assert_eq!(client.closed().await, stopping);

        let client = connect(&thing, 16, &ShutdownToken::new());
        let mut sent = client.sent;
        drop(client.send);
        within(client.task).await.unwrap();
        assert!(sent.try_recv().is_err(), "no close for a client gone");
    }
}
