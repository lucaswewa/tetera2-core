//! Serving the core with teta-wot, in either mode, until it's asked to stop or to restart.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use teta_wot::server::ThingServer;
use tokio::net::TcpListener;
use tokio::sync::Notify;

use crate::VERSION;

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

/// The core's server, which waits `grace` for requests in progress when it stops. It has no
/// Things yet: the `system` Thing comes next.
pub fn server(grace: Duration) -> Result<ThingServer, String> {
    ThingServer::builder()
        .api_info("tetera2-core", VERSION)
        .shutdown_grace(grace)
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

    #[tokio::test]
    async fn stopping_as_asked_exits_with_0() {
        let server = server(Duration::from_secs(1)).unwrap();
        let stopped = serve(server, loopback().await, async {}, Restart::default()).await;
        assert_eq!(stopped, Ok(Stopped::Asked));
        assert_eq!(Stopped::Asked.code(), 0);
    }

    #[tokio::test]
    async fn a_restart_exits_with_75() {
        let restart = Restart::default();
        let serving = tokio::spawn(serve(
            server(Duration::from_secs(1)).unwrap(),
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
