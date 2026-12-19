//! The server on an address of its own (`--listen`), and the command line it refuses.

mod common;

use std::time::Duration;

use common::{Folder, Server, get};

#[test]
fn it_serves_where_it_is_told_to() {
    let local = Folder::new("listen");
    let server = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
    let line = server.line(Duration::from_secs(30));
    let prefix = format!(
        "tetera2-server {} serving on http://127.0.0.1:",
        env!("CARGO_PKG_VERSION")
    );
    let port: u16 = line
        .strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix('/'))
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("{line}"));
    assert_eq!(get(port, "/.well-known/wot"), "HTTP/1.1 200 OK");
    // No token without --managed.
    assert!(!local.0.join("tetera2").exists());
}

#[test]
fn it_needs_one_mode_and_only_one() {
    let local = Folder::new("modes");
    for args in [
        &[][..],
        &["--managed", "--listen", "127.0.0.1:0"],
        &["--listen", "nowhere"],
    ] {
        let mut server = Server::start(args, &local.0);
        let status = server.exited(Duration::from_secs(30)).expect("it exits");
        assert_eq!(status.code(), Some(2), "{args:?}");
    }
}
