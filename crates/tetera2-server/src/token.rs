//! The local token (tetera2's ADR-0004): a fresh random secret each time the server starts
//! managed, in a file that the desktop app reads once, and that is removed when the server
//! stops.
//!
//! The file is in `%LOCALAPPDATA%\tetera2\tokens\`, named for the server's process, so that two
//! servers never share one. Only the account the server runs as may read it:
//!
//! - `%LOCALAPPDATA%`'s own permissions aren't enough. They let SYSTEM and administrators in, and
//!   other programs may add their own: on the owner's machine, a sandbox's group may read it.
//! - So before each token is written, Windows' `icacls` limits the `tokens` folder to the
//!   account alone, by its SID from `whoami`, with nothing inherited. Safe Rust has no API for a
//!   file's permissions, and this needs no crate.
//! - The token's file is then made anew in the folder, and takes the folder's permissions. No
//!   other account ever had a moment in which it could open the file.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A token, in its file, which is removed when this is dropped.
pub struct Token {
    path: PathBuf,
    secret: String,
}

impl Token {
    /// Writes a fresh token in `folder`, which is created if it doesn't exist and limited to the
    /// account the server runs as.
    pub fn write(folder: &Path) -> Result<Token, String> {
        let failed =
            |e: std::io::Error| format!("can't write the token in {}: {e}", folder.display());
        std::fs::create_dir_all(folder).map_err(failed)?;
        restrict(folder)?;
        let path = std::path::absolute(folder.join(format!("core-{}.token", std::process::id())))
            .map_err(failed)?;
        // A file left by a server that didn't stop, whose process ID this one has, is replaced,
        // not reused: a new file takes the folder's permissions.
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(e)),
            _ => {}
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(failed)?;
        // From here on, a failure removes the file.
        let token = Token {
            path,
            secret: secret()?,
        };
        file.write_all(token.secret.as_bytes()).map_err(failed)?;
        file.sync_all().map_err(failed)?;
        Ok(token)
    }

    /// The file's absolute path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The token itself, as the file holds it.
    pub fn secret(&self) -> &str {
        &self.secret
    }
}

impl std::fmt::Debug for Token {
    /// The path only: the secret stays out of the logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Token")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.path) {
            tracing::warn!("can't remove the token, {}: {e}", self.path.display());
        }
    }
}

/// The token's folder: `%LOCALAPPDATA%\tetera2\tokens\`.
pub fn folder() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|local| !local.is_empty())
        .map(|local| PathBuf::from(local).join("tetera2").join("tokens"))
        .ok_or_else(|| "LOCALAPPDATA isn't set, so there is nowhere to write the token".into())
}

/// 32 random bytes from the operating system, in lower-case hex.
pub fn secret() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("can't make a token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Limits `folder`, and what is made in it from now on, to the account the server runs as:
/// full control for it alone, and nothing inherited from the folders above.
fn restrict(folder: &Path) -> Result<(), String> {
    let sid = account_sid()?;
    let output = system32("icacls.exe")
        .arg(folder)
        .args(["/inheritance:r", "/grant:r"])
        .arg(format!("*{sid}:(OI)(CI)F"))
        .output();
    succeeded("icacls", output)
        .map(|_| ())
        .map_err(|why| format!("can't limit {} to this account: {why}", folder.display()))
}

/// The SID of the account the server runs as, from `whoami /user`.
fn account_sid() -> Result<String, String> {
    let output = succeeded(
        "whoami",
        system32("whoami.exe")
            .args(["/user", "/fo", "csv", "/nh"])
            .output(),
    )?;
    let text = String::from_utf8_lossy(&output.stdout);
    sid_in(&text).ok_or_else(|| format!("`whoami /user` gave no SID: {}", text.trim()))
}

/// The SID in `whoami /user /fo csv /nh`'s line: `"computer\name","S-1-5-21-…"`.
fn sid_in(csv: &str) -> Option<String> {
    let sid = csv.trim().rsplit(',').next()?.trim_matches('"');
    let valid = sid.starts_with("S-1-") && sid[4..].chars().all(|c| c.is_ascii_digit() || c == '-');
    valid.then(|| sid.to_owned())
}

/// A program of Windows' own, by its full path: never one that the `PATH` finds first. Started
/// without a console window, as the server may be a windowed app's sidecar.
fn system32(program: &str) -> Command {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut command = Command::new(PathBuf::from(windows).join("System32").join(program));
    hide_console(&mut command);
    command
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

/// The program's output, if it ran and succeeded.
fn succeeded(name: &str, output: std::io::Result<Output>) -> Result<Output, String> {
    let output = output.map_err(|e| format!("can't run {name}: {e}"))?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(format!(
            "{name}: {}: {}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout).trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tetera2-server-token-{test}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// `path`'s permissions, as SDDL: `D:PAI(A;;FA;;;S-1-5-21-…)`.
    fn sddl(path: &Path, scratch: &Path) -> String {
        let saved = scratch.join("acl.txt");
        succeeded(
            "icacls",
            system32("icacls.exe")
                .arg(path)
                .arg("/save")
                .arg(&saved)
                .output(),
        )
        .unwrap();
        // UTF-16LE: the file's name on one line, its SDDL on the next.
        let bytes = std::fs::read(&saved).unwrap();
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        let text = String::from_utf16_lossy(&units);
        let line = text.lines().nth(1).unwrap_or_default();
        line.trim_start_matches('\u{feff}').trim().to_owned()
    }

    #[test]
    fn secrets_are_fresh_hex() {
        let (a, b) = (secret().unwrap(), secret().unwrap());
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')), "{a}");
        assert_ne!(a, b);
    }

    #[test]
    fn sids_are_read_from_whoami() {
        assert_eq!(
            sid_in("\"desk\\a, b\",\"S-1-5-21-1-2-3-1005\"\r\n"),
            Some("S-1-5-21-1-2-3-1005".to_owned())
        );
        assert_eq!(sid_in("\"desk\\a\",\"nobody\""), None);
        assert_eq!(sid_in(""), None);
        assert!(account_sid().unwrap().starts_with("S-1-5-"));
    }

    #[test]
    fn the_token_is_written_and_removed() {
        let dir = folder("written");
        let token = Token::write(&dir.join("tokens")).unwrap();
        let path = token.path().to_owned();
        assert!(path.is_absolute());
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            format!("core-{}.token", std::process::id())
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), token.secret());
        assert_eq!(token.secret().len(), 64);
        assert!(!format!("{token:?}").contains(token.secret()));
        drop(token);
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_this_account_may_read_the_token() {
        let dir = folder("acl");
        std::fs::create_dir_all(&dir).unwrap();
        let token = Token::write(&dir.join("tokens")).unwrap();
        let sid = account_sid().unwrap();
        // The folder is protected (P): it inherits nothing from the temporary folder, whatever
        // that allows. One entry: this account, full control (FA), for the folder and what is
        // made in it (OICI).
        assert_eq!(
            sddl(&dir.join("tokens"), &dir),
            format!("D:PAI(A;OICI;FA;;;{sid})")
        );
        // The file has that entry alone, inherited (ID) from the folder.
        assert_eq!(sddl(token.path(), &dir), format!("D:AI(A;ID;FA;;;{sid})"));
        drop(token);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_left_behind_is_replaced() {
        let dir = folder("left");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("core-{}.token", std::process::id()));
        std::fs::write(&path, "an old token").unwrap();
        let token = Token::write(&dir).unwrap();
        let text = std::fs::read_to_string(token.path()).unwrap();
        assert_ne!(text, "an old token");
        assert_eq!(text.len(), 64);
        drop(token);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
