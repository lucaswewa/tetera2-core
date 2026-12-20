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
//! - **A command is applied once,** however often it's sent: a transaction names its session
//!   and its command's id, and the writer remembers the last [`WINDOW`] it applied. Sent again,
//!   a command is answered as it was the first time and changes nothing; its id sent again with
//!   other edits is refused ([`Refusal::Reused`]).
//! - **The queue is bounded** ([`QUEUE`]): past it, [`Document::try_apply`] refuses with
//!   [`Refusal::Busy`] rather than waiting.
//! - **The journal** keeps each transaction applied, one JSON line each, on disk before the
//!   writer answers ([`Document::open`]). Replaying it rebuilds the document, version by
//!   version, and the window of commands. A torn last line is reported and cut off
//!   ([`Replay`]); any other bad line refuses the journal ([`JournalError`]).
//! - **Clients follow it** as it changes ([`Follower`]): the writer retains the changes it
//!   applied last, each in the protocol's JSON, so that a client that reconnects resumes where
//!   it left off ([`RETAINED`]). The journal's replay retains them again.
//! - **Jobs** are long work that a command starts, such as an import ([`Document::run_job`]).
//!   The command answers at once, with the job's id, and the job's start and its finish are
//!   transactions, so their changes carry them to every client that follows the document, and
//!   the journal keeps them ([`JobStep`]). A snapshot lists the jobs running at its version.
//!   One that was running when the core stopped fails as the journal is replayed
//!   ([`STOPPED`]).
//! - **A snapshot** is the entities at one version ([`Snapshot`]). It never changes, and its
//!   readers share it. Each entity is in an `Arc` of its own, copied when a transaction changes
//!   it, so a version copies only the entities its transaction changes and shares the rest with
//!   the version before it. Its [`Digest`] tells whether two are the same.
//!
//! Clients change it with commands, the `document` Thing's actions (`tetera2-things`): each one
//! a transaction.

mod journal;
mod recent;
mod retained;
mod snapshot;
mod transaction;
mod writer;

#[cfg(test)]
mod properties;

pub use tetera2_protocol::scene::{
    Change, Data, Entity, Job, JobStatus, Material, Operation, Transform,
};
pub use tetera2_protocol::{EntityId, Handle, JobId, Version};

pub use journal::{JournalError, Replay, STOPPED};
pub use recent::WINDOW;
pub use retained::{Batch, RETAINED, RETAINED_BYTES};
pub use snapshot::{Digest, Running, Snapshot};
pub use transaction::{Applied, Edit, JobStep, Refusal, Transaction};
pub use writer::{Document, Follower, QUEUE};

/// The transform that leaves an entity where its data puts it.
pub const IDENTITY: Transform = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];
