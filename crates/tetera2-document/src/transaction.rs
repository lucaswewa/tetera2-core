//! What a command asks of the document, and what the writer answers.

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{Change, Data, EntityId, Material, Operation, QUEUE, Transform, Version};

/// A command's edits, which the writer applies in order, all or none.
///
/// A command is applied once: its session and id name it, and the writer answers it sent again
/// as it answered it the first time ([`Applied::repeat`]), while it remembers it
/// ([`crate::WINDOW`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Transaction {
    /// The session that sent the command, which its change names.
    pub session: String,
    /// The command's id, which its change carries: the session's idempotency key for it.
    pub command: String,
    /// The version the command was based on: the latest the session had seen when it sent it.
    /// The writer keeps it with the command, in its window and its journal, for C3.3 to refuse a
    /// stale one.
    pub base: Version,
    /// What to do, in order. Each edit finds the entities as the edits before it left them.
    pub edits: Vec<Edit>,
}

/// An edit of one entity: one of the protocol's operations, as a command asks for it.
///
/// The journal writes it in JSON, named in snake case: `{"add": {"kind": …}}`,
/// `{"remove": {"id": 3}}`, and so on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    /// Add an entity. The document gives it its id: one more than the last it gave, so that an
    /// id is never given twice.
    Add {
        /// What it is, such as `mesh`: any text.
        kind: String,
        /// Where it is.
        transform: Transform,
        /// How it looks.
        material: Material,
        /// Its data's handles.
        data: Data,
    },
    /// Remove an entity.
    Remove {
        /// The entity's id.
        id: EntityId,
    },
    /// Move an entity.
    SetTransform {
        /// The entity's id.
        id: EntityId,
        /// Where it is now.
        transform: Transform,
    },
    /// Change how an entity looks.
    SetMaterial {
        /// The entity's id.
        id: EntityId,
        /// Its material now.
        material: Material,
    },
    /// Change an entity's data.
    SetData {
        /// The entity's id.
        id: EntityId,
        /// All its data's handles now.
        data: Data,
    },
}

impl Edit {
    /// Whether every number it holds is finite. JSON has no NaN or infinity, so no client could
    /// read a change that held one.
    pub(crate) fn is_finite(&self) -> bool {
        let transform = |transform: &Transform| transform.iter().all(|x| x.is_finite());
        let material = |material: &Material| {
            material.color.iter().all(|x| x.is_finite()) && material.opacity.is_finite()
        };
        match self {
            Edit::Add {
                transform: t,
                material: m,
                ..
            } => transform(t) && material(m),
            Edit::SetTransform { transform: t, .. } => transform(t),
            Edit::SetMaterial { material: m, .. } => material(m),
            Edit::Remove { .. } | Edit::SetData { .. } => true,
        }
    }
}

/// A transaction that the writer applied: now, or before, when this answers a repeat. The
/// snapshot of the version it made was published before the answer: [`crate::Document::snapshot`]
/// gives it, or a later one.
#[derive(Debug, Clone, PartialEq)]
pub struct Applied {
    /// What it did: the version it made, its session and command, and its operations.
    pub change: Arc<Change>,
    /// Whether this answers a repeat: the session had sent the command before, and the writer
    /// applied it then. A repeat changes nothing, and its answer is the first's.
    pub repeat: bool,
}

impl Applied {
    /// The version it made.
    pub fn version(&self) -> Version {
        self.change.version
    }

    /// The ids the document gave the entities it added, in order.
    pub fn added(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.change
            .operations
            .iter()
            .filter_map(|operation| match operation {
                Operation::EntityAdded { entity } => Some(entity.id),
                _ => None,
            })
    }
}

/// Why a transaction wasn't applied. A refused transaction changes nothing: it makes no version
/// and gives no id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// It has no edits.
    Empty,
    /// An edit names an entity that the document hasn't, as the edits before it left the
    /// document.
    NoSuchEntity {
        /// The edit's index among the transaction's edits.
        edit: usize,
        /// The entity's id.
        id: EntityId,
    },
    /// An edit holds a number that isn't finite.
    NotFinite {
        /// The edit's index among the transaction's edits.
        edit: usize,
    },
    /// The document has given its last version, or its last entity's id: 2^53 − 1 of each.
    Exhausted,
    /// The session has sent a command with this id before, with other edits or another base:
    /// the one the writer applied, which made `version`.
    Reused {
        /// The version the first made.
        version: Version,
    },
    /// The writer's queue is full ([`QUEUE`]): the transaction wasn't sent, so it can be sent
    /// again as it is.
    Busy,
    /// The journal couldn't be written, so the writer applies nothing more: what's on disk after
    /// a failed write isn't known. The transaction it failed on may still be replayed, if its
    /// line reached the disk whole, when the document is opened again. Sent again then, with
    /// its id, it's answered either way.
    Journal {
        /// Why the journal couldn't be written.
        reason: String,
    },
    /// The writer has stopped, with the runtime it ran on.
    Stopped,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Empty => write!(f, "the transaction has no edits"),
            Refusal::NoSuchEntity { edit, id } => {
                write!(
                    f,
                    "edit {edit} names entity {id}, which the document hasn't"
                )
            }
            Refusal::NotFinite { edit } => {
                write!(f, "edit {edit} holds a number that isn't finite")
            }
            Refusal::Exhausted => write!(
                f,
                "the document has given its last version or its last entity's id"
            ),
            Refusal::Reused { version } => write!(
                f,
                "the session has sent another command with this id, which made version {version}"
            ),
            Refusal::Busy => write!(
                f,
                "the document's writer has {QUEUE} transactions waiting, and takes no more now"
            ),
            Refusal::Journal { reason } => write!(
                f,
                "the document takes no more commands, as its journal couldn't be written: {reason}"
            ),
            Refusal::Stopped => write!(f, "the document's writer has stopped"),
        }
    }
}

impl std::error::Error for Refusal {}
