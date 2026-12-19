//! The gate: every check, in the order a failure is cheapest to find (tetera2's ADR-0006).
//! `cargo xtask gate` runs it on the working tree; `cargo xtask ci` runs it on a fresh clone of
//! a commit.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::contracts;
use crate::steps::{self, Step};

/// The server's feature for its tests: routes that put content and start sessions. The tests
/// run with it, and clippy checks the code both with it and as a release is built, without it.
const TEST_ROUTES: &str = "tetera2-server/testing";

/// The gate's steps for the repository at `root`.
pub fn checks(root: &Path) -> Vec<Step> {
    let cargo = |args: &[&str]| {
        let mut command = Command::new("cargo");
        command.current_dir(root).args(args);
        command
    };
    let lock_root = root.to_owned();
    let contracts_root = root.to_owned();

    vec![
        Step::check("lockfile: nothing from a local checkout", move || {
            check_lockfile(&lock_root)
        }),
        Step::run("cargo fmt", cargo(&["fmt", "--all", "--check"])),
        Step::run(
            "cargo clippy",
            cargo(&[
                "clippy",
                "--workspace",
                "--all-targets",
                "--locked",
                "--",
                "-D",
                "warnings",
            ]),
        ),
        Step::run(
            "cargo clippy: with the test routes",
            cargo(&[
                "clippy",
                "--workspace",
                "--all-targets",
                "--locked",
                "--features",
                TEST_ROUTES,
                "--",
                "-D",
                "warnings",
            ]),
        ),
        Step::run(
            "cargo test",
            cargo(&["test", "--workspace", "--locked", "--features", TEST_ROUTES]),
        ),
        Step::check("contracts: what the server writes", move || {
            contracts::check(&contracts_root)
        }),
        // Errors only: the duplicate versions it warns of are noise here.
        Step::run(
            "cargo deny: licences, advisories, sources",
            cargo(&["deny", "--locked", "--log-level", "error", "check"]),
        ),
    ]
}

/// Runs the gate on the working tree, stopping at the first failure.
pub fn run(root: &Path) -> Result<(), String> {
    steps::on_terminal(checks(root))?;
    println!("==> the gate passed");
    Ok(())
}

/// Refuses a `Cargo.lock` that points outside the repository: a `[patch]` left from working on
/// two repositories at once (tetera2's ADR-0003).
fn check_lockfile(root: &Path) -> Result<(), String> {
    let lock =
        std::fs::read_to_string(root.join("Cargo.lock")).map_err(|e| format!("Cargo.lock: {e}"))?;
    let local = local_cargo_packages(&lock, &members(root)?);
    if local.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Cargo.lock has packages from a local folder, through a [patch]: {}",
            local.join(", ")
        ))
    }
}

/// The packages of a `Cargo.lock` without a source that aren't the workspace's own `members`.
fn local_cargo_packages(lock: &str, members: &[String]) -> Vec<String> {
    lock.split("[[package]]")
        .skip(1)
        .filter(|package| {
            !package
                .lines()
                .any(|l| l.trim_start().starts_with("source = "))
        })
        .filter_map(|package| {
            package
                .lines()
                .find_map(|l| l.trim_start().strip_prefix("name = "))
                .map(|name| name.trim_matches('"').to_owned())
        })
        .filter(|name| !members.contains(name))
        .collect()
}

/// The workspace's own packages: the name of each member that `Cargo.toml`'s
/// `workspace.members` lists, where `folder/*` stands for each folder of `folder` with a
/// `Cargo.toml`. They are the only packages in `Cargo.lock` without a source.
fn members(root: &Path) -> Result<Vec<String>, String> {
    let manifest = read_toml(&root.join("Cargo.toml"))?;
    let listed = manifest
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(|m| m.as_array())
        .ok_or("Cargo.toml has no workspace.members")?;
    let mut folders: Vec<PathBuf> = Vec::new();
    for member in listed {
        let member = member
            .as_str()
            .ok_or("Cargo.toml: a workspace member that isn't a string")?;
        if let Some(parent) = member.strip_suffix("/*") {
            let parent = root.join(parent);
            let entries =
                std::fs::read_dir(&parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            for entry in entries {
                let path = entry.map_err(|e| e.to_string())?.path();
                if path.join("Cargo.toml").is_file() {
                    folders.push(path);
                }
            }
        } else if member.contains(['*', '?', '[']) {
            return Err(format!(
                "Cargo.toml: xtask reads a member as a folder or `folder/*`, not `{member}`"
            ));
        } else {
            folders.push(root.join(member));
        }
    }
    let mut names = folders
        .iter()
        .map(|folder| {
            let path = folder.join("Cargo.toml");
            read_toml(&path)?
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(|n| n.as_str())
                .map(ToOwned::to_owned)
                .ok_or_else(|| format!("{} has no package.name", path.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    names.sort();
    Ok(names)
}

/// Reads a TOML file, such as a `Cargo.toml`.
pub fn read_toml(path: &Path) -> Result<toml::Table, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_from_a_patch_are_found() {
        let lock = r#"
[[package]]
name = "serde"
version = "1.0.228"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "xtask"
version = "0.1.0"

[[package]]
name = "tetera2-protocol"
version = "0.1.0"
"#;
        assert_eq!(
            local_cargo_packages(lock, &["xtask".to_owned()]),
            vec!["tetera2-protocol".to_owned()]
        );
    }

    #[test]
    fn the_members_are_read_from_the_workspace() {
        let root =
            std::env::temp_dir().join(format!("tetera2-core-xtask-members-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/*\", \"xtask\"]\n",
        );
        write("crates/b/Cargo.toml", "[package]\nname = \"tetera2-b\"\n");
        write("crates/a/Cargo.toml", "[package]\nname = \"tetera2-a\"\n");
        // A folder of crates/ without a manifest isn't a member.
        write("crates/notes/README.md", "");
        write("xtask/Cargo.toml", "[package]\nname = \"xtask\"\n");
        assert_eq!(members(&root).unwrap(), ["tetera2-a", "tetera2-b", "xtask"]);

        write(
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/tetera2-*\"]\n",
        );
        assert!(members(&root).unwrap_err().contains("crates/tetera2-*"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn this_workspace_has_the_server_and_xtask() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let members = members(root).unwrap();
        assert!(
            members.contains(&"tetera2-server".to_owned()),
            "{members:?}"
        );
        assert!(members.contains(&"xtask".to_owned()), "{members:?}");
    }
}
