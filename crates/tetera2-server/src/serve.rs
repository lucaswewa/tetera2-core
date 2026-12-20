//! Serving the core with teta-wot, in either mode, until it's asked to stop or to restart.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use teta_wot::http::axum::middleware::from_fn_with_state;
use teta_wot::server::{Cors, Hosts, Security, ThingServer};
use tetera2_content::Store;
use tetera2_document::Document;
use tetera2_things::{API_VERSION, System};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use crate::content::Content;
use crate::data;
use crate::sessions::Sessions;
use crate::subscription::Subscription;
use crate::web_root::{self, WebRoot};

/// The exit code that asks a supervisor to start the server again (tetera2's ADR-0004):
/// `EX_TEMPFAIL`.
pub const RESTART: u8 = 75;

/// How the server stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// As it was asked to: stdin closed, or Ctrl-C.
    Asked,
    /// To be started again: [`Restart::ask`].
    Restart,
}

impl Stopped {
    /// Its exit code: 0, or [`RESTART`].
    pub fn code(self) -> u8 {
        match self {
            Stopped::Asked => 0,
            Stopped::Restart => RESTART,
        }
    }
}

/// Asks the server to stop and exit with [`RESTART`]. Nothing asks for a restart yet: the
/// `system` Thing will, through an action.
#[derive(Debug, Clone, Default)]
pub struct Restart {
    asked: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl Restart {
    /// Asks for a restart.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the `system` Thing will ask for restarts")
    )]
    pub fn ask(&self) {
        self.asked.store(true, Ordering::SeqCst);
        // One waiter, `serve`'s; the permit is kept if it isn't waiting yet.
        self.notify.notify_one();
    }

    /// Whether a restart was asked for.
    fn is_asked(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }

    /// Completes when a restart is asked for.
    async fn asked(&self) {
        if !self.is_asked() {
            self.notify.notified().await;
        }
    }
}

/// The API's title, in the OpenAPI document and the API's docs pages.
pub const API_TITLE: &str = "tetera2-core";

/// The desktop app's page (tetera2's ADR-0004): the one origin whose pages may use the server
/// from a browser, besides the server's own.
pub const DESKTOP_ORIGIN: &str = "http://tauri.localhost";

/// What the server is built with.
pub struct Options {
    /// How long it waits for requests in progress when it stops.
    pub grace: Duration,
    /// The token of the desktop app's session, which every interaction needs, as a bearer token
    /// ([`crate::sessions`]). Without one, none is asked for, and every client is the anonymous
    /// session.
    pub token: Option<String>,
    /// A folder served at `/`.
    pub web_root: Option<WebRoot>,
    /// The names a request's `Host` may give ([`crate::hosts`]).
    pub hosts: Hosts,
    /// The content store, which `/data/{hash}` serves ([`data`]), and where the subscription's
    /// snapshots go. Without one, there is no such route, and no snapshot: the contracts need
    /// neither.
    pub store: Option<Arc<Store>>,
    /// The document, which the `document` Thing's commands change: replayed from its journal,
    /// or for the contracts, in memory alone.
    pub document: Document,
}

/// The core's server: its Things and its own routes, and around them, outermost first,
///
/// 1. teta-wot's `Host` check: a request that names another host than the server's is refused
///    with 421, whatever it asks for ([`crate::hosts`]);
/// 2. teta-wot's CORS, for [`DESKTOP_ORIGIN`] and the server's own pages only. It answers their
///    preflights itself. Another origin's preflight is refused with 400, and its other requests
///    with 403, so that a page can't even send what it couldn't read. A request without an
///    `Origin`, from a program rather than a page, passes;
/// 3. the web root, if there is one, for what the Things don't find ([`web_root`]);
/// 4. the core's own routes, `/data/{hash}` ([`data`]), and in a build for the tests, `/testing/`
///    (`crate::testing`). teta-wot checks the token in front of them;
/// 5. the Things, which check the token route by route. Their descriptions, the directory and
///    the API's docs stay public, so that clients can learn what to send.
///
/// The `document` Thing's commands go to the writer of [`Options::document`], whose jobs the
/// `jobs` Thing lists, and which the `subscription` Thing's clients follow. The `content` Thing's
/// clients fetch the store's content on sockets of their own, and upload files into it, which
/// their `import` commands read.
pub fn server(options: Options) -> Result<ThingServer, String> {
    let sessions = Sessions::default();
    let subscription = Subscription::new(&options.document, options.store.clone());
    let content = Content::new(options.store.clone(), sessions.clone());
    let uploads = content.uploads();
    let mut builder = ThingServer::builder()
        // The API's version, not the release's: the contracts change only when the API does.
        .api_info(API_TITLE, API_VERSION)
        .shutdown_grace(options.grace)
        .hosts(options.hosts)
        .cors(Cors::origins([DESKTOP_ORIGIN]))
        .thing("system", System::default())
        .thing("document", tetera2_things::Document::default())
        .thing("jobs", tetera2_things::Jobs::new(&options.document))
        .thing("subscription", subscription)
        .thing("content", content)
        .service(Arc::new(options.document));
    if let Some(uploads) = uploads {
        builder = builder.service(uploads);
    }
    if let Some(token) = options.token {
        sessions.add(&token);
        // teta-wot checks requests with the authenticator, the sessions. Its `security` still
        // describes the token in the OpenAPI document, which takes it from there alone.
        builder = builder
            .security(Security::bearer(token))
            .authenticator(sessions.clone());
        #[cfg(feature = "testing")]
        if let Some(store) = &options.store {
            builder = builder.merge(crate::testing::routes(Arc::clone(store), sessions.clone()));
        }
    }
    if let Some(store) = options.store {
        builder = builder.merge(data::routes(store, sessions));
    }
    if let Some(root) = options.web_root {
        builder = builder.layer(from_fn_with_state(Arc::new(root), web_root::serve));
    }
    builder
        .build()
        .map_err(|e| format!("can't build the server: {e}"))
}

/// Serves on `listener` until `stop` completes or a restart is asked for, then shuts down
/// gracefully.
pub async fn serve(
    server: ThingServer,
    listener: TcpListener,
    stop: impl Future<Output = ()> + Send + 'static,
    restart: Restart,
) -> Result<Stopped, String> {
    let asked = restart.clone();
    let shutdown = async move {
        tokio::select! {
            () = stop => {}
            () = asked.asked() => tracing::info!("stopping to be started again, as asked"),
        }
    };
    server
        .serve_with_listener(listener, shutdown)
        .await
        .map_err(|e| e.to_string())?;
    Ok(if restart.is_asked() {
        Stopped::Restart
    } else {
        Stopped::Asked
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn loopback() -> TcpListener {
        TcpListener::bind("127.0.0.1:0").await.unwrap()
    }

    fn server() -> ThingServer {
        super::server(Options {
            grace: Duration::from_secs(1),
            token: None,
            web_root: None,
            hosts: Hosts::loopback(),
            store: None,
            document: Document::start(),
        })
        .unwrap()
    }

    #[tokio::test]
    async fn stopping_as_asked_exits_with_0() {
        let stopped = serve(server(), loopback().await, async {}, Restart::default()).await;
        assert_eq!(stopped, Ok(Stopped::Asked));
        assert_eq!(Stopped::Asked.code(), 0);
    }

    #[tokio::test]
    async fn a_restart_exits_with_75() {
        let restart = Restart::default();
        let serving = tokio::spawn(serve(
            server(),
            loopback().await,
            std::future::pending(),
            restart.clone(),
        ));
        restart.ask();
        let stopped = serving.await.unwrap();
        assert_eq!(stopped, Ok(Stopped::Restart));
        assert_eq!(Stopped::Restart.code(), 75);
    }
}
