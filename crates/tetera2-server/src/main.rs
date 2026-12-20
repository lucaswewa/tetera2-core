//! `tetera2-server`, the tetera2 core's only binary: the core, served over HTTP by teta-wot. It
//! runs in one of two ways:
//!
//! - **managed** (`--managed`), as tetera2's desktop app's sidecar, by the contract of tetera2's
//!   ADR-0004 ([`managed`]);
//! - **on the network** (`--listen <address>`), until Ctrl-C. It asks for no token yet: tetera2's
//!   sessions will (C8.1). It answers requests that name loopback, the address, or a name given
//!   with `--allow-host` ([`hosts`]).
//!
//! Either way it serves the `system`, `document` and `jobs` Things, from `tetera2-things`: the
//! document's commands, applied by its writer, and its jobs, from `tetera2-document`, such as
//! `import`, which reads an uploaded mesh with `tetera2-io`; the
//! `subscription` Thing, whose WebSocket clients follow the document on ([`subscription`]); the
//! content store's blobs at `/data/{hash}`, to the sessions that may read them ([`data`],
//! [`sessions`]), and on the `content` Thing's WebSocket, by priority ([`content`]), which also
//! takes uploads ([`upload`]); and with `--web-root <folder>`, that folder at `/` ([`web_root`]).
//! The content store and the document's journal are in the data root,
//! `%LOCALAPPDATA%\tetera2\data\` unless `--data-root <folder>` says where. The journal is
//! replayed before the server listens ([`document`]): a job that was running when the core
//! stopped fails then, and the document refers again to the content its entities name, such as
//! their meshes' chunks.
//!
//! It can also print the control plane's contract and exit, serving nothing ([`contracts`]):
//! `--print-openapi` and `--print-thing-descriptions`.
//!
//! Its logs go to stderr, so that stdout carries nothing but what it's told to print: the ready
//! line when managed.
//!
//! | Exit code | When |
//! |---|---|
//! | 0 | It stopped as it was asked to |
//! | 75 | It stopped to be started again ([`serve::RESTART`]) |
//! | 2 | The command line is wrong |
//! | 1 | Anything else: a port in use, a token it can't write, a web root that isn't a folder, a data root it can't use, a journal that's damaged or that another core has open |
//!
//! Built with the feature `testing`, for its tests, it also serves routes that put content and
//! start sessions ([`testing`]). A release is built without it.

mod admission;
mod content;
mod contracts;
mod data;
mod hosts;
mod managed;
mod serve;
mod sessions;
mod subscription;
#[cfg(feature = "testing")]
mod testing;
mod token;
mod upload;
mod web_root;

use std::io::{IsTerminal, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use clap::{ArgGroup, Parser};
use teta_wot::server::{DEFAULT_SHUTDOWN_GRACE, shutdown_signal};
use tetera2_content::Store;
use tetera2_document::Document;
use tokio::net::TcpListener;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

use serve::{Options, Restart, Stopped};
use web_root::WebRoot;

/// The server's version, the crate's own.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The command line.
#[derive(Debug, Parser)]
#[command(version, about = "The tetera2 core's server.")]
#[command(group(
    ArgGroup::new("mode")
        .required(true)
        .args(["managed", "listen", "print_openapi", "print_thing_descriptions"])
))]
struct Cli {
    /// Run as the desktop app's sidecar: on 127.0.0.1, on a port of its choosing, with a JSON
    /// ready line on stdout and a fresh token in %LOCALAPPDATA%\tetera2\tokens\, which every
    /// interaction then needs. It stops when its stdin closes.
    #[arg(long)]
    managed: bool,
    /// Serve on this address, such as 127.0.0.1:5000, until Ctrl-C.
    #[arg(long, value_name = "ADDRESS")]
    listen: Option<SocketAddr>,
    /// With --listen, also answer requests that name this host, such as lab-pc.local or
    /// lab-pc.local:5000: a name clients use for this computer. Loopback's names, and the address
    /// listened on, are always answered; any other gets 421.
    #[arg(
        long,
        value_name = "NAME",
        value_parser = hosts::name,
        // `requires = "listen"` would give way to the modes' conflicts.
        conflicts_with_all = ["managed", "print_openapi", "print_thing_descriptions"]
    )]
    allow_host: Vec<String>,
    /// Serve this folder's files at /, such as the server bundle's web\, for what the Things
    /// don't answer.
    #[arg(long, value_name = "FOLDER", conflicts_with_all = ["print_openapi", "print_thing_descriptions"])]
    web_root: Option<PathBuf>,
    /// Keep the core's data in this folder, made if it isn't there: its content store, in
    /// content\, and the document's journal, journal.jsonl. By default,
    /// %LOCALAPPDATA%\tetera2\data\.
    #[arg(long, value_name = "FOLDER", conflicts_with_all = ["print_openapi", "print_thing_descriptions"])]
    data_root: Option<PathBuf>,
    /// Print the OpenAPI document, the contract's openapi.json, and exit.
    #[arg(long)]
    print_openapi: bool,
    /// Print every Thing's Description, the contract's thing-descriptions.json, and exit.
    #[arg(long)]
    print_thing_descriptions: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(why) = logs() {
        eprintln!("tetera2-server: can't start the logs: {why}");
        return ExitCode::FAILURE;
    }
    if cli.print_openapi {
        return print(contracts::openapi_json());
    }
    if cli.print_thing_descriptions {
        return print(contracts::thing_descriptions_json());
    }
    let restart = Restart::default();
    let stopped = match served(&cli) {
        Err(why) => Err(why),
        Ok((web_root, store, document)) => match cli.listen {
            Some(address) => {
                listen(address, &cli.allow_host, web_root, store, document, restart).await
            }
            None => managed::run(restart, web_root, store, document).await,
        },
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

/// Prints a contract on stdout: 0 when it's written, 1 otherwise.
fn print(contract: Result<String, String>) -> ExitCode {
    let printed = contract.and_then(|json| {
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(json.as_bytes())
            .and_then(|()| stdout.flush())
            .map_err(|e| format!("can't print it: {e}"))
    });
    match printed {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("tetera2-server: {why}");
            ExitCode::FAILURE
        }
    }
}

/// What either mode serves: the web root, if there is one, and from the data root, the content
/// store and the document.
fn served(cli: &Cli) -> Result<(Option<WebRoot>, Arc<Store>, Document), String> {
    let web_root = cli.web_root.as_deref().map(WebRoot::new).transpose()?;
    let data_root = match &cli.data_root {
        Some(folder) => folder.clone(),
        None => data::default_root()?,
    };
    // The store first: it makes the data root if it isn't there.
    let store = data::open(&data_root)?;
    let document = document(&data_root)?;
    // The store keeps its references in memory.
    let (referred, failed) = tetera2_things::refer_again(&store, &document.snapshot());
    tracing::info!("the document refers again to {referred} blobs, its entities' content");
    for why in failed {
        tracing::error!("the document can't refer to its content again: {why}");
    }
    Ok((web_root, store, document))
}

/// The document, replayed from its journal in the data root, `journal.jsonl`, made if it isn't
/// there. From then on each command it applies is on disk before it's acknowledged.
fn document(root: &Path) -> Result<Document, String> {
    let path = root.join("journal.jsonl");
    let started = Instant::now();
    let (document, replay) = Document::open(&path)
        .map_err(|e| format!("can't open the document's journal {}: {e}", path.display()))?;
    let snapshot = document.snapshot();
    tracing::info!(
        "replayed {} lines from {} in {:.0?}: version {}, {} entities, digest {}",
        replay.commands,
        path.display(),
        started.elapsed(),
        snapshot.version(),
        snapshot.len(),
        snapshot.digest()
    );
    if replay.stopped > 0 {
        tracing::warn!(
            "failed the jobs that were running when the core stopped, as nothing runs them now: {}",
            replay.stopped
        );
    }
    if let Some(torn) = replay.torn {
        tracing::warn!(
            "the journal's last line was torn, {torn} bytes, by a stop as it was written: its \
             command was never acknowledged, and the line is cut off"
        );
    }
    Ok(document)
}

/// Serves on `address` until Ctrl-C, saying where on stdout.
async fn listen(
    address: SocketAddr,
    allowed: &[String],
    web_root: Option<WebRoot>,
    store: Arc<Store>,
    document: Document,
    restart: Restart,
) -> Result<Stopped, String> {
    let listener = TcpListener::bind(address)
        .await
        .map_err(|e| format!("can't listen on {address}: {e}"))?;
    let bound = listener.local_addr().map_err(|e| e.to_string())?;
    let server = serve::server(Options {
        grace: DEFAULT_SHUTDOWN_GRACE,
        token: None,
        web_root,
        hosts: hosts::for_address(address.ip(), allowed),
        store: Some(store),
        document,
    })?;
    if address.ip().is_unspecified() && allowed.is_empty() {
        tracing::warn!(
            "on {bound}, only requests that name localhost, 127.0.0.1 or [::1] are answered: \
             --allow-host <name> for each name clients use for this computer"
        );
    }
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

    #[test]
    fn a_web_root_goes_with_either_mode() {
        let parse = |args: &[&str]| Cli::try_parse_from([&["tetera2-server"], args].concat());
        let cli = parse(&["--listen", "127.0.0.1:5000", "--web-root", "web"]).unwrap();
        assert_eq!(cli.web_root, Some(PathBuf::from("web")));
        assert!(parse(&["--managed", "--web-root", "web"]).is_ok());
        assert!(parse(&["--web-root", "web"]).is_err(), "it isn't a mode");
    }

    #[test]
    fn a_data_root_goes_with_either_mode() {
        let parse = |args: &[&str]| Cli::try_parse_from([&["tetera2-server"], args].concat());
        let cli = parse(&["--managed", "--data-root", "D:\\lab"]).unwrap();
        assert_eq!(cli.data_root, Some(PathBuf::from("D:\\lab")));
        assert!(parse(&["--listen", "127.0.0.1:5000", "--data-root", "lab"]).is_ok());
        assert!(parse(&["--data-root", "lab"]).is_err(), "it isn't a mode");
        assert!(parse(&["--print-openapi", "--data-root", "lab"]).is_err());
    }

    #[test]
    fn hosts_are_allowed_with_listen_only() {
        let parse = |args: &[&str]| Cli::try_parse_from([&["tetera2-server"], args].concat());
        let cli = parse(&[
            "--listen",
            "0.0.0.0:5000",
            "--allow-host",
            "lab-pc.local",
            "--allow-host",
            "lab-pc.local:5000",
        ])
        .unwrap();
        assert_eq!(cli.allow_host, ["lab-pc.local", "lab-pc.local:5000"]);
        assert!(parse(&["--managed", "--allow-host", "lab-pc.local"]).is_err());
        assert!(parse(&["--print-openapi", "--allow-host", "lab-pc.local"]).is_err());
        assert!(
            parse(&["--allow-host", "lab-pc.local"]).is_err(),
            "it isn't a mode"
        );
        assert!(parse(&["--listen", "0.0.0.0:5000", "--allow-host", "http://lab-pc"]).is_err());
    }

    #[test]
    fn printing_a_contract_is_a_mode_of_its_own() {
        let parse = |args: &[&str]| Cli::try_parse_from([&["tetera2-server"], args].concat());
        assert!(parse(&["--print-openapi"]).unwrap().print_openapi);
        assert!(
            parse(&["--print-thing-descriptions"])
                .unwrap()
                .print_thing_descriptions
        );
        assert!(parse(&["--print-openapi", "--print-thing-descriptions"]).is_err());
        assert!(parse(&["--print-openapi", "--managed"]).is_err());
        assert!(parse(&["--print-openapi", "--web-root", "web"]).is_err());
    }
}
