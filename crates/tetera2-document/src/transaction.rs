//! What a command asks of the document, and what the writer answers.

use std::fmt;
use std::sync::Arc;

use crate::{Change, Data, EntityId, Material, Snapshot, Transform, Version};

/// A command's edits, which the writer applies in order, all or none.
#[derive(Debug, Clone, PartialEq)]
pub struct Transaction {
    /// The session that sent the command, which its change names.
    pub session: String,
    /// The command's id, which its change carries.
    pub command: String,
    /// What to do, in order. Each edit finds the entities as the edits before it left them.
    pub edits: Vec<Edit>,
}

/// An edit of one entity: one of the protocol's operations, as a command asks for it.
#[derive(Debug, Clone, PartialEq)]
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

/// A transaction that the writer applied.
#[derive(Debug)]
pub struct Applied {
    /// The snapshot it made. The writer published it before it answered.
    pub snapshot: Arc<Snapshot>,
    /// What it did: the version it made, its session and command, and its operations.
    pub change: Change,
}

impl Applied {
    /// The version it made.
    pub fn version(&self) -> Version {
        self.change.version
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
            Refusal::Stopped => write!(f, "the document's writer has stopped"),
        }
    }
}

impl std::error::Error for Refusal {}
