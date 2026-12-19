//! `GET /data/{hash}`: content by its handle, for the sessions that may read it (tetera2's
//! ADR-0002, decision 8). Content is put, and sessions started, through the test routes of a
//! build with the feature `testing` (`src/testing.rs`), as `cargo xtask gate` builds it.

#[cfg(not(feature = "testing"))]
#[test]
#[ignore = "needs the test routes: cargo test --features tetera2-server/testing"]
fn needs_the_test_routes() {}

#[cfg(feature = "testing")]
mod common;

#[cfg(feature = "testing")]
mod with_the_test_routes {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::common::{
        Answer, Folder, READY_WITHIN, STOPPED_WITHIN, Server, request, send, token,
    };

    /// A managed server, and the desktop app's session.
    struct Managed {
        server: Server,
        port: u16,
        /// The desktop app's `Authorization`.
        desktop: String,
    }

    impl Managed {
        /// Starts a managed server with `args`, its `%LOCALAPPDATA%` in `local`.
        fn start(local: &Path, args: &[&str]) -> Managed {
            let server = Server::start(&[&["--managed"], args].concat(), local);
            let ready = server.ready(local);
            let desktop = format!("Bearer {}", token(&ready.token));
            Managed {
                server,
                port: ready.port,
                desktop,
            }
        }

        /// Puts `bytes` in a document of the session whose `Authorization` is `session`: their
        /// handle.
        fn put(&self, session: &str, bytes: &[u8]) -> String {
            let answer = send(
                self.port,
                "POST",
                "/testing/blobs",
                &[("Authorization", session)],
                bytes,
            );
            assert_eq!(answer.status, "HTTP/1.1 200 OK", "{answer:?}");
            let put: serde_json::Value = serde_json::from_str(&answer.body).unwrap();
            put["handle"].as_str().expect("a handle").to_owned()
        }

        /// Starts another session: its `Authorization`.
        fn session(&self) -> String {
            let answer = request(
                self.port,
                "POST",
                "/testing/sessions",
                &[("Authorization", &self.desktop)],
            );
            assert_eq!(answer.status, "HTTP/1.1 200 OK", "{answer:?}");
            let started: serde_json::Value = serde_json::from_str(&answer.body).unwrap();
            format!("Bearer {}", started["token"].as_str().expect("a token"))
        }

        /// `GET /data/{handle}`, with `headers`.
        fn fetch(&self, handle: &str, headers: &[(&str, &str)]) -> Answer {
            request(self.port, "GET", &format!("/data/{handle}"), headers)
        }

        /// Stops the server as the desktop app does, by closing its stdin.
        fn stop(mut self) {
            self.server.close_stdin();
            let stopped = self.server.exited(STOPPED_WITHIN).and_then(|s| s.code());
            assert_eq!(stopped, Some(0));
        }
    }

    /// Where the content store keeps the blob of `handle`, in `data_root`.
    fn blob_file(data_root: &Path, handle: &str) -> PathBuf {
        data_root.join("content").join(&handle[..2]).join(handle)
    }

    /// An answer's status, headers and body, but for its date.
    fn undated(answer: &Answer) -> (String, Vec<(String, String)>, Vec<u8>) {
        let headers = answer
            .headers
            .iter()
            .filter(|(name, _)| name != "date")
            .cloned()
            .collect();
        (answer.status.clone(), headers, answer.bytes.clone())
    }

    #[test]
    fn a_session_gets_the_content_it_put_by_its_handle() {
        let local = Folder::new("data-get");
        let core = Managed::start(&local.0, &[]);
        let content = b"a mesh's cluster: \x00\x01\xfe\xff";
        let handle = core.put(&core.desktop, content);
        assert_eq!(handle.len(), 64, "{handle}");

        let answer = core.fetch(&handle, &[("Authorization", &core.desktop)]);
        assert_eq!(answer.status, "HTTP/1.1 200 OK", "{answer:?}");
        assert_eq!(answer.bytes, content);
        let length = content.len().to_string();
        assert_eq!(answer.header("content-length"), Some(length.as_str()));
        assert_eq!(
            answer.header("content-type"),
            Some("application/octet-stream")
        );
        assert_eq!(
            answer.header("cache-control"),
            Some("private, max-age=31536000, immutable")
        );
        assert_eq!(
            answer.header("etag"),
            Some(format!("\"{handle}\"").as_str())
        );
        assert_eq!(answer.header("x-content-type-options"), Some("nosniff"));

        let head = request(
            core.port,
            "HEAD",
            &format!("/data/{handle}"),
            &[("Authorization", &core.desktop)],
        );
        assert_eq!(head.status, "HTTP/1.1 200 OK", "{head:?}");
        assert_eq!(head.header("content-length"), Some(length.as_str()));
        assert!(head.bytes.is_empty());

        // In the default data root, `%LOCALAPPDATA%\tetera2\data\`.
        let data_root = local.0.join("tetera2").join("data");
        assert_eq!(fs::read(blob_file(&data_root, &handle)).unwrap(), content);
        core.stop();
    }

    #[test]
    fn another_sessions_token_is_refused_as_content_the_core_hasnt_is() {
        let local = Folder::new("data-another");
        let core = Managed::start(&local.0, &[]);
        let handle = core.put(&core.desktop, b"the desktop's");
        let other = core.session();

        let refused = core.fetch(&handle, &[("Authorization", &other)]);
        assert_eq!(refused.status, "HTTP/1.1 404 Not Found", "{refused:?}");
        let absent = core.fetch(&"0".repeat(64), &[("Authorization", &other)]);
        assert_eq!(
            undated(&refused),
            undated(&absent),
            "a hash isn't a permission, nor a way to learn what the core holds"
        );
        assert_eq!(refused.header("cache-control"), Some("no-store"));

        // What the other session puts is its own.
        let its_own = core.put(&other, b"the other session's");
        let status =
            |handle: &str, session: &str| core.fetch(handle, &[("Authorization", session)]).status;
        assert_eq!(status(&its_own, &other), "HTTP/1.1 200 OK");
        assert_eq!(status(&its_own, &core.desktop), "HTTP/1.1 404 Not Found");

        // Once a document it may read refers to the desktop's content, it may read it too.
        assert_eq!(core.put(&other, b"the desktop's"), handle);
        assert_eq!(status(&handle, &other), "HTTP/1.1 200 OK");
        assert_eq!(status(&handle, &core.desktop), "HTTP/1.1 200 OK");
        core.stop();
    }

    #[test]
    fn without_a_sessions_token_it_is_a_401() {
        let local = Folder::new("data-token");
        let core = Managed::start(&local.0, &[]);
        let handle = core.put(&core.desktop, b"behind the token");
        let secret = core.desktop.trim_start_matches("Bearer ").to_owned();
        let wrong = format!("Bearer {}", "0".repeat(64));
        let basic = format!("Basic {secret}");
        for headers in [
            vec![],
            vec![("Authorization", wrong.as_str())],
            vec![("Authorization", basic.as_str())],
        ] {
            let refused = core.fetch(&handle, &headers);
            assert_eq!(refused.status, "HTTP/1.1 401 Unauthorized", "{headers:?}");
            assert!(
                refused
                    .header("www-authenticate")
                    .is_some_and(|challenge| challenge.starts_with("Bearer")),
                "{refused:?}"
            );
        }
        let testing = request(core.port, "POST", "/testing/sessions", &[]);
        assert_eq!(testing.status, "HTTP/1.1 401 Unauthorized", "{testing:?}");
        core.stop();
    }

    #[test]
    fn a_path_that_isnt_a_handle_is_a_400() {
        let local = Folder::new("data-handle");
        let core = Managed::start(&local.0, &[]);
        let handle = core.put(&core.desktop, b"named by 64 digits");
        let escaped = format!("%{:02x}{}", handle.as_bytes()[0], &handle[1..]);
        for path in [
            handle.to_uppercase(),
            handle[..63].to_owned(),
            format!("{handle}0"),
            escaped,
            "not-a-handle".to_owned(),
        ] {
            let refused = core.fetch(&path, &[("Authorization", &core.desktop)]);
            assert_eq!(refused.status, "HTTP/1.1 400 Bad Request", "{path}");
        }
        core.stop();
    }

    #[test]
    fn content_is_revalidated_by_its_handle_after_the_read_check() {
        let local = Folder::new("data-revalidated");
        let core = Managed::start(&local.0, &[]);
        let handle = core.put(&core.desktop, b"cached for ever");
        let tag = format!("\"{handle}\"");

        let unchanged = core.fetch(
            &handle,
            &[("Authorization", &core.desktop), ("If-None-Match", &tag)],
        );
        assert_eq!(
            unchanged.status, "HTTP/1.1 304 Not Modified",
            "{unchanged:?}"
        );
        assert!(unchanged.bytes.is_empty());
        assert_eq!(unchanged.header("etag"), Some(tag.as_str()));

        let other = core.session();
        let refused = core.fetch(
            &handle,
            &[("Authorization", &other), ("If-None-Match", &tag)],
        );
        assert_eq!(
            refused.status, "HTTP/1.1 404 Not Found",
            "a 304 would say that the core has it"
        );
        core.stop();
    }

    #[test]
    fn the_desktop_page_may_fetch_content_and_no_other_page_or_host() {
        let local = Folder::new("data-origins");
        let core = Managed::start(&local.0, &[]);
        let handle = core.put(&core.desktop, b"for the renderer");
        let authorized = ("Authorization", core.desktop.as_str());

        let desktop = core.fetch(&handle, &[authorized, ("Origin", "http://tauri.localhost")]);
        assert_eq!(desktop.status, "HTTP/1.1 200 OK", "{desktop:?}");
        assert_eq!(
            desktop.header("access-control-allow-origin"),
            Some("http://tauri.localhost")
        );
        let other = core.fetch(&handle, &[authorized, ("Origin", "http://example.com")]);
        assert_eq!(other.status, "HTTP/1.1 403 Forbidden", "{other:?}");
        let rebound = core.fetch(&handle, &[authorized, ("Host", "rebound.example")]);
        assert_eq!(
            rebound.status, "HTTP/1.1 421 Misdirected Request",
            "{rebound:?}"
        );
        core.stop();
    }

    #[test]
    fn the_web_root_never_answers_for_content() {
        let local = Folder::new("data-web-root");
        let site = local.0.join("web");
        fs::create_dir_all(site.join("data")).unwrap();
        let core = Managed::start(&local.0, &["--web-root", site.to_str().unwrap()]);
        let handle = core.put(&core.desktop, b"the content");
        fs::write(site.join("data").join(&handle), b"a file in its place").unwrap();

        let other = core.session();
        let refused = core.fetch(&handle, &[("Authorization", &other)]);
        assert_eq!(refused.status, "HTTP/1.1 404 Not Found", "{refused:?}");
        assert_ne!(refused.bytes, b"a file in its place");
        let found = core.fetch(&handle, &[("Authorization", &core.desktop)]);
        assert_eq!(found.bytes, b"the content");
        core.stop();
    }

    #[test]
    fn content_survives_a_restart_in_the_data_root() {
        let local = Folder::new("data-restart");
        let data_root = local.0.join("lab data");
        let root = data_root.to_str().unwrap();

        let core = Managed::start(&local.0, &["--data-root", root]);
        let handle = core.put(&core.desktop, b"kept");
        core.stop();
        assert_eq!(fs::read(blob_file(&data_root, &handle)).unwrap(), b"kept");

        let core = Managed::start(&local.0, &["--data-root", root]);
        assert_eq!(core.put(&core.desktop, b"kept"), handle, "the same content");
        let found = core.fetch(&handle, &[("Authorization", &core.desktop)]);
        assert_eq!(found.bytes, b"kept");
        core.stop();
    }

    #[test]
    fn a_data_root_that_cant_be_a_folder_stops_the_server_before_its_token() {
        let local = Folder::new("data-root-file");
        let file = local.0.join("a file");
        fs::write(&file, b"").unwrap();
        let mut server = Server::start(
            &["--managed", "--data-root", file.to_str().unwrap()],
            &local.0,
        );
        assert_eq!(server.exited(READY_WITHIN).and_then(|s| s.code()), Some(1));
        assert!(server.no_more_lines(), "no ready line");
        let tokens = local.0.join("tetera2").join("tokens");
        assert!(
            fs::read_dir(&tokens).map_or(true, |mut files| files.next().is_none()),
            "no token written"
        );
    }

    #[test]
    fn on_the_network_the_anonymous_session_reads_no_content_yet() {
        let local = Folder::new("data-listen");
        let server = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
        let port = server.listening();
        let answer = request(port, "GET", &format!("/data/{}", "0".repeat(64)), &[]);
        assert_eq!(answer.status, "HTTP/1.1 404 Not Found", "{answer:?}");
        let testing = send(port, "POST", "/testing/blobs", &[], b"no test routes");
        assert_ne!(testing.status, "HTTP/1.1 200 OK", "{testing:?}");
    }
}
