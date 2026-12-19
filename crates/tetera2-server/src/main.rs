//! `tetera2-server`, the tetera2 core's only binary. For now it prints its version; it starts
//! serving the core in milestone 1, as the desktop app's sidecar (`--managed`, tetera2's ADR-0004)
//! or on the network (`--listen`).

use std::process::ExitCode;

/// The name and version `--version` prints, the crate's own.
const VERSION: &str = concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION"));

const USAGE: &str = "\
tetera2-server [options]

  -V, --version   print the server's version
  -h, --help      print this help
";

/// The exit code of a command line the server doesn't understand.
const USAGE_ERROR: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--version"] | ["-V"] => {
            println!("{VERSION}");
            ExitCode::SUCCESS
        }
        [] | ["--help"] | ["-h"] => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!(
                "tetera2-server: unknown arguments: {}\n\n{USAGE}",
                args.join(" ")
            );
            ExitCode::from(USAGE_ERROR)
        }
    }
}
