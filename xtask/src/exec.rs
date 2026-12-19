//! Running other programs: tar.

use std::path::PathBuf;
use std::process::Command;

/// Windows' own tar, which reads and writes zip files. Git Bash's GNU tar, first on its PATH,
/// does neither.
pub fn tar() -> Command {
    if cfg!(windows) {
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        Command::new(PathBuf::from(system).join("System32").join("tar.exe"))
    } else {
        Command::new("tar")
    }
}
