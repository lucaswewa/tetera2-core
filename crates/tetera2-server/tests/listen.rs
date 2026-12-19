//! The server on an address of its own (`--listen`), and the command line it refuses.

mod common;

use common::{Folder, READY_WITHIN, Server, get};

#[test]
fn it_serves_where_it_is_told_to() {
    let local = Folder::new("listen");
    let server = Server::start(&["--listen", "127.0.0.1:0"], &local.0);
    let port = server.listening();
    assert_eq!(get(port, "/.well-known/wot"), "HTTP/1.1 200 OK");
    // No token without --managed, and the content store in the default data root.
    let tetera2 = local.0.join("tetera2");
    assert!(!tetera2.join("tokens").exists());
    assert!(tetera2.join("data").join("content").is_dir());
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
        let status = server.exited(READY_WITHIN).expect("it exits");
        assert_eq!(status.code(), Some(2), "{args:?}");
    }
}
