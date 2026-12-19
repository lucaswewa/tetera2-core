//! The control plane's contract, `contracts/openapi.json` and `contracts/thing-descriptions.json`
//! (tetera2's ADR-0003), which the server writes itself:
//!
//! - `cargo xtask contracts` writes them again, from the working tree's server;
//! - the gate fails while the committed ones aren't what the server writes;
//! - `release` adds the release build's to the release assets.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Each contract's file, and the server's flag that prints it.
pub const CONTRACTS: [(&str, &str); 2] = [
    ("openapi.json", "--print-openapi"),
    ("thing-descriptions.json", "--print-thing-descriptions"),
];

/// Where they are committed.
fn folder(root: &Path) -> PathBuf {
    root.join("contracts")
}

/// `cargo xtask contracts`: writes them again from the working tree's server.
pub fn run(root: &Path) -> Result<(), String> {
    write(&folder(root), |flag| printed_by_cargo(root, flag))?;
    for (file, _) in CONTRACTS {
        println!("==> wrote contracts/{file}");
    }
    Ok(())
}

/// The gate's step: the committed contracts must be what the working tree's server writes.
pub fn check(root: &Path) -> Result<(), String> {
    stale(&folder(root), |flag| printed_by_cargo(root, flag))
}

/// Writes each contract into `folder`, as `print` gives it for the contract's flag.
pub fn write(folder: &Path, print: impl Fn(&str) -> Result<String, String>) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    for (file, flag) in CONTRACTS {
        let path = folder.join(file);
        std::fs::write(&path, print(flag)?).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// What the release build `exe` prints with `flag`.
pub fn printed_by(exe: &Path, flag: &str) -> Result<String, String> {
    let mut command = Command::new(exe);
    command.arg(flag);
    stdout_of(command, flag)
}

/// Fails, naming each and saying what to do, if a contract in `folder` isn't what `print` gives.
fn stale(folder: &Path, print: impl Fn(&str) -> Result<String, String>) -> Result<(), String> {
    let mut stale = Vec::new();
    for (file, flag) in CONTRACTS {
        let path = folder.join(file);
        let expected = print(flag)?;
        match std::fs::read_to_string(&path) {
            // Git may have checked it out with CRLF.
            Ok(committed) if committed.replace("\r\n", "\n") == expected => {}
            Ok(committed) => stale.push(format!(
                "contracts/{file} (from line {})",
                first_difference(&committed.replace("\r\n", "\n"), &expected)
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                stale.push(format!("contracts/{file} (missing)"));
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    if stale.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the server writes other contracts than the committed ones: {}. `cargo xtask \
             contracts` writes them again; review the change to the API, and commit them",
            stale.join(", ")
        ))
    }
}

/// The first line, counted from 1, where `a` and `b` differ.
fn first_difference(a: &str, b: &str) -> usize {
    let mut lines = a.lines().zip(b.lines());
    let same = lines.by_ref().take_while(|(x, y)| x == y).count();
    same + 1
}

/// What the working tree's server prints with `flag`, built by cargo if it needs to be.
fn printed_by_cargo(root: &Path, flag: &str) -> Result<String, String> {
    let mut cargo = Command::new("cargo");
    cargo.current_dir(root).args([
        "run",
        "--quiet",
        "--locked",
        "--package",
        "tetera2-server",
        "--",
        flag,
    ]);
    stdout_of(cargo, flag)
}

fn stdout_of(mut command: Command, flag: &str) -> Result<String, String> {
    let output = command
        .output()
        .map_err(|e| format!("can't run the server with {flag}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "the server failed with {flag} ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|_| format!("the server's {flag} isn't UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tetera2-core-xtask-contracts-{test}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// A server whose contracts are `{"flag": …}`, with `changed` in the OpenAPI document.
    fn server(changed: &str) -> impl Fn(&str) -> Result<String, String> {
        let changed = changed.to_owned();
        move |flag| {
            Ok(match flag {
                "--print-openapi" => format!("{{\n  \"paths\": \"{changed}\"\n}}\n"),
                _ => format!("{{\n  \"flag\": \"{flag}\"\n}}\n"),
            })
        }
    }

    #[test]
    fn written_contracts_pass_the_check() {
        let dir = folder("written");
        write(&dir, server("a")).unwrap();
        stale(&dir, server("a")).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("openapi.json")).unwrap(),
            "{\n  \"paths\": \"a\"\n}\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stale_contracts_fail_the_check() {
        let dir = folder("stale");
        write(&dir, server("a")).unwrap();
        let why = stale(&dir, server("b")).unwrap_err();
        assert!(
            why.contains("contracts/openapi.json (from line 2)"),
            "{why}"
        );
        assert!(!why.contains("thing-descriptions.json"), "{why}");
        assert!(why.contains("`cargo xtask contracts`"), "{why}");

        std::fs::remove_file(dir.join("thing-descriptions.json")).unwrap();
        let why = stale(&dir, server("a")).unwrap_err();
        assert!(
            why.contains("contracts/thing-descriptions.json (missing)"),
            "{why}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_checkout_with_crlf_is_not_stale() {
        let dir = folder("crlf");
        write(&dir, |flag| {
            server("a")(flag).map(|json| json.replace('\n', "\r\n"))
        })
        .unwrap();
        stale(&dir, server("a")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn this_repository_commits_both() {
        // Whether they are the server's is the gate's step.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for (file, _) in CONTRACTS {
            assert!(super::folder(root).join(file).is_file(), "contracts/{file}");
        }
    }

    #[test]
    fn first_differences_are_found() {
        assert_eq!(first_difference("a\nb\nc\n", "a\nb\nc\n"), 4);
        assert_eq!(first_difference("a\nb\n", "a\nx\n"), 2);
        assert_eq!(first_difference("", "a\n"), 1);
    }
}
