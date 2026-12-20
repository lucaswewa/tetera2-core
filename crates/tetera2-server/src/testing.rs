//! Routes for the tests, built only with the feature `testing`, so never in a release:
//! `cargo xtask release` builds the server without it. They are what C2.1's tests and its "Try
//! it" need before documents and uploads come (C2.2, C2.7). Managed only, so each needs a
//! session's token, as every route does.
//!
//! | Route | What it does | Its answer |
//! |---|---|---|
//! | `POST /testing/sessions` | starts a session, which may read no document | `{"token": "<its bearer token>"}` |
//! | `POST /testing/blobs` | puts the request's body in the content store, in a new document that the calling session may read | `{"handle": "<the content's handle>"}` |

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use teta_wot::Principal;
use teta_wot::http::axum::Router;
use teta_wot::http::axum::body::Bytes;
use teta_wot::http::axum::extract::{DefaultBodyLimit, State};
use teta_wot::http::axum::http::StatusCode;
use teta_wot::http::axum::http::header::CONTENT_TYPE;
use teta_wot::http::axum::response::{IntoResponse, Response};
use teta_wot::http::axum::routing::post;
use tetera2_content::{DocumentId, Store};

use crate::sessions::Sessions;
use crate::token;

/// What the routes change.
#[derive(Clone)]
struct Testing {
    store: Arc<Store>,
    sessions: Sessions,
    /// The last document made.
    documents: Arc<AtomicU64>,
}

/// The routes, to be merged into the server's.
pub fn routes(store: Arc<Store>, sessions: Sessions) -> Router {
    tracing::warn!("serving /testing/: a build with the feature `testing`, for the tests only");
    Router::new()
        .route("/testing/sessions", post(session))
        // As large as a test's blob: the data socket's sends one of 200 MB.
        .route(
            "/testing/blobs",
            post(blob).layer(DefaultBodyLimit::disable()),
        )
        .with_state(Testing {
            store,
            sessions,
            documents: Arc::default(),
        })
}

/// Starts a session: its token.
async fn session(State(testing): State<Testing>) -> Response {
    match token::secret() {
        Ok(token) => {
            testing.sessions.add(&token);
            json(serde_json::json!({ "token": token }))
        }
        Err(why) => (StatusCode::INTERNAL_SERVER_ERROR, why).into_response(),
    }
}

/// Puts the body in a new document that the calling session may read: the content's handle.
async fn blob(State(testing): State<Testing>, body: Bytes) -> Response {
    let Some(session) = Principal::current().id().map(str::to_owned) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let document = DocumentId(testing.documents.fetch_add(1, Ordering::Relaxed) + 1);
    let store = Arc::clone(&testing.store);
    let put = tokio::task::spawn_blocking(move || {
        let handle = store.put(&body)?;
        store.refer(document, &handle).map(|()| handle)
    })
    .await;
    match put {
        Ok(Ok(handle)) => {
            testing.sessions.let_read(&session, document);
            json(serde_json::json!({ "handle": handle.to_string() }))
        }
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

fn json(value: serde_json::Value) -> Response {
    ([(CONTENT_TYPE, "application/json")], value.to_string()).into_response()
}
