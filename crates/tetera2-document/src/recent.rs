//! The commands the writer applied last, so that a command sent again is applied once.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::{Change, Transaction, Version};

/// How many of the commands it applied last the writer remembers, by session and id. A command
/// sent again while it's remembered is answered as it was the first time, and changes nothing.
/// Once it's forgotten, its id is a new command's.
pub const WINDOW: usize = 10_000;

/// The commands the writer applied last, by session and id: at most a bound of them, the oldest
/// forgotten first. Refused commands aren't among them: they changed nothing, so sending one
/// again tries it again.
#[derive(Debug)]
pub(crate) struct Recent {
    bound: usize,
    /// Each command's session and id, the oldest first.
    order: VecDeque<(String, String)>,
    /// Each command's transaction, as it came, and what it did.
    applied: HashMap<(String, String), (Transaction, Arc<Change>)>,
}

/// What the writer remembers of a transaction's session and id.
#[derive(Debug, PartialEq)]
pub(crate) enum Seen {
    /// The session sent this transaction, and it did this.
    Same(Arc<Change>),
    /// The session sent another, with other edits or another base, which made this version.
    Other(Version),
}

impl Recent {
    /// None yet, and at most `bound` to come.
    pub(crate) fn new(bound: usize) -> Recent {
        Recent {
            bound,
            order: VecDeque::with_capacity(bound),
            applied: HashMap::with_capacity(bound),
        }
    }

    /// What the session of `transaction` sent with its id, if the writer remembers it.
    pub(crate) fn find(&self, transaction: &Transaction) -> Option<Seen> {
        let key = (transaction.session.clone(), transaction.command.clone());
        let (first, change) = self.applied.get(&key)?;
        Some(if first == transaction {
            Seen::Same(Arc::clone(change))
        } else {
            Seen::Other(change.version)
        })
    }

    /// Remembers `transaction`, which the writer has applied, and what it did, in place of
    /// anything it remembered of its session and id; forgets the oldest, past the bound.
    pub(crate) fn remember(&mut self, transaction: Transaction, change: Arc<Change>) {
        let key = (transaction.session.clone(), transaction.command.clone());
        if self.applied.contains_key(&key) {
            // Only in a replay, of a journal written with a window larger than this one: there,
            // an id can come again before this window would have forgotten it.
            self.order.retain(|seen| *seen != key);
        } else if self.order.len() == self.bound
            && let Some(oldest) = self.order.pop_front()
        {
            self.applied.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.applied.insert(key, (transaction, change));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Data, Edit, IDENTITY, Material};

    fn transaction(session: &str, command: &str, kind: &str) -> Transaction {
        Transaction {
            session: session.into(),
            command: command.into(),
            base: Version::new(0).unwrap(),
            edits: vec![Edit::Add {
                kind: kind.into(),
                transform: IDENTITY,
                material: Material {
                    color: [0.5; 3],
                    opacity: 1.0,
                },
                data: Data::new(),
            }],
            job: None,
        }
    }

    fn change(transaction: &Transaction, version: u64) -> Arc<Change> {
        Arc::new(Change {
            version: Version::new(version).unwrap(),
            session: transaction.session.clone(),
            command: transaction.command.clone(),
            operations: vec![],
            job: None,
        })
    }

    #[test]
    fn a_transaction_is_found_by_its_session_and_id() {
        let mut recent = Recent::new(10);
        let first = transaction("s1", "k1", "mesh");
        let made = change(&first, 1);
        recent.remember(first.clone(), Arc::clone(&made));

        assert_eq!(recent.find(&first), Some(Seen::Same(made)));
        let other = transaction("s1", "k1", "points");
        assert_eq!(
            recent.find(&other),
            Some(Seen::Other(Version::new(1).unwrap()))
        );
        let mut rebased = first.clone();
        rebased.base = Version::new(7).unwrap();
        assert_eq!(
            recent.find(&rebased),
            Some(Seen::Other(Version::new(1).unwrap())),
            "another base is another command"
        );
        assert_eq!(recent.find(&transaction("s2", "k1", "mesh")), None);
        assert_eq!(recent.find(&transaction("s1", "k2", "mesh")), None);
    }

    #[test]
    fn past_its_bound_the_oldest_is_forgotten_first() {
        let mut recent = Recent::new(2);
        let sent: Vec<Transaction> = ["k1", "k2", "k3"]
            .into_iter()
            .map(|key| transaction("s1", key, "mesh"))
            .collect();
        for (n, transaction) in sent.iter().enumerate() {
            recent.remember(transaction.clone(), change(transaction, n as u64 + 1));
        }
        assert_eq!(recent.find(&sent[0]), None, "the oldest is forgotten");
        assert!(matches!(recent.find(&sent[1]), Some(Seen::Same(_))));
        assert!(matches!(recent.find(&sent[2]), Some(Seen::Same(_))));
        assert_eq!((recent.order.len(), recent.applied.len()), (2, 2));
    }

    #[test]
    fn an_id_remembered_again_takes_the_first_ones_place() {
        let mut recent = Recent::new(2);
        let first = transaction("s1", "k1", "mesh");
        let between = transaction("s1", "k2", "mesh");
        let again = transaction("s1", "k1", "points");
        recent.remember(first.clone(), change(&first, 1));
        recent.remember(between.clone(), change(&between, 2));
        recent.remember(again.clone(), change(&again, 3));
        assert_eq!(
            recent.find(&first),
            Some(Seen::Other(Version::new(3).unwrap()))
        );
        assert!(matches!(recent.find(&again), Some(Seen::Same(_))));

        // Now the newest, it outlasts the one between.
        let last = transaction("s1", "k3", "mesh");
        recent.remember(last.clone(), change(&last, 4));
        assert_eq!(recent.find(&between), None);
        assert!(matches!(recent.find(&again), Some(Seen::Same(_))));
        assert_eq!((recent.order.len(), recent.applied.len()), (2, 2));
    }
}
