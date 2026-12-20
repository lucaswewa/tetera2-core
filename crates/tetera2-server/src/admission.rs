//! Who a client of the core's WebSockets is: the subscription's and the data socket's. teta-wot
//! checks the token in the upgrade request, or, without one, as from a browser, which can't set
//! a WebSocket's headers, leaves it to the socket's first message, `{"authorization": "Bearer …"}`.

use std::time::Duration;

use teta_wot::Principal;
use teta_wot::http::axum::Extension;
use teta_wot::http::axum::extract::ws::WebSocket;
use teta_wot::http::{FirstMessageAuth, ShutdownToken};

/// How long what ends a socket may take to send, with the close after it: a client that has
/// stopped reading never takes them.
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// Who the client is: checked with the upgrade request, or to be, with its first message.
pub enum Admission {
    Checked(Principal),
    Deferred(FirstMessageAuth),
}

impl Admission {
    /// The upgrade request's, in its handler: its session, unless its first message is to say.
    pub fn of(deferred: Option<Extension<FirstMessageAuth>>) -> Admission {
        match deferred {
            Some(Extension(deferred)) => Admission::Deferred(deferred),
            None => Admission::Checked(Principal::current()),
        }
    }

    /// The client, once it's authenticated: none if its first message doesn't, or if the server
    /// stops first. teta-wot closes a socket it refuses.
    pub async fn principal(
        self,
        socket: &mut WebSocket,
        shutdown: &ShutdownToken,
    ) -> Option<Principal> {
        match self {
            Admission::Checked(principal) => Some(principal),
            Admission::Deferred(deferred) => tokio::select! {
                checked = deferred.authenticate(socket) => checked,
                () = shutdown.cancelled() => None,
            },
        }
    }
}
