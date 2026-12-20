//! Uploads, each a session's: a file put into the content store, which only its session's
//! commands may use (tetera2's ADR-0002, decision 8: a hash isn't a permission). The server's
//! `POST /content/upload` puts them, and the `import` command reads them.
//!
//! - **Which sessions uploaded each file is kept in memory,** since the core started: after a
//!   restart, a file is uploaded again before a command uses it. The same bytes are put once.
//! - **No document refers to an upload,** so no session may read one back, at `/data/{hash}` or
//!   on the data socket: a command commits what it makes of it.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use tetera2_content::{Handle, Store};

/// The uploads, put into the content store.
pub struct Uploads {
    store: Arc<Store>,
    /// The sessions that uploaded each file.
    sessions: Mutex<HashMap<Handle, BTreeSet<String>>>,
}

impl Uploads {
    /// Uploads into `store`.
    pub fn new(store: Arc<Store>) -> Uploads {
        Uploads {
            store,
            sessions: Mutex::default(),
        }
    }

    /// The store they're put in.
    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// Puts `bytes`, the session `session`'s upload: their handle. It blocks on the disk.
    pub fn put(&self, session: &str, bytes: &[u8]) -> Result<Handle, tetera2_content::Error> {
        let handle = self.store.put(bytes)?;
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions
            .entry(handle)
            .or_default()
            .insert(session.to_owned());
        Ok(handle)
    }

    /// The file `handle` names, if the session `session` uploaded it: otherwise `None`, as for
    /// a file the store hasn't. It blocks on the disk.
    pub fn get(
        &self,
        session: &str,
        handle: &Handle,
    ) -> Result<Option<Arc<[u8]>>, tetera2_content::Error> {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if !sessions
            .get(handle)
            .is_some_and(|all| all.contains(session))
        {
            return Ok(None);
        }
        drop(sessions);
        self.store.get(handle)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// A folder of the test's own, removed when this is dropped.
    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_upload_is_its_sessions_alone_whoever_put_the_same_bytes() {
        let folder = std::env::temp_dir().join(format!("tetera2-uploads-{}", std::process::id()));
        let folder = Folder(folder);
        let store = Arc::new(Store::open(&folder.0, 1 << 20).unwrap());
        let uploads = Uploads::new(Arc::clone(&store));
        let handle = uploads.put("s1", b"ply").unwrap();
        assert_eq!(
            uploads.get("s1", &handle).unwrap().as_deref(),
            Some(&b"ply"[..])
        );
        assert_eq!(uploads.get("s2", &handle).unwrap(), None);
        // Put by the store, not uploaded: no session's.
        let put = store.put(b"stl").unwrap();
        assert_eq!(uploads.get("s1", &put).unwrap(), None);

        assert_eq!(uploads.put("s2", b"ply").unwrap(), handle);
        assert!(uploads.get("s2", &handle).unwrap().is_some());
        assert!(uploads.get("s1", &handle).unwrap().is_some());
    }
}
