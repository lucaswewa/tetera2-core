//! The managed mode: the server as tetera2's desktop app's sidecar, by the contract of tetera2's
//! ADR-0004.
//!
//! 1. It writes a fresh token ([`crate::token`]), which every interaction then needs, as a
//!    bearer token.
//! 2. It listens on 127.0.0.1, on a port the system picks, and answers only requests that name
//!    loopback in their `Host` ([`crate::hosts`]).
//! 3. It writes one line on stdout, its ready line, and nothing else there:
//!    `{"ready": true, "version": "<v>", "port": <port>, "pid": <pid>, "token": "<path>"}`.
//! 4. It serves until its stdin closes, Ctrl-C, or a restart is asked for. The shell holds stdin
//!    open for as long as it wants the server, and a shell that dies closes it too.
//! 5. It stops gracefully within [`GRACE`], before the shell kills it, and removes the token.

use std::future::Future;
use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use teta_wot::server::{Hosts, shutdown_signal};
use tetera2_content::Store;
use tetera2_document::Document;
use tokio::net::TcpListener;

use crate::VERSION;
use crate::serve::{self, Options, Restart, Stopped};
use crate::token::{self, Token};
use crate::web_root::WebRoot;

/// How long the server waits for requests in progress when it stops: less than the 5 seconds
/// after which the shell kills it.
pub const GRACE: Duration = Duration::from_secs(3);

/// Runs the server as the desktop app's sidecar, with `web_root` served at `/` if there is one,
/// the content of `store` at `/data/`, and the commands of `document`.
pub async fn run(
    restart: Restart,
    web_root: Option<WebRoot>,
    store: Arc<Store>,
    document: Document,
) -> Result<Stopped, String> {
    let token = Token::write(&token::folder()?)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|e| format!("can't listen on 127.0.0.1: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let server = serve::server(Options {
        grace: GRACE,
        token: Some(token.secret().to_owned()),
        web_root,
        hosts: Hosts::loopback(),
        store: Some(store),
        document,
    })?;

    let line = ready_line(port, std::process::id(), token.path())?;
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}")
        .and_then(|()| stdout.flush())
        .map_err(|e| format!("can't write the ready line: {e}"))?;
    drop(stdout);
    tracing::info!("managed: ready on 127.0.0.1:{port}");

    let stop = async {
        tokio::select! {
            () = stdin_closed() => tracing::info!("stdin closed: stopping, as the shell asks"),
            () = shutdown_signal() => {}
        }
    };
    let stopped = serve::serve(server, listener, stop, restart).await;
    drop(token);
    stopped
}

/// The ready line, as tetera2's shell reads it.
fn ready_line(port: u16, pid: u32, token: &Path) -> Result<String, String> {
    let token = token
        .to_str()
        .ok_or_else(|| format!("the token's path isn't Unicode: {}", token.display()))?;
    let line = serde_json::json!({
        "ready": true,
        "version": VERSION,
        "port": port,
        "pid": pid,
        "token": token,
    });
    Ok(line.to_string())
}

/// Completes when stdin closes, or can't be read: the shell's way to stop the server. What is
/// written to it is ignored.
fn stdin_closed() -> impl Future<Output = ()> {
    let (closed, wait) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        let (mut stdin, mut buffer) = (std::io::stdin().lock(), [0; 256]);
        while matches!(stdin.read(&mut buffer), Ok(n) if n > 0) {}
        let _ = closed.send(());
    });
    async move {
        let _ = wait.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ready_line_is_one_line_of_json() {
        let line = ready_line(
            53647,
            14316,
            Path::new(r"C:\Users\a\AppData\Local\tetera2\core-14316.token"),
        )
        .unwrap();
        assert!(!line.contains('\n'), "{line}");
        let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            ready,
            serde_json::json!({
                "ready": true,
                "version": VERSION,
                "port": 53647,
                "pid": 14316,
                "token": r"C:\Users\a\AppData\Local\tetera2\core-14316.token",
            })
        );
    }
}
