//! The changes the writer applied last, kept for the clients that follow the document, so that
//! one that reconnects resumes where it left off (tetera2's ADR-0002, decision 4).

use std::collections::VecDeque;
use std::sync::Arc;

use crate::{Change, Version};

/// How many of the changes applied last are retained. A client that resumes from further back
/// is sent a snapshot instead, and one that falls further behind is cut off: it's also each
/// client's bound.
pub const RETAINED: usize = 1_000;

/// How many bytes of JSON the changes retained take at most: 8 MiB. The last change is retained
/// whatever its size.
pub const RETAINED_BYTES: usize = 8 << 20;

/// Changes the document applied, in version order, each in the protocol's JSON: what a client
/// that follows the document is sent in one message.
#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    /// Each change's JSON, the oldest first. None, when the client is up to date.
    pub changes: Vec<Arc<str>>,
    /// The latest version, which the last of them made: the client is up to date once it has
    /// them.
    pub last: Version,
}

/// The changes applied last, the oldest first: as many as the bounds allow, and always the last.
#[derive(Debug)]
pub(crate) struct Retained {
    /// Each change's version and JSON. The versions follow each other, as each transaction
    /// makes the next.
    changes: VecDeque<(Version, Arc<str>)>,
    /// The bytes of their JSON, all together.
    bytes: usize,
    /// The bounds: how many changes, and how many bytes.
    most: (usize, usize),
}

impl Retained {
    /// None yet, and at most [`RETAINED`] of them, in [`RETAINED_BYTES`], to come.
    pub(crate) fn new() -> Retained {
        Retained::within(RETAINED, RETAINED_BYTES)
    }

    /// None yet, and at most `changes` of them, in `bytes`, to come.
    pub(crate) fn within(changes: usize, bytes: usize) -> Retained {
        Retained {
            changes: VecDeque::new(),
            bytes: 0,
            most: (changes, bytes),
        }
    }

    /// Retains the change that made `version`, the one after the last retained, as `json`;
    /// forgets the oldest, past a bound.
    pub(crate) fn push(&mut self, version: Version, json: Arc<str>) {
        self.bytes += json.len();
        self.changes.push_back((version, json));
        let (changes, bytes) = self.most;
        while self.changes.len() > changes || (self.bytes > bytes && self.changes.len() > 1) {
            let Some((_, oldest)) = self.changes.pop_front() else {
                break;
            };
            self.bytes -= oldest.len();
        }
    }

    /// The changes after `version`, up to `latest`, the version of the last retained: none if
    /// `version` is `latest`. `None` if some of them are no longer retained, or if `version` is
    /// past `latest`.
    pub(crate) fn after(&self, version: Version, latest: Version) -> Option<Batch> {
        let skipped = self.skipped(version, latest)?;
        let changes = self
            .changes
            .range(skipped..)
            .map(|(_, json)| Arc::clone(json))
            .collect();
        Some(Batch {
            changes,
            last: latest,
        })
    }

    /// Whether the changes after `version`, up to `latest`, are all retained.
    pub(crate) fn has_after(&self, version: Version, latest: Version) -> bool {
        self.skipped(version, latest).is_some()
    }

    /// How many of the changes retained come before those after `version`, if those are all
    /// retained.
    fn skipped(&self, version: Version, latest: Version) -> Option<usize> {
        if version > latest {
            return None;
        }
        // The first version retained: without any, the one to come.
        let first = self
            .changes
            .front()
            .map_or(latest.get() + 1, |(first, _)| first.get());
        usize::try_from((version.get() + 1).checked_sub(first)?).ok()
    }
}

/// The JSON of `change`, as the protocol writes it.
pub(crate) fn json(change: &Change) -> Arc<str> {
    // Text, numbers and maps by text: nothing in a change that JSON can't write.
    serde_json::to_string(change)
        .expect("a change is JSON")
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(version: u64) -> Version {
        Version::new(version).unwrap()
    }

    /// Changes 1 to `last`, each `size` bytes of JSON, within the bounds.
    fn retained(last: u64, size: usize, most: (usize, usize)) -> Retained {
        let mut retained = Retained::within(most.0, most.1);
        for n in 1..=last {
            let json = format!("{n:0size$}");
            retained.push(version(n), json.into());
        }
        retained
    }

    fn versions(batch: &Batch) -> Vec<u64> {
        let versions = batch.changes.iter().map(|json| json.parse().unwrap());
        versions.collect()
    }

    #[test]
    fn the_changes_after_a_version_are_those_retained_since() {
        let retained = retained(5, 4, (10, 100));
        let latest = version(5);
        let after = |n| retained.after(version(n), latest);
        assert_eq!(versions(&after(0).unwrap()), [1, 2, 3, 4, 5]);
        assert_eq!(versions(&after(3).unwrap()), [4, 5]);
        let up_to_date = after(5).unwrap();
        assert_eq!((up_to_date.changes.len(), up_to_date.last), (0, latest));
        assert_eq!(after(6), None, "a version the document never made");
    }

    #[test]
    fn past_the_count_the_oldest_are_forgotten() {
        let retained = retained(5, 4, (3, 100));
        let latest = version(5);
        assert_eq!(retained.after(version(1), latest), None, "2 is forgotten");
        assert_eq!(
            versions(&retained.after(version(2), latest).unwrap()),
            [3, 4, 5]
        );
        assert_eq!(retained.bytes, 12);
    }

    #[test]
    fn past_the_bytes_the_oldest_are_forgotten_but_never_the_last() {
        let within = retained(5, 4, (10, 10));
        assert_eq!(
            versions(&within.after(version(3), version(5)).unwrap()),
            [4, 5]
        );
        assert_eq!(within.after(version(2), version(5)), None);

        let mut large = retained(2, 4, (10, 10));
        large.push(version(3), "3".repeat(11).into());
        assert_eq!(
            large.after(version(2), version(3)).unwrap().changes.len(),
            1
        );
        assert_eq!((large.changes.len(), large.bytes), (1, 11));
    }

    #[test]
    fn without_changes_only_the_latest_is_up_to_date() {
        let none = Retained::new();
        assert_eq!(none.after(version(0), version(0)).unwrap().changes.len(), 0);
        assert_eq!(none.after(version(6), version(7)), None);
        assert_eq!(none.after(version(1), version(0)), None);
    }
}
