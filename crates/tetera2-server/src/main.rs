//! `tetera2-server`, the tetera2 core's only binary: the core, served over HTTP by teta-wot. It
//! runs in one of two ways:
//!
//! - **managed** (`--managed`), as tetera2's desktop app's sidecar, by the contract of tetera2's
//!   ADR-0004 ([`managed`]);
//! - **on the network** (`--listen <address>`), until Ctrl-C.
//!
//! Its logs go to stderr, so that stdout carries nothing but what it's told to print: the ready
//! line when managed.
//!
//! | Exit code | When |
//! |---|---|
//! | 0 | It stopped as it was asked to |
//! | 75 | It stopped to be started again ([`serve::RESTART`]) |
//! | 2 | The command line is wrong |
//! | 1 | Anything else: a port in use, a token it can't write |

mod managed;
mod serve;
mod token;

use std::io::IsTerminal;
use std::net::SocketAddr;
use std::process::ExitCode;

use clap::{ArgGroup, Parser};
use teta_wot::server::{DEFAULT_SHUTDOWN_GRACE, shutdown_signal};
use tokio::net::TcpListener;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

use serve::{Restart, Stopped};

/// The server's version, the crate's own.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The command line.
#[derive(Debug, Parser)]
#[command(version, about = "The tetera2 core's server.")]
#[command(group(ArgGroup::new("mode").required(true).args(["managed", "listen"])))]
struct Cli {
    /// Run as the desktop app's sidecar: on 127.0.0.1, on a port of its choosing, with a JSON
    /// ready line on stdout and a fresh token in %LOCALAPPDATA%\tetera2\. It stops when its
    /// stdin closes.
    #[arg(long)]
    managed: bool,
    /// Serve on this address, such as 127.0.0.1:5000, until Ctrl-C.
    #[arg(long, value_name = "ADDRESS")]
    listen: Option<SocketAddr>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(why) = logs() {
        eprintln!("tetera2-server: can't start the logs: {why}");
        return ExitCode::FAILURE;
    }
    let restart = Restart::default();
    let stopped = match cli.listen {
        Some(address) => listen(address, restart).await,
        None => managed::run(restart).await,
    };
    match stopped {
        Ok(stopped) => ExitCode::from(stopped.code()),
        Err(why) => {
            tracing::error!("{why}");
            eprintln!("tetera2-server: {why}");
            ExitCode::FAILURE
        }
    }
}

/// Serves on `address` until Ctrl-C, saying where on stdout.
async fn listen(address: SocketAddr, restart: Restart) -> Result<Stopped, String> {
    let listener = TcpListener::bind(address)
        .await
        .map_err(|e| format!("can't listen on {address}: {e}"))?;
    let bound = listener.local_addr().map_err(|e| e.to_string())?;
    let server = serve::server(DEFAULT_SHUTDOWN_GRACE)?;
    println!("tetera2-server {VERSION} serving on http://{bound}/");
    serve::serve(server, listener, shutdown_signal(), restart).await
}

/// Starts the logs on stderr, filtered by `RUST_LOG` (`info` by default), with teta-wot's
/// invocation logs. teta-wot's own `logging::init` writes to stdout, which the ready line needs
/// to itself.
fn logs() -> Result<(), String> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_filter(filter);
    tracing_subscriber::registry()
        .with(stderr)
        .with(teta_wot::logging::invocation_log_layer(false))
        .try_init()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn one_mode_is_needed_and_only_one() {
        let parse = |args: &[&str]| Cli::try_parse_from([&["tetera2-server"], args].concat());
        assert!(parse(&[]).is_err());
        assert!(parse(&["--managed", "--listen", "127.0.0.1:5000"]).is_err());
        assert!(parse(&["--listen", "localhost"]).is_err());
        assert!(parse(&["--managed"]).unwrap().managed);
        let cli = parse(&["--listen", "0.0.0.0:5000"]).unwrap();
        assert_eq!(cli.listen, Some("0.0.0.0:5000".parse().unwrap()));
    }
}
