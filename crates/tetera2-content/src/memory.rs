//! Blobs in memory: those used last, up to a budget of bytes. Past it, the blob used longest ago
//! goes first, and a blob larger than the whole budget isn't kept at all.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::Handle;

/// The blobs used last.
pub(crate) struct Memory {
    budget: usize,
    /// The bytes of the blobs kept.
    used: usize,
    /// Counts uses, to order them.
    clock: u64,
    blobs: HashMap<Handle, Kept>,
    /// The blobs kept, by their last use: the first is the one used longest ago.
    by_use: BTreeMap<u64, Handle>,
}

/// A blob kept, and when it was last used.
struct Kept {
    bytes: Arc<[u8]>,
    used: u64,
}

impl Memory {
    /// Nothing kept yet, and at most `budget` bytes of blobs.
    pub(crate) fn new(budget: usize) -> Memory {
        Memory {
            budget,
            used: 0,
            clock: 0,
            blobs: HashMap::new(),
            by_use: BTreeMap::new(),
        }
    }

    /// The blob that `handle` names, if it's kept: it is now the one used last.
    pub(crate) fn get(&mut self, handle: &Handle) -> Option<Arc<[u8]>> {
        let kept = self.blobs.get_mut(handle)?;
        self.by_use.remove(&kept.used);
        self.clock += 1;
        kept.used = self.clock;
        self.by_use.insert(self.clock, *handle);
        Some(Arc::clone(&kept.bytes))
    }

    /// Keeps `bytes`, the blob that `handle` names, as the one used last, and lets go of those
    /// used longest ago until the blobs kept fit the budget.
    pub(crate) fn keep(&mut self, handle: Handle, bytes: Arc<[u8]>) {
        if bytes.len() > self.budget || self.get(&handle).is_some() {
            return;
        }
        self.clock += 1;
        self.used += bytes.len();
        self.blobs.insert(
            handle,
            Kept {
                bytes,
                used: self.clock,
            },
        );
        self.by_use.insert(self.clock, handle);
        while self.used > self.budget {
            let Some((_, oldest)) = self.by_use.pop_first() else {
                break;
            };
            if let Some(kept) = self.blobs.remove(&oldest) {
                self.used -= kept.bytes.len();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(n: u8) -> Handle {
        Handle::from_bytes([n; Handle::LENGTH])
    }

    fn bytes(length: usize) -> Arc<[u8]> {
        vec![0; length].into()
    }

    #[test]
    fn past_its_budget_the_blob_used_longest_ago_goes_first() {
        let mut memory = Memory::new(10);
        memory.keep(handle(1), bytes(4));
        memory.keep(handle(2), bytes(4));
        assert!(memory.get(&handle(1)).is_some(), "1 is now used last");
        memory.keep(handle(3), bytes(4));
        assert!(memory.get(&handle(2)).is_none(), "2 was used longest ago");
        assert!(memory.get(&handle(1)).is_some());
        assert!(memory.get(&handle(3)).is_some());
        assert_eq!(memory.used, 8);
    }

    #[test]
    fn a_blob_larger_than_the_budget_isnt_kept() {
        let mut memory = Memory::new(10);
        memory.keep(handle(1), bytes(4));
        memory.keep(handle(2), bytes(11));
        assert!(memory.get(&handle(2)).is_none());
        assert!(memory.get(&handle(1)).is_some(), "nothing let go for it");
    }

    #[test]
    fn a_blob_kept_twice_counts_once() {
        let mut memory = Memory::new(10);
        memory.keep(handle(1), bytes(6));
        memory.keep(handle(1), bytes(6));
        assert_eq!(memory.used, 6);
        assert_eq!(memory.blobs.len(), memory.by_use.len());
    }

    #[test]
    fn a_blob_can_take_the_whole_budget() {
        let mut memory = Memory::new(10);
        memory.keep(handle(1), bytes(4));
        memory.keep(handle(2), bytes(10));
        assert!(memory.get(&handle(1)).is_none());
        assert!(memory.get(&handle(2)).is_some());
        assert_eq!(memory.used, 10);
    }
}
