//! The tetera2 core's document: entities, changed only by one writer, in transactions, and read
//! as immutable snapshots, one for each version (tetera2's ADR-0001, decision 1, and ADR-0002).
//!
//! - **The entities are tetera2-protocol's** ([`Entity`]): each has an id, which the document
//!   gives it; a kind, such as `mesh`; a transform, a 4 × 4 matrix of `f64`; a material; and
//!   handles to its data, in the content store.
//! - **A transaction** is a command's edits, applied in order, all or none ([`Transaction`]).
//!   Each transaction applied makes the next version, and a [`Change`] that says what it did, in
//!   the protocol's operations. A refused one changes nothing ([`Refusal`]).
//! - **The writer** is one task, which applies transactions in the order they come, and is the
//!   only code that makes a version ([`Document`]). It publishes a version's snapshot before it
//!   answers, so a version that's been acknowledged can already be read.
//! - **A snapshot** is the entities at one version ([`Snapshot`]). It never changes, and its
//!   readers share it. Each entity is in an `Arc` of its own, copied when a transaction changes
//!   it, so a version copies only the entities its transaction changes and shares the rest with
//!   the version before it.
//!
//! Nothing serves the document yet: commands come in C2.3, as the `document` Thing's actions.

mod snapshot;
mod transaction;
mod writer;

#[cfg(test)]
mod properties;

pub use tetera2_protocol::scene::{Change, Data, Entity, Material, Operation, Transform};
pub use tetera2_protocol::{EntityId, Handle, Version};

pub use snapshot::Snapshot;
pub use transaction::{Applied, Edit, Refusal, Transaction};
pub use writer::{Document, QUEUE};

/// The transform that leaves an entity where its data puts it.
pub const IDENTITY: Transform = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];
