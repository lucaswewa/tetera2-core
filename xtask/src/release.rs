//! `release`: a tag's release assets, built and checked on this machine (tetera2's ADR-0006).
//!
//! On a fresh clone of the tag, the tag's own xtask checks that the tag names the workspace's
//! version, runs every check as `ci` does, and, only if all of that passed, builds the server in
//! release mode, zips it under the name tetera2's ADR-0003 gives it, writes its contracts
//! beside the zip as that build prints them, and writes `SHA256SUMS`.
//! They are copied to `dist/<tag>/`. Publishing them is the owner's: pushing the tag and making
//! the GitHub release.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ci::{self, Job, Source};
use crate::contracts;
use crate::exec;
use crate::gate;
use crate::steps::Step;
use crate::sums;

const TAG: &str = "the tag names the workspace's version";
const BUILD: &str = "build: the server, in release mode";
const ZIP: &str = "zip: the server";
const CONTRACTS: &str = "contracts: openapi.json and thing-descriptions.json";
const SUMS: &str = "checksums: SHA256SUMS";

/// The platform the server is built for, in its zip's name.
const TRIPLE: &str = "x86_64-pc-windows-msvc";

/// The server's program, at the root of its zip, where tetera2's `fetch` looks for it.
const EXE: &str = "tetera2-server.exe";

/// Builds `tag`'s release assets on a fresh clone of it, into `dist/<tag>/`.
pub fn run(root: &Path, tag: &str) -> Result<(), String> {
    let tag_ref = format!("refs/tags/{tag}");
    ci::git(root, &["rev-parse", "--verify", "--quiet", &tag_ref]).map_err(|_| {
        format!(
            "`{tag}` isn't a tag of this repository: tag the commit first, with the owner's word"
        )
    })?;
    let job = Job::Release(tag.to_owned());
    let finished = ci::on_clone(root, &tag_ref, &Source::Given(tag.to_owned()), &job)?;
    if finished.failed > 0 {
        return Err(format!(
            "release {tag} failed: {} of {} steps; nothing was copied to dist/",
            finished.failed, finished.steps
        ));
    }

    let from = finished.clone.join("dist");
    let to = root.join("dist").join(tag);
    if to.exists() {
        std::fs::remove_dir_all(&to).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    std::fs::create_dir_all(&to).map_err(|e| format!("{}: {e}", to.display()))?;
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&from).map_err(|e| format!("{}: {e}", from.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_file() {
            let name = path.file_name().ok_or("a file without a name")?;
            std::fs::copy(&path, to.join(name)).map_err(|e| format!("{}: {e}", path.display()))?;
            files.push(name.to_string_lossy().into_owned());
        }
    }
    files.sort();
    let summary = finished.out.join("summary.md");
    println!("==> {tag}'s release assets, in {}:", to.display());
    for file in &files {
        println!("      {file}");
    }
    println!(
        "==> To publish them, with the owner's word:\n\
         \x20     git push origin {tag}\n\
         \x20     then make the GitHub release of {tag} with these files, and its summary,\n\
         \x20     {}, as its notes",
        summary.display()
    );
    Ok(())
}

/// Inside the clone: every step of the release, recorded in `out` for the xtask that cloned it.
pub fn in_clone(root: &Path, out: &Path, tag: &str) -> Result<(), String> {
    let (tag_root, tag_name) = (root.to_owned(), tag.to_owned());
    let mut steps = vec![Step::check(TAG, move || check_tag(&tag_root, &tag_name))];
    steps.extend(gate::checks(root));
    // A release is built only from a commit that passed everything.
    let mut cargo = Command::new("cargo");
    cargo.current_dir(root).args([
        "build",
        "--release",
        "--locked",
        "--package",
        "tetera2-server",
    ]);
    let mut build = Step::run(BUILD, cargo);
    build.needs = steps.iter().map(|step| step.name.clone()).collect();
    steps.push(build);
    let zip_root = root.to_owned();
    steps.push(
        Step::check(ZIP, move || {
            let version = workspace_version(&zip_root)?;
            let release = target_dir(&zip_root).join("release");
            zip_server(&release, &zip_root.join("dist"), &version)
        })
        .needing(BUILD),
    );
    let (contracts_root, contracts_dist) = (root.to_owned(), root.join("dist"));
    steps.push(
        Step::check(CONTRACTS, move || {
            let exe = target_dir(&contracts_root).join("release").join(EXE);
            contracts::write(&contracts_dist, |flag| contracts::printed_by(&exe, flag))
        })
        .needing(BUILD),
    );
    let dist = root.join("dist");
    steps.push(
        Step::check(SUMS, move || write_sums(&dist))
            .needing(ZIP)
            .needing(CONTRACTS),
    );
    ci::record(steps, out)
}

/// The workspace's version, `workspace.package.version` in `Cargo.toml`.
fn workspace_version(root: &Path) -> Result<String, String> {
    gate::read_toml(&root.join("Cargo.toml"))?
        .get("workspace")
        .and_then(|w| w.get("package"))
        .and_then(|p| p.get("version"))
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned)
        .ok_or_else(|| "Cargo.toml has no workspace.package.version".into())
}

/// The tag must be `v` and the workspace's version: the server's zip is named for the version,
/// and the server prints it.
fn check_tag(root: &Path, tag: &str) -> Result<(), String> {
    let version = workspace_version(root)?;
    if tag == format!("v{version}") {
        Ok(())
    } else {
        Err(format!(
            "the tag {tag} isn't v{version}, the workspace's version (Cargo.toml)"
        ))
    }
}

/// Cargo's target folder: `target/`, or another that `ci` and `release` name.
fn target_dir(root: &Path) -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(|dir| root.join(dir))
        .unwrap_or_else(|| root.join("target"))
}

/// The name of the server's zip, as tetera2's ADR-0003 gives it.
fn server_zip(version: &str) -> String {
    format!("tetera2-server-{version}-{TRIPLE}.zip")
}

/// Zips the server built in `release` into `dist`, with `tetera2-server.exe` at the zip's root.
fn zip_server(release: &Path, dist: &Path, version: &str) -> Result<(), String> {
    let exe = release.join(EXE);
    if !exe.is_file() {
        return Err(format!("{} is missing", exe.display()));
    }
    std::fs::create_dir_all(dist).map_err(|e| format!("{}: {e}", dist.display()))?;
    let zip = dist.join(server_zip(version));
    if zip.exists() {
        std::fs::remove_file(&zip).map_err(|e| format!("{}: {e}", zip.display()))?;
    }
    let output = exec::tar()
        .args(["-a", "-c", "-f"])
        .arg(&zip)
        .arg("-C")
        .arg(release)
        .arg(EXE)
        .output()
        .map_err(|e| format!("tar: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "tar: {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Writes `SHA256SUMS` beside the release assets in `dist`, as `sha256sum` writes it.
fn write_sums(dist: &Path) -> Result<(), String> {
    let mut names: Vec<String> = std::fs::read_dir(dist)
        .map_err(|e| format!("{}: {e}", dist.display()))?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != sums::SUMS)
        .collect();
    if names.is_empty() {
        return Err(format!("{} holds no release assets", dist.display()));
    }
    names.sort();
    let mut text = String::new();
    for name in &names {
        let bytes = std::fs::read(dist.join(name)).map_err(|e| format!("{name}: {e}"))?;
        text += &format!("{}  {name}\n", sums::sha256(&bytes));
    }
    std::fs::write(dist.join(sums::SUMS), text).map_err(|e| format!("{}: {e}", sums::SUMS))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tetera2-core-xtask-release-{test}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_tag_must_name_the_version() {
        let root = folder("tag");
        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace]\n[workspace.package]\nversion = \"0.3.1\"\n",
        )
        .unwrap();
        assert_eq!(check_tag(&root, "v0.3.1"), Ok(()));
        assert!(
            check_tag(&root, "v0.3.2")
                .unwrap_err()
                .contains("isn't v0.3.1")
        );
        assert!(check_tag(&root, "0.3.1").is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_zip_is_named_as_tetera2_fetches_it() {
        assert_eq!(
            server_zip("0.1.0"),
            "tetera2-server-0.1.0-x86_64-pc-windows-msvc.zip"
        );
    }

    #[test]
    fn the_zip_holds_the_server_at_its_root() {
        let dir = folder("zip");
        let (release, dist, unpacked) = (dir.join("release"), dir.join("dist"), dir.join("out"));
        std::fs::create_dir_all(&release).unwrap();
        std::fs::create_dir_all(&unpacked).unwrap();
        assert!(
            zip_server(&release, &dist, "0.3.1")
                .unwrap_err()
                .contains("missing")
        );

        std::fs::write(release.join(EXE), b"MZ, not quite a program").unwrap();
        // Beside it in the target folder, and not in the zip.
        std::fs::write(release.join("tetera2-server.pdb"), b"symbols").unwrap();
        zip_server(&release, &dist, "0.3.1").unwrap();
        // Again, over the last zip.
        zip_server(&release, &dist, "0.3.1").unwrap();
        let zip = dist.join("tetera2-server-0.3.1-x86_64-pc-windows-msvc.zip");
        let listed = exec::tar().arg("-tf").arg(&zip).output().unwrap();
        assert!(listed.status.success());
        assert_eq!(String::from_utf8_lossy(&listed.stdout).trim(), EXE);
        // Unpacked as tetera2's `fetch` unpacks it.
        let status = exec::tar()
            .arg("-xf")
            .arg(&zip)
            .arg("-C")
            .arg(&unpacked)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            std::fs::read(unpacked.join(EXE)).unwrap(),
            b"MZ, not quite a program"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn checksums_cover_every_asset() {
        let dist = folder("sums");
        std::fs::write(dist.join("b.zip"), b"abc").unwrap();
        std::fs::write(dist.join("a.json"), b"").unwrap();
        std::fs::create_dir(dist.join("not-a-file")).unwrap();
        write_sums(&dist).unwrap();
        // Written twice, SHA256SUMS doesn't list itself.
        write_sums(&dist).unwrap();
        let text = std::fs::read_to_string(dist.join(sums::SUMS)).unwrap();
        assert_eq!(
            text,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  a.json\n\
             ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  b.zip\n"
        );
        assert_eq!(sums::parse_sums(&text).unwrap().len(), 2);
        std::fs::remove_dir_all(&dist).unwrap();
    }

    #[test]
    fn an_empty_dist_is_refused() {
        let dist = folder("empty");
        assert!(write_sums(&dist).is_err());
        std::fs::remove_dir_all(&dist).unwrap();
    }
}
