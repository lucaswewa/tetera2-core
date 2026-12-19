//! `GET /data/{hash}`: content by its handle, for the sessions that may read it (tetera2's
//! ADR-0002, decisions 3 and 8), from the content store in the data root.
//!
//! - **The handle is the path's text** as it was sent, before any `%XX` is decoded: 64 lowercase
//!   hex digits and nothing else (tetera2-protocol's `Handle`), or a 400.
//! - **The read check is the store's** ([`Store::read`]): the content, if a document that the
//!   session may read refers to it. Otherwise a 404, the same whether the core has the content or
//!   not, so that a session can't learn by a hash what the core holds. The web root is never
//!   searched in its place ([`Answered`]).
//! - **Cached as immutable:** a handle names one content for ever, so a client needn't ask for it
//!   twice. `private`, since the answer is the session's: a shared cache keeps none. Its `ETag`
//!   is the handle, and `If-None-Match` with it is a 304, after the read check.
//! - **Managed, the token is checked first,** by teta-wot, as for every route merged into it: a
//!   request without one is a 401.
//! - **The store's disk is read off the async threads.**

use std::path::{Path, PathBuf};
use std::sync::Arc;

use teta_wot::Principal;
use teta_wot::http::axum::Router;
use teta_wot::http::axum::body::{Body, Bytes};
use teta_wot::http::axum::extract::{Request, State};
use teta_wot::http::axum::http::header::{
    CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH,
};
use teta_wot::http::axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use teta_wot::http::axum::response::Response;
use teta_wot::http::axum::routing::get;
use tetera2_content::{Handle, Store};

use crate::sessions::Sessions;
use crate::web_root::Answered;

/// Where content is served, by its handle.
const PATH: &str = "/data/";

/// How many bytes of content the store keeps in memory, besides its disk: 256 MiB.
const MEMORY: usize = 256 << 20;

/// The data root when none is given: `%LOCALAPPDATA%\tetera2\data\`.
pub fn default_root() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|local| !local.is_empty())
        .map(|local| PathBuf::from(local).join("tetera2").join("data"))
        .ok_or_else(|| {
            "LOCALAPPDATA isn't set, so there is no data root: --data-root <folder>".into()
        })
}

/// The content store, in the data root's `content\`.
pub fn open(root: &Path) -> Result<Arc<Store>, String> {
    let folder = root.join("content");
    Store::open(&folder, MEMORY)
        .map(Arc::new)
        .map_err(|e| format!("can't open the content store in {}: {e}", folder.display()))
}

/// What the route serves from.
#[derive(Clone)]
struct Data {
    store: Arc<Store>,
    sessions: Sessions,
}

/// The route, to be merged into the server's.
pub fn routes(store: Arc<Store>, sessions: Sessions) -> Router {
    Router::new()
        .route("/data/{hash}", get(fetch))
        .with_state(Data { store, sessions })
}

/// The content that the path names, if the session may read it.
async fn fetch(State(data): State<Data>, request: Request) -> Response {
    let text = request.uri().path().strip_prefix(PATH).unwrap_or_default();
    let Ok(handle) = Handle::from_hex(text.as_bytes()) else {
        return refused(
            StatusCode::BAD_REQUEST,
            "Not a handle: 64 lowercase hex digits",
        );
    };
    let readable = data.sessions.documents(Principal::current().id());
    let store = Arc::clone(&data.store);
    let read = tokio::task::spawn_blocking(move || {
        store.read(&handle, |document| readable.contains(&document))
    })
    .await;
    match read {
        Ok(Ok(Some(_))) if revalidated(request.headers(), &handle) => {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            cached(response.headers_mut(), &handle);
            response
        }
        Ok(Ok(Some(content))) => found(&handle, content),
        Ok(Ok(None)) => refused(StatusCode::NOT_FOUND, "Not Found"),
        Ok(Err(e)) => {
            tracing::error!("can't read {handle}: {e}");
            refused(StatusCode::INTERNAL_SERVER_ERROR, "Can't read the content")
        }
        Err(e) => {
            tracing::error!("can't read {handle}: {e}");
            refused(StatusCode::INTERNAL_SERVER_ERROR, "Can't read the content")
        }
    }
}

/// The content's answer: its bytes, shared with the store rather than copied.
fn found(handle: &Handle, content: Arc<[u8]>) -> Response {
    let length = content.len();
    let mut response = Response::new(Body::from(Bytes::from_owner(content)));
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    cached(headers, handle);
    response
}

/// What lets a client keep the content for ever, and revalidate it by its handle.
fn cached(headers: &mut HeaderMap, handle: &Handle) {
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=31536000, immutable"),
    );
    if let Ok(tag) = HeaderValue::from_str(&format!("\"{handle}\"")) {
        headers.insert(ETAG, tag);
    }
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
}

/// Whether the request's `If-None-Match` names the content: its handle, weak or strong, or `*`.
fn revalidated(headers: &HeaderMap, handle: &Handle) -> bool {
    let tag = format!("\"{handle}\"");
    headers
        .get_all(IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|given| given == "*" || given.strip_prefix("W/").unwrap_or(given) == tag)
}

/// A refusal, which no cache keeps and the web root doesn't answer in place of.
fn refused(status: StatusCode, detail: &str) -> Response {
    let body = serde_json::json!({ "detail": detail }).to_string();
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.extensions_mut().insert(Answered);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const HANDLE: &str = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";

    fn if_none_match(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(IF_NONE_MATCH, value.parse().unwrap());
        }
        headers
    }

    #[test]
    fn if_none_match_revalidates_by_the_handle_alone() {
        let handle: Handle = HANDLE.parse().unwrap();
        let other = "0".repeat(64);
        for matching in [
            vec![format!("\"{HANDLE}\"")],
            vec![format!("W/\"{HANDLE}\"")],
            vec![format!("\"{other}\", \"{HANDLE}\"")],
            vec![format!("\"{other}\""), format!("\"{HANDLE}\"")],
            vec!["*".to_owned()],
        ] {
            let values: Vec<&str> = matching.iter().map(String::as_str).collect();
            assert!(
                revalidated(&if_none_match(&values), &handle),
                "{matching:?}"
            );
        }
        for not_matching in [
            vec![],
            vec![format!("\"{other}\"")],
            vec![HANDLE.to_owned()],
            vec![format!("\"{}\"", HANDLE.to_uppercase())],
        ] {
            let values: Vec<&str> = not_matching.iter().map(String::as_str).collect();
            assert!(
                !revalidated(&if_none_match(&values), &handle),
                "{not_matching:?}"
            );
        }
    }

    #[test]
    fn a_refusal_is_the_routes_answer_and_kept_by_no_cache() {
        let response = refused(StatusCode::NOT_FOUND, "Not Found");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        assert!(response.extensions().get::<Answered>().is_some());
    }

    #[test]
    fn the_data_root_is_in_local_app_data_by_default() {
        // The test's own process only: Rust's tests share its environment, so the variable is
        // read, not set.
        let root = default_root();
        match std::env::var_os("LOCALAPPDATA").filter(|local| !local.is_empty()) {
            Some(local) => {
                assert_eq!(root, Ok(PathBuf::from(local).join("tetera2").join("data")));
            }
            None => assert!(root.unwrap_err().contains("--data-root")),
        }
    }
}
