//! Uploads, `POST /content/upload`: a client puts a file into the core as content, and gets its
//! handle back (tetera2's ADR-0002, rule 2: an upload only creates a blob, and a command then
//! commits it, so the journal stays complete).
//!
//! - **An upload creates a blob and nothing else.** The document isn't touched, and makes no
//!   version. No document refers to the blob, so no session may read it, at `/data/{hash}` or on
//!   the data socket: a command commits what it makes of it.
//! - **It's its session's** ([`Uploads`]): only that session's commands may use it, such as
//!   `import`.
//! - **The answer is its handle,** `{"handle": "…"}`: the same for the same bytes, whoever sent
//!   them first, since putting what the store has writes nothing.
//! - **The `content` Thing's second endpoint,** so that it's in the contracts. Managed, teta-wot
//!   checks the token in its `Authorization` header, which a browser's `fetch` can set.
//! - **At most [`UPLOAD`] bytes.** A body whose `Content-Length` says it's larger is refused with
//!   413 before it's read, and one that runs past it as it's read.
//! - **Put off the async threads:** hashed, written and synced before the answer.

use std::sync::Arc;

use futures_util::StreamExt;
use teta_wot::http::Endpoint;
use teta_wot::http::axum::body::Body;
use teta_wot::http::axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use teta_wot::http::axum::http::{HeaderMap, StatusCode};
use teta_wot::http::axum::response::{IntoResponse, Response};
use teta_wot::{EndpointSpec, Principal};
use tetera2_things::{ANONYMOUS, Uploads};

use crate::content::Content;

/// The most bytes an upload may be: 1 GiB.
pub const UPLOAD: usize = 1 << 30;

/// The endpoint, for the `content` Thing's definition.
pub fn endpoint() -> EndpointSpec<Content> {
    Endpoint::new("post", "upload", |thing: Arc<Content>| {
        move |headers: HeaderMap, body: Body| {
            let uploads = thing.uploads();
            async move { upload(uploads, &headers, body, UPLOAD).await }
        }
    })
    .description(
        "Put a file into the core as content: the body is its bytes, up to 1 GiB, and the answer \
         its handle, `{\"handle\": \"…\"}`. Nothing else changes: no document refers to it, so \
         no session may read it. It's this session's: a command of its own, such as `import`, \
         commits what it makes of it.",
    )
    .into()
}

/// Puts `body` as the request's session's upload, unless it's more than `limit` bytes: the
/// response, with its handle.
async fn upload(
    uploads: Option<Arc<Uploads>>,
    headers: &HeaderMap,
    body: Body,
    limit: usize,
) -> Response {
    let Some(uploads) = uploads else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "the core has no content store",
        )
            .into_response();
    };
    let said = headers
        .get(CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse::<u64>().ok());
    if said.is_some_and(|said| said > limit as u64) {
        return too_large(limit);
    }
    let mut bytes = Vec::new();
    let mut body = body.into_data_stream();
    while let Some(chunk) = body.next().await {
        let Ok(chunk) = chunk else {
            return (StatusCode::BAD_REQUEST, "the upload's body was cut off").into_response();
        };
        if bytes.len() + chunk.len() > limit {
            return too_large(limit);
        }
        bytes.extend_from_slice(&chunk);
    }
    let length = bytes.len();
    let session = Principal::current().id().unwrap_or(ANONYMOUS).to_owned();
    let uploader = session.clone();
    let put = tokio::task::spawn_blocking(move || uploads.put(&uploader, &bytes)).await;
    match put {
        Ok(Ok(handle)) => {
            tracing::info!("put {session}'s upload of {length} bytes as {handle}");
            let answer = serde_json::json!({ "handle": handle.to_string() });
            ([(CONTENT_TYPE, "application/json")], answer.to_string()).into_response()
        }
        Ok(Err(e)) => cant_put(&session, length, &e.to_string()),
        Err(e) => cant_put(&session, length, &e.to_string()),
    }
}

/// The answer to an upload of more than `limit` bytes.
fn too_large(limit: usize) -> Response {
    let why = format!("an upload is at most {limit} bytes");
    (StatusCode::PAYLOAD_TOO_LARGE, why).into_response()
}

/// The answer when the store can't put an upload, which is logged.
fn cant_put(session: &str, length: usize, why: &str) -> Response {
    tracing::error!("can't put {session}'s upload of {length} bytes: {why}");
    (StatusCode::INTERNAL_SERVER_ERROR, "can't put the upload").into_response()
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::path::PathBuf;
    use std::time::Duration;

    use futures_util::stream;
    use teta_wot::http::axum::body::{Bytes, to_bytes};
    use tetera2_content::{Handle, Store};

    use super::*;

    /// A store of the test's own, in a folder removed when this is dropped.
    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Uploads into a store of the test's own.
    fn store(test: &str) -> (Folder, Arc<Uploads>) {
        let folder = Folder(std::env::temp_dir().join(format!(
            "tetera2-server-upload-{test}-{}",
            std::process::id()
        )));
        let store = Arc::new(Store::open(&folder.0, 1 << 20).unwrap());
        (folder, Arc::new(Uploads::new(store)))
    }

    /// What `future` gives, unless it takes longer than 10 s, as a body it shouldn't read does.
    async fn within<T>(future: impl Future<Output = T>) -> T {
        let ended = tokio::time::timeout(Duration::from_secs(10), future).await;
        ended.expect("an answer within 10 s")
    }

    /// The headers of a body that says it's `length` bytes.
    fn length(length: usize) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_LENGTH, length.into());
        headers
    }

    /// A body of `chunks`, which says nothing of its length.
    fn chunks(chunks: Vec<Result<&'static [u8], std::io::Error>>) -> Body {
        Body::from_stream(stream::iter(
            chunks
                .into_iter()
                .map(|chunk| chunk.map(Bytes::from_static)),
        ))
    }

    /// The response's status, and its body as text.
    async fn answered(response: Response) -> (StatusCode, String) {
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    /// Uploads `body`, with `headers`, to `uploads`, at most 8 bytes.
    async fn put(uploads: &Arc<Uploads>, headers: &HeaderMap, body: Body) -> (StatusCode, String) {
        let upload = upload(Some(Arc::clone(uploads)), headers, body, 8);
        within(answered(within(upload).await)).await
    }

    /// What the store's folder holds besides the folder of blobs being written.
    fn blobs(folder: &Folder) -> Vec<String> {
        let entries = std::fs::read_dir(&folder.0).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        names.filter(|name| name != "partial").collect()
    }

    #[tokio::test]
    async fn an_upload_is_put_and_answered_with_its_handle_and_no_session_may_read_it() {
        let (folder, uploads) = store("put");
        let (status, body) = put(&uploads, &length(6), Body::from(b"a mesh".to_vec())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
        let hex = answer["handle"].as_str().unwrap();
        let handle = Handle::from_hex(hex.as_bytes()).unwrap();
        let store = uploads.store();
        assert_eq!(store.get(&handle).unwrap().as_deref(), Some(&b"a mesh"[..]));
        assert_eq!(blobs(&folder), [&hex[..2]]);
        // It's the session's: outside teta-wot, the anonymous one's.
        assert!(uploads.get(ANONYMOUS, &handle).unwrap().is_some());
        assert_eq!(uploads.get("s1", &handle).unwrap(), None);
        let five = length(5);
        let theirs = Principal::new("s1").scope(put(&uploads, &five, Body::from("s1's")));
        let theirs: serde_json::Value = serde_json::from_str(&theirs.await.1).unwrap();
        let theirs = Handle::from_hex(theirs["handle"].as_str().unwrap().as_bytes()).unwrap();
        assert!(uploads.get("s1", &theirs).unwrap().is_some());
        assert_eq!(uploads.get(ANONYMOUS, &theirs).unwrap(), None);

        // No document refers to it, so no session may read it, whatever documents it may.
        assert_eq!(store.read(&handle, |_| true).unwrap(), None);

        // The same bytes again, in chunks: the same handle.
        let again = chunks(vec![Ok(b"a me"), Ok(b"sh")]);
        assert_eq!(
            put(&uploads, &HeaderMap::new(), again).await,
            (status, body)
        );
    }

    #[tokio::test]
    async fn an_upload_past_the_limit_is_refused_before_it_is_read_or_as_it_is() {
        let (folder, uploads) = store("limit");
        let too_large = (
            StatusCode::PAYLOAD_TOO_LARGE,
            "an upload is at most 8 bytes".to_owned(),
        );

        // Its length says so: refused before its body, which never ends, is read.
        let never = Body::from_stream(stream::pending::<Result<Bytes, std::io::Error>>());
        assert_eq!(put(&uploads, &length(9), never).await, too_large);

        // It runs past the limit as it's read.
        let past = chunks(vec![Ok(b"12345"), Ok(b"6789")]);
        assert_eq!(put(&uploads, &HeaderMap::new(), past).await, too_large);
        assert_eq!(blobs(&folder), Vec::<String>::new());

        // At the limit, it's put.
        let at = put(&uploads, &length(8), Body::from(b"12345678".to_vec())).await;
        assert_eq!(at.0, StatusCode::OK, "{at:?}");
    }

    #[tokio::test]
    async fn a_body_cut_off_puts_nothing_and_without_a_store_nothing_is_put() {
        let (folder, uploads) = store("refused");
        let cut = chunks(vec![Ok(b"half"), Err(std::io::Error::other("gone"))]);
        let refused = (
            StatusCode::BAD_REQUEST,
            "the upload's body was cut off".to_owned(),
        );
        assert_eq!(put(&uploads, &HeaderMap::new(), cut).await, refused);
        assert_eq!(blobs(&folder), Vec::<String>::new());

        let none = upload(None, &length(1), Body::from(b"x".to_vec()), 8).await;
        let unavailable = (
            StatusCode::SERVICE_UNAVAILABLE,
            "the core has no content store".to_owned(),
        );
        assert_eq!(answered(none).await, unavailable);
    }
}
