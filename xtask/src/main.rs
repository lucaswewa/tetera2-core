//! tetera2-core's workspace tasks, run as `cargo xtask <command>` from anywhere in the repository.

mod ci;
mod contracts;
mod exec;
mod gate;
mod release;
mod steps;
mod sums;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
cargo xtask <command>

  gate                    every check on the working tree, stopping at the first failure:
                          before each commit
  contracts               the control plane's contract, written again by the server into
                          contracts/: openapi.json and thing-descriptions.json
  ci [<commit>]           CI on this machine: every check, on a fresh clone of the commit
                          (HEAD by default), a log a step and a summary for the pull request
                          in target/ci/runs/
  release <tag>           a release on this machine: on a fresh clone of the tag, every
                          check, then the server's zip, its contracts and SHA256SUMS, into
                          dist/<tag>/, for the owner to publish
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let root = root();
    let result = match args.as_slice() {
        ["gate"] => gate::run(&root),
        ["contracts"] => contracts::run(&root),
        ["ci"] => ci::run(&root, None),
        // The commit's own xtask, run by `ci` in its clone.
        ["ci", "--in-clone", out] => ci::in_clone(&root, Path::new(out)),
        ["ci", commit] if !commit.starts_with('-') => ci::run(&root, Some(commit)),
        // The tag's own xtask, run by `release` in its clone.
        ["release", "--in-clone", out, tag] => release::in_clone(&root, Path::new(out), tag),
        ["release", tag] if !tag.starts_with('-') => release::run(&root, tag),
        [] | ["help"] | ["--help"] | ["-h"] => {
            print!("{USAGE}");
            Ok(())
        }
        _ => Err(format!("unknown command: {}\n\n{USAGE}", args.join(" "))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("xtask: {why}");
            ExitCode::FAILURE
        }
    }
}

/// The repository's root: the folder above this crate's.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits in the repository's root")
        .to_owned()
}
