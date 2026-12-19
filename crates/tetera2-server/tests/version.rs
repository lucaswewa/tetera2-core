//! The server binary's command line, as the desktop app and the release scripts see it.

use std::process::{Command, Output};

/// Runs the server built for these tests with `args`, and waits for it to exit.
fn server(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tetera2-server"))
        .args(args)
        .output()
        .expect("the server binary starts")
}

#[test]
fn the_version_printed_is_the_crates() {
    let expected = format!("tetera2-server {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V"] {
        let output = server(&[flag]);
        assert!(output.status.success(), "{flag}: {:?}", output.status);
        let stdout = String::from_utf8(output.stdout).expect("UTF-8");
        assert_eq!(stdout, expected, "{flag}");
    }
}
