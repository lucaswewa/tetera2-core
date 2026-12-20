//! The tetera2 core's content store: bulk data under immutable handles (tetera2's ADR-0002).
//!
//! - **A blob is named by its content:** its [`Handle`] is the BLAKE3 hash of its bytes
//!   (tetera2-protocol), so a handle names one content for ever. A blob is put, never changed.
//! - **On disk,** in a folder of the data root, each blob in a file of its own, named by its
//!   handle. It is written whole and synced before it takes that name, so a crash leaves no blob
//!   half-written, and it survives a restart.
//! - **In memory,** the blobs used last, up to a budget of bytes, shared as `Arc<[u8]>`
//!   (ADR-0002, decision 7: content in the same process).
//! - **What is read is what was put:** a file whose bytes aren't the content its name is the
//!   hash of is refused, as [`Error::Corrupt`], and never given out.
//! - **A hash isn't a permission** (ADR-0002, decision 8). The store keeps which documents refer
//!   to each blob, and [`Store::read`], the read check, gives a blob only to a reader who may read
//!   one of them. To anyone else, a blob it has is answered as one it hasn't, so that a reader
//!   can't learn by a hash what the store holds.

mod disk;
mod memory;

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub use tetera2_protocol::Handle;

use disk::Disk;
use memory::Memory;

/// A document, as the store knows it: by the number the core gives it. The store only compares
/// them, to know which documents refer to a blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocumentId(pub u64);

/// Why the store can't do what it was asked.
#[derive(Debug)]
pub enum Error {
    /// The disk refused: reading, writing, or making a folder.
    Io {
        /// The file or the folder.
        path: PathBuf,
        /// What the system said.
        source: std::io::Error,
    },
    /// A blob's file holds other bytes than the content its name is the hash of: changed or
    /// damaged on disk.
    Corrupt {
        /// The blob's name.
        handle: Handle,
    },
    /// A document refers to a blob that the store doesn't have.
    Missing {
        /// The blob's name.
        handle: Handle,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Corrupt { handle } => write!(
                f,
                "the file of {handle} holds other content: changed or damaged on disk"
            ),
            Error::Missing { handle } => write!(f, "the content store hasn't {handle}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Corrupt { .. } | Error::Missing { .. } => None,
        }
    }
}

/// The content store: blobs by their handles, on disk and in memory, and the documents that
/// refer to them. It is shared by threads, and its methods block on the disk.
pub struct Store {
    disk: Disk,
    /// The most bytes of blobs kept in memory.
    budget: usize,
    memory: Mutex<Memory>,
    /// The documents that refer to each blob. A blob that none refers to isn't here.
    references: Mutex<HashMap<Handle, BTreeSet<DocumentId>>>,
}

impl Store {
    /// The store in `folder`, made if it isn't there, keeping at most `memory` bytes of blobs in
    /// memory.
    pub fn open(folder: &Path, memory: usize) -> Result<Store, Error> {
        Ok(Store {
            disk: Disk::open(folder)?,
            budget: memory,
            memory: Mutex::new(Memory::new(memory)),
            references: Mutex::default(),
        })
    }

    /// Puts `bytes`, and returns their handle. Putting what the store has writes nothing.
    pub fn put(&self, bytes: &[u8]) -> Result<Handle, Error> {
        let handle = handle_of(bytes);
        self.disk.write(&handle, bytes)?;
        // Copied only if memory may keep it, and outside the lock, which readers wait for.
        if bytes.len() <= self.budget {
            let kept = Arc::from(bytes);
            lock(&self.memory).keep(handle, kept);
        }
        Ok(handle)
    }

    /// The blob that `handle` names, if the store has it: for the core's own use, never on a
    /// client's behalf. [`read`](Self::read) is for them.
    pub fn get(&self, handle: &Handle) -> Result<Option<Arc<[u8]>>, Error> {
        if let Some(bytes) = lock(&self.memory).get(handle) {
            return Ok(Some(bytes));
        }
        let Some(bytes) = self.disk.read(handle)? else {
            return Ok(None);
        };
        if handle_of(&bytes) != *handle {
            return Err(Error::Corrupt { handle: *handle });
        }
        let bytes: Arc<[u8]> = bytes.into();
        lock(&self.memory).keep(*handle, Arc::clone(&bytes));
        Ok(Some(bytes))
    }

    /// Records that `document` refers to the blob `handle` names, which the store must have. A
    /// document refers to a blob or doesn't, however many times it uses it.
    pub fn refer(&self, document: DocumentId, handle: &Handle) -> Result<(), Error> {
        if !self.disk.has(handle)? {
            return Err(Error::Missing { handle: *handle });
        }
        lock(&self.references)
            .entry(*handle)
            .or_default()
            .insert(document);
        Ok(())
    }

    /// Records that `document` no longer refers to the blob `handle` names. The blob stays in the
    /// store.
    pub fn release(&self, document: DocumentId, handle: &Handle) {
        let mut references = lock(&self.references);
        if let Some(documents) = references.get_mut(handle) {
            documents.remove(&document);
            if documents.is_empty() {
                references.remove(handle);
            }
        }
    }

    /// The read check: the blob `handle` names, for a reader who may read the documents that
    /// `may_read` accepts, if one of them refers to it.
    ///
    /// Otherwise `None`, whether the store has the blob or not. The blob is looked for only once
    /// a document the reader may read refers to it, so the store does the same for both, and a
    /// reader can't tell them apart. `may_read` is asked with the store's references locked: it
    /// must not use the store.
    pub fn read(
        &self,
        handle: &Handle,
        may_read: impl Fn(DocumentId) -> bool,
    ) -> Result<Option<Arc<[u8]>>, Error> {
        let readable = lock(&self.references)
            .get(handle)
            .is_some_and(|documents| documents.iter().any(|&document| may_read(document)));
        if !readable {
            return Ok(None);
        }
        // A document refers to it, so the store had it: gone, it was lost.
        match self.get(handle)? {
            Some(bytes) => Ok(Some(bytes)),
            None => Err(Error::Missing { handle: *handle }),
        }
    }
}

/// The handle of `bytes`: their BLAKE3 hash.
fn handle_of(bytes: &[u8]) -> Handle {
    Handle::from_bytes(*blake3::hash(bytes).as_bytes())
}

/// Locks `mutex`, even after a thread panicked holding it: each method leaves what it guards
/// whole.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A folder of the test's own, removed when this is dropped.
    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Folder {
            let folder = std::env::temp_dir().join(format!(
                "tetera2-content-test-{test}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&folder);
            Folder(folder)
        }

        /// The file of the blob that `handle` names.
        fn file(&self, handle: &Handle) -> PathBuf {
            let name = handle.to_string();
            self.0.join(&name[..2]).join(name)
        }

        /// How many files the folder `name` of the store holds.
        fn files_in(&self, name: &str) -> usize {
            fs::read_dir(self.0.join(name)).unwrap().count()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const MEMORY: usize = 1 << 20;

    /// BLAKE3 of no bytes, from BLAKE3's test vectors.
    const EMPTY: &str = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";

    const ONE: DocumentId = DocumentId(1);
    const TWO: DocumentId = DocumentId(2);

    #[test]
    fn a_blob_is_named_by_the_blake3_hash_of_its_bytes() {
        let folder = Folder::new("named");
        let store = Store::open(&folder.0, MEMORY).unwrap();
        assert_eq!(store.put(b"").unwrap().to_string(), EMPTY);
        let handle = store.put(b"a mesh's cluster").unwrap();
        assert_eq!(
            handle.as_bytes(),
            blake3::hash(b"a mesh's cluster").as_bytes()
        );
        assert_eq!(
            store.get(&handle).unwrap().as_deref(),
            Some(&b"a mesh's cluster"[..])
        );
        assert_eq!(fs::read(folder.file(&handle)).unwrap(), b"a mesh's cluster");
    }

    #[test]
    fn a_blob_survives_a_restart() {
        let folder = Folder::new("restart");
        let handle = Store::open(&folder.0, MEMORY)
            .unwrap()
            .put(b"kept")
            .unwrap();
        let store = Store::open(&folder.0, MEMORY).unwrap();
        assert_eq!(store.get(&handle).unwrap().as_deref(), Some(&b"kept"[..]));
    }

    #[test]
    fn a_blob_put_again_is_the_same_and_one_file() {
        let folder = Folder::new("again");
        // Without memory, the disk is asked both times.
        let store = Store::open(&folder.0, 0).unwrap();
        let handle = store.put(b"once").unwrap();
        assert_eq!(store.put(b"once").unwrap(), handle);
        let name = handle.to_string();
        assert_eq!(folder.files_in(&name[..2]), 1);
        assert_eq!(folder.files_in("partial"), 0);
    }

    #[test]
    fn writers_of_one_blob_at_once_make_one_file() {
        let folder = Folder::new("writers");
        let store = Store::open(&folder.0, 0).unwrap();
        let handles: Vec<Handle> = std::thread::scope(|scope| {
            let writers: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| store.put(b"the same bytes").unwrap()))
                .collect();
            writers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        assert!(handles.iter().all(|&h| h == handles[0]), "{handles:?}");
        let name = handles[0].to_string();
        assert_eq!(folder.files_in(&name[..2]), 1);
        assert_eq!(folder.files_in("partial"), 0);
        assert_eq!(
            fs::read(folder.file(&handles[0])).unwrap(),
            b"the same bytes"
        );
    }

    #[test]
    fn a_file_that_isnt_its_names_content_is_refused() {
        let folder = Folder::new("corrupt");
        let handle = Store::open(&folder.0, MEMORY)
            .unwrap()
            .put(b"as it was put")
            .unwrap();
        fs::write(folder.file(&handle), b"changed on disk").unwrap();
        let store = Store::open(&folder.0, MEMORY).unwrap();
        assert!(
            matches!(store.get(&handle), Err(Error::Corrupt { handle: h }) if h == handle),
            "the changed bytes are never given out"
        );
        store.refer(ONE, &handle).unwrap();
        assert!(matches!(
            store.read(&handle, |_| true),
            Err(Error::Corrupt { .. })
        ));
    }

    #[test]
    fn without_memory_blobs_are_read_from_the_disk() {
        let folder = Folder::new("disk");
        let store = Store::open(&folder.0, 0).unwrap();
        let handle = store.put(b"on disk only").unwrap();
        assert_eq!(
            store.get(&handle).unwrap().as_deref(),
            Some(&b"on disk only"[..])
        );
        fs::remove_file(folder.file(&handle)).unwrap();
        assert_eq!(store.get(&handle).unwrap(), None, "nothing kept in memory");
    }

    #[test]
    fn a_blob_put_is_kept_in_memory_only_within_the_budget() {
        let folder = Folder::new("memory");
        let store = Store::open(&folder.0, 8).unwrap();
        let within = store.put(b"8 bytes!").unwrap();
        let past = store.put(b"9 bytes!!").unwrap();
        for handle in [within, past] {
            fs::remove_file(folder.file(&handle)).unwrap();
        }
        let kept = store.get(&within).unwrap();
        assert_eq!(kept.as_deref(), Some(&b"8 bytes!"[..]), "kept in memory");
        assert_eq!(
            store.get(&past).unwrap(),
            None,
            "past the budget, only on disk"
        );
    }

    #[test]
    fn a_blob_is_read_only_through_a_document_the_reader_may_read() {
        let folder = Folder::new("read");
        let store = Store::open(&folder.0, MEMORY).unwrap();
        let handle = store.put(b"a cluster").unwrap();
        let read = |may_read: &dyn Fn(DocumentId) -> bool| {
            store.read(&handle, may_read).unwrap().is_some()
        };

        assert!(!read(&|_| true), "no document refers to it");
        store.refer(ONE, &handle).unwrap();
        assert!(read(&|document| document == ONE));
        assert!(
            !read(&|document| document == TWO),
            "a hash isn't a permission"
        );

        store.refer(TWO, &handle).unwrap();
        store.release(ONE, &handle);
        assert!(!read(&|document| document == ONE));
        assert!(read(&|document| document == TWO));

        store.release(TWO, &handle);
        assert!(!read(&|_| true));
        assert!(store.get(&handle).unwrap().is_some(), "still in the store");
    }

    #[test]
    fn a_document_refers_to_a_blob_once() {
        let folder = Folder::new("once");
        let store = Store::open(&folder.0, MEMORY).unwrap();
        let handle = store.put(b"used twice").unwrap();
        store.refer(ONE, &handle).unwrap();
        store.refer(ONE, &handle).unwrap();
        store.release(ONE, &handle);
        assert_eq!(store.read(&handle, |_| true).unwrap(), None);
    }

    #[test]
    fn a_blob_no_readable_document_refers_to_is_answered_as_one_the_store_hasnt() {
        let folder = Folder::new("unreadable");
        let store = Store::open(&folder.0, MEMORY).unwrap();
        let handle = store.put(b"another reader's").unwrap();
        store.refer(ONE, &handle).unwrap();
        let absent = Handle::from_bytes([0; Handle::LENGTH]);
        assert_eq!(
            store.read(&handle, |document| document == TWO).unwrap(),
            None
        );
        assert_eq!(store.read(&absent, |_| true).unwrap(), None);
    }

    #[test]
    fn a_document_refers_only_to_what_the_store_has() {
        let folder = Folder::new("missing");
        let store = Store::open(&folder.0, MEMORY).unwrap();
        let absent = Handle::from_bytes([7; Handle::LENGTH]);
        assert!(matches!(
            store.refer(ONE, &absent),
            Err(Error::Missing { handle }) if handle == absent
        ));
        assert_eq!(store.read(&absent, |_| true).unwrap(), None);
    }

    #[test]
    fn a_blob_lost_from_the_disk_fails_its_reads() {
        let folder = Folder::new("lost");
        let store = Store::open(&folder.0, 0).unwrap();
        let handle = store.put(b"lost").unwrap();
        store.refer(ONE, &handle).unwrap();
        fs::remove_file(folder.file(&handle)).unwrap();
        assert!(matches!(
            store.read(&handle, |document| document == ONE),
            Err(Error::Missing { .. })
        ));
    }

    #[test]
    fn a_store_cant_be_opened_on_a_file() {
        let folder = Folder::new("on-a-file");
        fs::create_dir_all(&folder.0).unwrap();
        let file = folder.0.join("a file");
        fs::write(&file, b"").unwrap();
        assert!(matches!(Store::open(&file, MEMORY), Err(Error::Io { .. })));
    }
}
