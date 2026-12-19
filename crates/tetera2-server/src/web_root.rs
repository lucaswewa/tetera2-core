//! `--web-root <folder>`: a folder served at `/`, for the browser build in tetera2's server bundle
//! (tetera2's ADR-0003).
//!
//! - **The Things come first.** A `GET` or `HEAD` goes to teta-wot, and only if it answers 404 is
//!   the folder searched. So a file never hides an affordance, and the token check is never
//!   skipped: a request that needs the token is refused with 401, not answered by a file.
//! - **A route's own 404 stands,** such as `/data/{hash}`'s for content a session may not read
//!   ([`Answered`]): no file answers in its place.
//! - **The folder's files are public,** as the Thing Descriptions are: a browser loads the page
//!   before it can know a token.
//! - **`/`, and a path ending in `/`,** are that folder's `index.html`.
//! - **Nothing outside the folder** is served: a path with `..`, `.`, an empty segment, `\`, `:` or
//!   a NUL is refused, and the file found must still be inside the folder once links are
//!   resolved.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use teta_wot::http::axum::body::Body;
use teta_wot::http::axum::extract::{Request, State};
use teta_wot::http::axum::http::header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE};
use teta_wot::http::axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use teta_wot::http::axum::middleware::Next;
use teta_wot::http::axum::response::Response;

/// The folder served at `/`.
#[derive(Debug, Clone)]
pub struct WebRoot {
    /// Canonical, so that what is found in it can be compared with it.
    folder: PathBuf,
}

impl WebRoot {
    /// The folder `folder`, which must exist.
    pub fn new(folder: &Path) -> Result<WebRoot, String> {
        let failed = |why: String| format!("can't serve {} at /: {why}", folder.display());
        let folder = folder.canonicalize().map_err(|e| failed(e.to_string()))?;
        if !folder.is_dir() {
            return Err(failed("it isn't a folder".into()));
        }
        Ok(WebRoot { folder })
    }

    /// The file that the URL path `path` names, if there is one.
    pub async fn find(&self, path: &str) -> Option<PathBuf> {
        let path = decoded(path)?;
        let segments: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
        let (name, folders) = segments.split_last()?;
        let mut file = self.folder.clone();
        for segment in folders.iter().chain((!name.is_empty()).then_some(name)) {
            if !allowed(segment) {
                return None;
            }
            file.push(segment);
        }
        if name.is_empty() {
            file.push("index.html");
        }
        let file = tokio::fs::canonicalize(&file).await.ok()?;
        let is_file = tokio::fs::metadata(&file).await.ok()?.is_file();
        (is_file && file.starts_with(&self.folder)).then_some(file)
    }
}

/// Marks a route's own 404 as its answer, which the folder doesn't replace: `/data/{hash}`'s,
/// so that a file never stands in for content (`crate::data`).
#[derive(Debug, Clone, Copy)]
pub struct Answered;

/// The middleware: what teta-wot doesn't find, the folder may have.
pub async fn serve(State(root): State<Arc<WebRoot>>, request: Request, next: Next) -> Response {
    let head = match *request.method() {
        Method::GET => false,
        Method::HEAD => true,
        _ => return next.run(request).await,
    };
    let path = request.uri().path().to_owned();
    let response = next.run(request).await;
    if response.status() != StatusCode::NOT_FOUND
        || response.extensions().get::<Answered>().is_some()
    {
        return response;
    }
    let Some(file) = root.find(&path).await else {
        return response;
    };
    match tokio::fs::read(&file).await {
        Ok(bytes) => answer(&file, bytes, head),
        Err(e) => {
            tracing::warn!("can't read {}: {e}", file.display());
            response
        }
    }
}

/// A file's answer: its bytes, or for `HEAD` only their length.
fn answer(file: &Path, bytes: Vec<u8>, head: bool) -> Response {
    let length = bytes.len();
    let mut response = Response::new(if head {
        Body::empty()
    } else {
        Body::from(bytes)
    });
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type(file)));
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    // Without validators, a browser fetches each file again, so a new release is seen at once.
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// A URL path with its `%XX`s decoded, if they make UTF-8.
fn decoded(path: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        if byte == b'%' {
            let hex = std::str::from_utf8(after.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &after[2..];
        } else {
            bytes.push(byte);
            rest = after;
        }
    }
    String::from_utf8(bytes).ok()
}

/// Whether a path's segment may name a file or a folder in the web root.
fn allowed(segment: &str) -> bool {
    !segment.is_empty() && segment != "." && segment != ".." && !segment.contains(['\\', ':', '\0'])
}

/// The media type of a file, by its extension: those of a Vite build, and a few more.
fn content_type(file: &Path) -> &'static str {
    let extension = file
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("txt") => "text/plain; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A web root of the test's own, beside a file that mustn't be served.
    struct Site(PathBuf);

    impl Site {
        fn new(test: &str) -> (Site, WebRoot) {
            let dir = std::env::temp_dir()
                .join(format!("tetera2-web-root-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let web = dir.join("web");
            std::fs::create_dir_all(web.join("assets")).unwrap();
            std::fs::create_dir_all(web.join("docs")).unwrap();
            std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
            std::fs::write(web.join("assets").join("app.js"), "export {}").unwrap();
            std::fs::write(web.join("a b.txt"), "spaced").unwrap();
            std::fs::write(web.join("docs").join("index.html"), "docs").unwrap();
            std::fs::write(dir.join("secret.txt"), "not served").unwrap();
            let root = WebRoot::new(&web).unwrap();
            (Site(dir), root)
        }

        fn web(&self, name: &str) -> PathBuf {
            self.0.join("web").join(name).canonicalize().unwrap()
        }
    }

    impl Drop for Site {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn the_folders_files_are_found() {
        let (site, root) = Site::new("found");
        assert_eq!(root.find("/").await, Some(site.web("index.html")));
        assert_eq!(root.find("/index.html").await, Some(site.web("index.html")));
        assert_eq!(
            root.find("/assets/app.js").await,
            Some(site.web("assets/app.js"))
        );
        assert_eq!(root.find("/a%20b.txt").await, Some(site.web("a b.txt")));
        assert_eq!(root.find("/docs/").await, Some(site.web("docs/index.html")));
        assert_eq!(root.find("/docs").await, None, "a folder isn't a file");
        assert_eq!(root.find("/missing.js").await, None);
    }

    #[tokio::test]
    async fn nothing_outside_the_folder_is_found() {
        let (site, root) = Site::new("outside");
        assert!(site.0.join("secret.txt").is_file());
        for path in [
            "/../secret.txt",
            "/assets/../../secret.txt",
            "/%2e%2e/secret.txt",
            "/%2E%2E%2Fsecret.txt",
            "/..%5csecret.txt",
            "/assets/..%5c..%5csecret.txt",
            "/./index.html",
            "//index.html",
            "/assets//app.js",
            "/C:/Windows/win.ini",
            "/index.html::$DATA",
            "/index.html%00",
            "/NUL",
            "/assets/con.txt",
            "/%ff",
            "/%2",
            "index.html",
        ] {
            assert_eq!(root.find(path).await, None, "{path}");
        }
    }

    #[test]
    fn a_web_root_must_be_a_folder() {
        let (site, _) = Site::new("not-a-folder");
        assert!(WebRoot::new(&site.0.join("secret.txt")).is_err());
        assert!(WebRoot::new(&site.0.join("missing")).is_err());
    }

    #[test]
    fn percent_escapes_are_decoded() {
        assert_eq!(decoded("/a%20b").as_deref(), Some("/a b"));
        assert_eq!(decoded("/%C3%A9").as_deref(), Some("/é"));
        assert_eq!(decoded("/%c3%a9").as_deref(), Some("/é"));
        assert_eq!(decoded("/%"), None);
        assert_eq!(decoded("/%g0"), None);
        assert_eq!(decoded("/%c3"), None, "not UTF-8");
    }

    #[test]
    fn media_types_are_by_extension() {
        assert_eq!(
            content_type(Path::new("index.HTML")),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            content_type(Path::new("app.js")),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(content_type(Path::new("render.wasm")), "application/wasm");
        assert_eq!(
            content_type(Path::new("LICENSE")),
            "application/octet-stream"
        );
    }
}
