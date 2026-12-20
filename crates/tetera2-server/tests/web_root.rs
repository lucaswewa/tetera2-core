//! `--web-root <folder>`: the folder's files at `/`, behind the Things, and nothing outside it.

mod common;

use std::path::{Path, PathBuf};

use common::{Answer, Folder, READY_WITHIN, Server, request, token};

/// A browser build's files, in `web\` of a folder that also holds a file that mustn't be served.
fn site(folder: &Path) -> PathBuf {
    let web = folder.join("web");
    std::fs::create_dir_all(web.join("assets")).unwrap();
    std::fs::create_dir_all(web.join("system")).unwrap();
    std::fs::write(
        web.join("index.html"),
        "<!doctype html><title>tetera2</title>",
    )
    .unwrap();
    std::fs::write(web.join("assets").join("app.js"), "export const app = 1").unwrap();
    // A file where an affordance is: the Thing answers, not the file.
    std::fs::write(web.join("system").join("api_version"), "a file").unwrap();
    std::fs::write(folder.join("secret.txt"), "not served").unwrap();
    web
}

fn get(port: u16, path: &str) -> Answer {
    request(port, "GET", path, &[])
}

#[test]
fn its_files_are_served_at_slash() {
    let local = Folder::new("web-root");
    let web = site(&local.0);
    let server = Server::start(
        &[
            "--listen",
            "127.0.0.1:0",
            "--web-root",
            web.to_str().unwrap(),
        ],
        &local.0,
    );
    let port = server.listening();

    let index = get(port, "/");
    assert_eq!(index.status, "HTTP/1.1 200 OK", "{index:?}");
    assert_eq!(
        index.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(index.body, "<!doctype html><title>tetera2</title>");
    assert_eq!(get(port, "/index.html").body, index.body);

    let app = get(port, "/assets/app.js");
    assert_eq!(app.status, "HTTP/1.1 200 OK", "{app:?}");
    assert_eq!(
        app.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(app.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(app.body, "export const app = 1");

    let head = request(port, "HEAD", "/assets/app.js", &[]);
    assert_eq!(head.status, "HTTP/1.1 200 OK", "{head:?}");
    assert_eq!(head.header("content-length"), Some("20"));
    assert_eq!(head.body, "");

    assert_eq!(get(port, "/missing.js").status, "HTTP/1.1 404 Not Found");
    let posted = request(port, "POST", "/index.html", &[]);
    assert_ne!(posted.status, "HTTP/1.1 200 OK", "{posted:?}");
}

#[test]
fn the_things_come_first() {
    let local = Folder::new("web-root-things");
    let web = site(&local.0);
    let server = Server::start(
        &[
            "--listen",
            "127.0.0.1:0",
            "--web-root",
            web.to_str().unwrap(),
        ],
        &local.0,
    );
    let port = server.listening();
    assert_eq!(get(port, "/system/api_version").body, "\"0.2.0\"");
    let directory = get(port, "/.well-known/wot");
    assert_eq!(directory.status, "HTTP/1.1 200 OK", "{directory:?}");
    assert_ne!(
        directory.header("content-type"),
        Some("text/html; charset=utf-8")
    );
}

#[test]
fn nothing_outside_it_is_served() {
    let local = Folder::new("web-root-outside");
    let web = site(&local.0);
    let server = Server::start(
        &[
            "--listen",
            "127.0.0.1:0",
            "--web-root",
            web.to_str().unwrap(),
        ],
        &local.0,
    );
    let port = server.listening();
    for path in [
        "/../secret.txt",
        "/assets/../../secret.txt",
        "/%2e%2e/secret.txt",
        "/%2e%2e%2fsecret.txt",
        "/..%5csecret.txt",
        "/assets/..%5c..%5csecret.txt",
        "//secret.txt",
    ] {
        let answer = get(port, path);
        assert_ne!(answer.status, "HTTP/1.1 200 OK", "{path}: {answer:?}");
        assert!(!answer.body.contains("not served"), "{path}: {answer:?}");
    }
}

#[test]
fn managed_its_files_need_no_token_and_the_things_still_do() {
    let local = Folder::new("web-root-managed");
    let web = site(&local.0);
    let server = Server::start(
        &["--managed", "--web-root", web.to_str().unwrap()],
        &local.0,
    );
    let ready = server.ready(&local.0);
    token(&ready.token);
    assert_eq!(get(ready.port, "/").status, "HTTP/1.1 200 OK");
    assert_eq!(
        get(ready.port, "/system/api_version").status,
        "HTTP/1.1 401 Unauthorized",
        "not the file of that name"
    );
}

#[test]
fn a_web_root_that_isnt_a_folder_fails() {
    let local = Folder::new("web-root-missing");
    let missing = local.0.join("missing");
    for mode in [&["--listen", "127.0.0.1:0"][..], &["--managed"]] {
        let args = [mode, &["--web-root", missing.to_str().unwrap()]].concat();
        let mut server = Server::start(&args, &local.0);
        let status = server.exited(READY_WITHIN).expect("it exits");
        assert_eq!(status.code(), Some(1), "{args:?}");
        assert!(
            server.no_more_lines(),
            "neither ready nor serving: {args:?}"
        );
    }
    assert!(!local.0.join("tetera2").exists(), "no token was written");
}
