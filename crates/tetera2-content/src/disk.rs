//! Blobs on disk, each in a file named by its handle, in a folder named by the handle's first two
//! digits, so that no folder holds more than a 256th of them: `af\af1349b9…3262`.
//!
//! - **A blob is written whole before it takes its name:** into `partial\`, synced to the disk,
//!   then renamed. A reader finds a blob whole or not at all, and a crash leaves at most a
//!   partial file, never a blob that is wrong.
//! - **A blob that is there already isn't written again,** and two writers of one blob at once
//!   both succeed: they write the same bytes.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Error, Handle};

/// Numbers this process's partial files, so that no two writers share one.
static PARTIAL: AtomicU64 = AtomicU64::new(0);

/// The blobs in a folder.
pub(crate) struct Disk {
    folder: PathBuf,
    /// Where blobs are written before they take their names.
    partial: PathBuf,
}

impl Disk {
    /// The blobs in `folder`, which is made if it isn't there.
    pub(crate) fn open(folder: &Path) -> Result<Disk, Error> {
        let partial = folder.join("partial");
        fs::create_dir_all(&partial).map_err(|e| failed(&partial, e))?;
        Ok(Disk {
            folder: folder.to_owned(),
            partial,
        })
    }

    /// Whether the blob `handle` names is on disk.
    pub(crate) fn has(&self, handle: &Handle) -> Result<bool, Error> {
        let path = self.path(handle);
        path.try_exists().map_err(|e| failed(&path, e))
    }

    /// The bytes of the blob that `handle` names, as its file holds them, if it's there.
    pub(crate) fn read(&self, handle: &Handle) -> Result<Option<Vec<u8>>, Error> {
        let path = self.path(handle);
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(failed(&path, e)),
        }
    }

    /// Writes `bytes`, the blob that `handle` names, unless it's there already.
    pub(crate) fn write(&self, handle: &Handle, bytes: &[u8]) -> Result<(), Error> {
        if self.has(handle)? {
            return Ok(());
        }
        let path = self.path(handle);
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).map_err(|e| failed(folder, e))?;
        }
        let partial = self.partial.join(format!(
            "{handle}-{}-{}",
            std::process::id(),
            PARTIAL.fetch_add(1, Ordering::Relaxed)
        ));
        match write_synced(&partial, bytes).and_then(|()| fs::rename(&partial, &path)) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = fs::remove_file(&partial);
                // Another writer may have put it first: then it's there, and the same.
                if self.has(handle)? {
                    Ok(())
                } else {
                    Err(failed(&path, e))
                }
            }
        }
    }

    /// The file of the blob that `handle` names.
    fn path(&self, handle: &Handle) -> PathBuf {
        let name = handle.to_string();
        self.folder.join(&name[..2]).join(name)
    }
}

/// Writes `bytes` to a new file at `path`, and waits until the disk has them.
fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn failed(path: &Path, source: io::Error) -> Error {
    Error::Io {
        path: path.to_owned(),
        source,
    }
}
