//! The `document` Thing: the commands that change the document, as teta-wot actions (tetera2's
//! ADR-0002, decisions 2 and 6). Each command is one transaction for the document's writer, in
//! `tetera2-document`.
//!
//! - **A command is applied once,** however often it's sent. Its key is its id, and the writer
//!   remembers the last [`WINDOW`](tetera2_document::WINDOW) commands it applied, by session and
//!   id. Sent again with its key, a command is answered as it was the first time and changes
//!   nothing; the key sent again with another command is refused.
//! - **Each says the version it was based on,** which the writer keeps with it, for C3.3 to
//!   refuse a stale one.
//! - **The acknowledgement is the version the command made,** the invocation's output: a client
//!   counts the command as done once it has applied that version's change (ADR-0002, decision
//!   3).
//! - **The writer's queue is bounded** ([`QUEUE`]): past it, a command isn't sent, and its
//!   invocation ends with the error [`Busy`]. It changed nothing, so the client sends it again,
//!   with its key.
//! - **A refused command changes nothing,** and its invocation ends with the document's reason.
//! - **Its session is the request's,** as teta-wot authenticated it. On the network, until
//!   tetera2's sessions come (C8.1), every client is the one session [`ANONYMOUS`].
//! - **`import` is a job** ([`crate::import`]): it's acknowledged with its start, and its finish
//!   is a change of its own.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use teta_wot::prelude::*;
use tetera2_content::Handle;
use tetera2_document::{Applied, Data, Edit, EntityId, QUEUE, Refusal, Transaction, Version};

use crate::Uploads;

/// The session of a client that teta-wot didn't authenticate: on the network, every client,
/// until tetera2's sessions come (C8.1).
pub const ANONYMOUS: &str = "anonymous";

/// The document's entities, changed by commands.
///
/// Each command has a key, such as a UUID: sent again with the same key, it's applied once, and
/// answered as it was the first time. Its output is the version of the document it made: the
/// command is done once the client has applied the change with that version. A command whose
/// invocation ends with the error `Busy` changed nothing: send it again, with the same key.
///
/// `import` is a job: its output is the job's id, and the version of its start. The job's finish
/// is a change of its own, after it.
#[derive(Debug, Thing)]
pub struct Document {}

#[thing_impl]
impl Document {
    /// Add an entity.
    ///
    /// The document gives it its id, which the output carries. It has no data.
    #[action(global_lock = false)]
    #[expect(
        clippy::too_many_arguments,
        reason = "past the context and the document, each one is a field of the action's input, as `#[thing_impl]` takes them"
    )]
    async fn add_entity(
        &self,
        ctx: ActionCtx,
        document: Dep<tetera2_document::Document>,
        key: Key,
        base: Base,
        #[param(description = "What it is, such as `mesh`: any text.")] kind: String,
        transform: Transform,
        material: Material,
    ) -> Result<Added, ActionError> {
        let edit = Edit::Add {
            kind,
            transform: transform.0,
            material: material.into(),
            data: Data::new(),
        };
        let applied = send(&ctx, &document, key, base, edit).await?;
        let id = applied.added().next().expect("an entity added");
        Ok(Added {
            version: applied.version().get(),
            id: id.get(),
        })
    }

    /// Remove an entity.
    #[action(global_lock = false)]
    async fn remove_entity(
        &self,
        ctx: ActionCtx,
        document: Dep<tetera2_document::Document>,
        key: Key,
        base: Base,
        id: Id,
    ) -> Result<Acknowledgement, ActionError> {
        let edit = Edit::Remove { id: id.0 };
        send(&ctx, &document, key, base, edit)
            .await
            .map(acknowledged)
    }

    /// Move an entity: set its transform.
    #[action(global_lock = false)]
    async fn set_transform(
        &self,
        ctx: ActionCtx,
        document: Dep<tetera2_document::Document>,
        key: Key,
        base: Base,
        id: Id,
        transform: Transform,
    ) -> Result<Acknowledgement, ActionError> {
        let edit = Edit::SetTransform {
            id: id.0,
            transform: transform.0,
        };
        send(&ctx, &document, key, base, edit)
            .await
            .map(acknowledged)
    }

    /// Change how an entity looks: set its material.
    #[action(global_lock = false)]
    async fn set_material(
        &self,
        ctx: ActionCtx,
        document: Dep<tetera2_document::Document>,
        key: Key,
        base: Base,
        id: Id,
        material: Material,
    ) -> Result<Acknowledgement, ActionError> {
        let edit = Edit::SetMaterial {
            id: id.0,
            material: material.into(),
        };
        send(&ctx, &document, key, base, edit)
            .await
            .map(acknowledged)
    }

    /// Import a file this session uploaded: a mesh, PLY, STL or OBJ, becomes a `mesh` entity.
    ///
    /// It's a job: the output is the job's id, and the version its start made. Its finish is a
    /// change of its own: `completed`, with the entity it added, or `error`, with why, such as a
    /// file that isn't of its format, which changes nothing else. The entity's data names its
    /// mesh, `{"mesh": "…"}`, whose clusters the renderer fetches, and its transform puts the
    /// mesh where the file has it.
    #[action(global_lock = false)]
    async fn import(
        &self,
        ctx: ActionCtx,
        document: Dep<tetera2_document::Document>,
        key: Key,
        base: Base,
        upload: Upload,
        format: Format,
    ) -> Result<Started, ActionError> {
        // Looked for, not a `Dep`: a server without a content store, as the contracts' is, has
        // no uploads.
        let uploads = ctx.server().service::<Uploads>();
        let uploads =
            uploads.ok_or_else(|| ActionError::handled("the core has no content store"))?;
        let session = session(&ctx);
        let asked = serde_json::json!({"import": {"upload": upload.0, "format": format}});
        let transaction = Transaction {
            session: session.clone(),
            command: key.0,
            base: base.0,
            edits: vec![],
            job: None,
        };
        let import = move || crate::import::import(&uploads, &session, &upload.0, format.into());
        // Off the async threads: it reads the disk, and the file.
        let work = async move {
            let imported = tokio::task::spawn_blocking(import).await;
            imported.unwrap_or_else(|_| Err("the import panicked".into()))
        };
        let started = document.run_job(transaction, asked, work).await;
        let started = started.map_err(refused)?;
        Ok(Started {
            version: started.version().get(),
            job: started.job().expect("a job's start").get(),
        })
    }
}

/// The request's session.
fn session(ctx: &ActionCtx) -> String {
    ctx.principal().id().unwrap_or(ANONYMOUS).to_owned()
}

/// Sends the request's session's command `key`, of one edit, to the document's writer, unless
/// its queue is full: what the command did, or why not, as the action's error.
async fn send(
    ctx: &ActionCtx,
    document: &tetera2_document::Document,
    key: Key,
    base: Base,
    edit: Edit,
) -> Result<Applied, ActionError> {
    let transaction = Transaction {
        session: session(ctx),
        command: key.0,
        base: base.0,
        edits: vec![edit],
        job: None,
    };
    document.try_apply(transaction).await.map_err(refused)
}

/// A refusal as the action's error: [`Busy`] for a full queue, so that a client can tell it from
/// the others, which it mustn't send again as they are; the document's reason for the others.
fn refused(refusal: Refusal) -> ActionError {
    match refusal {
        Refusal::Busy => Busy.into(),
        other => ActionError::handled(other),
    }
}

fn acknowledged(applied: Applied) -> Acknowledgement {
    Acknowledgement {
        version: applied.version().get(),
    }
}

/// Why a command wasn't sent: the document's writer had [`QUEUE`] commands waiting. It changed
/// nothing, so it can be sent again, with its key. Its name is the invocation's error's title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy;

impl fmt::Display for Busy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the document has {QUEUE} commands waiting: send this one again, with its key"
        )
    }
}

impl std::error::Error for Busy {}

/// A command's acknowledgement: the version of the document it made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Acknowledgement {
    /// The version of the document the command made: the command is done once the client has
    /// applied the change with this version.
    pub version: u64,
}

/// The acknowledgement of `add_entity`: the version it made, and the entity's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Added {
    /// The version of the document the command made: the command is done once the client has
    /// applied the change with this version.
    pub version: u64,
    /// The id the document gave the entity.
    pub id: u64,
}

/// The acknowledgement of a command that starts a job: the version its start made, and the job's
/// id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Started {
    /// The version of the document the job's start made: the command is done once the client has
    /// applied the change with this version. The job's finish is a change after it.
    pub version: u64,
    /// The job's id, which the changes of its start and its finish carry.
    pub job: u64,
}

/// A command's key: its id, which the change it makes carries, and the session's idempotency
/// key for it. From 1 to [`Key::MAX`] characters, as its schema says, which teta-wot checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Key(String);

impl Key {
    /// The most characters a key has: the writer keeps the keys of the last
    /// [`WINDOW`](tetera2_document::WINDOW) commands.
    pub const MAX: usize = 128;
}

/// The version of the document a command was based on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Base(Version);

/// An entity's id, as the document gave it: from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Id(EntityId);

/// A file's handle, as `POST /content/upload` answered it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Upload(Handle);

/// A file's format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// PLY.
    Ply,
    /// STL.
    Stl,
    /// OBJ.
    Obj,
}

impl From<Format> for tetera2_io::Format {
    fn from(format: Format) -> Self {
        match format {
            Format::Ply => tetera2_io::Format::Ply,
            Format::Stl => tetera2_io::Format::Stl,
            Format::Obj => tetera2_io::Format::Obj,
        }
    }
}

/// Where an entity is: a 4 × 4 matrix, column by column.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Transform(tetera2_document::Transform);

/// How an entity looks: tetera2-protocol's `Material`, each number from 0 to 1, as its schema
/// says, which teta-wot checks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Material {
    color: [f64; 3],
    opacity: f64,
}

impl From<Material> for tetera2_document::Material {
    fn from(material: Material) -> Self {
        tetera2_document::Material {
            color: material.color,
            opacity: material.opacity,
        }
    }
}

/// The schemas of the commands' inputs, which are the contract: written out here as the Thing
/// Description shows them, in place.
macro_rules! schema {
    ($type:ty, $name:literal, $schema:tt) => {
        impl JsonSchema for $type {
            fn inline_schema() -> bool {
                true
            }

            fn schema_name() -> Cow<'static, str> {
                $name.into()
            }

            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                json_schema!($schema)
            }
        }
    };
}

schema!(Key, "Key", {
    "description": "The command's key, such as a UUID: its id, from 1 to 128 characters. Sent again with the same key, the command is applied once, and answered as it was the first time.",
    "type": "string",
    "minLength": 1,
    "maxLength": Key::MAX,
});

schema!(Base, "Base", {
    "description": "The version of the document the command was based on: the version of the last change the client applied, or 0.",
    "type": "integer",
    "minimum": 0,
    "maximum": Version::MAX.get(),
});

schema!(Id, "Id", {
    "description": "The entity's id, as the document gave it.",
    "type": "integer",
    "minimum": 1,
    "maximum": EntityId::MAX.get(),
});

schema!(Upload, "Upload", {
    "description": "The file's handle, as `POST /content/upload` answered it: 64 lowercase hex digits. The file must be this session's upload, since the core started.",
    "type": "string",
    "pattern": "^[0-9a-f]{64}$",
});

schema!(Format, "Format", {
    "description": "The file's format: PLY, ASCII or binary; STL, binary or ASCII; or Wavefront's OBJ.",
    "type": "string",
    "enum": ["ply", "stl", "obj"],
});

schema!(Transform, "Transform", {
    "description": "Where the entity is: a 4 × 4 matrix, column by column.",
    "type": "array",
    "items": {"type": "number"},
    "minItems": 16,
    "maxItems": 16,
});

schema!(Material, "Material", {
    "description": "How the entity looks.",
    "type": "object",
    "properties": {
        "color": {
            "description": "Red, green and blue, in sRGB, each from 0 to 1.",
            "type": "array",
            "items": {"type": "number", "minimum": 0, "maximum": 1},
            "minItems": 3,
            "maxItems": 3,
        },
        "opacity": {
            "description": "From 0, transparent, to 1, opaque.",
            "type": "number",
            "minimum": 0,
            "maximum": 1,
        },
    },
    "required": ["color", "opacity"],
    "additionalProperties": false,
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_queue_is_the_error_busy_and_another_refusal_the_documents_reason() {
        let busy = refused(Refusal::Busy);
        assert!(!busy.is_handled());
        assert_eq!(busy.title(), "Busy");
        assert_eq!(busy.problem().title.as_deref(), Some("Busy"));
        assert_eq!(busy.to_string(), Busy.to_string());

        let reused = Refusal::Reused {
            version: Version::new(3).unwrap(),
        };
        for refusal in [Refusal::Empty, reused, Refusal::Stopped] {
            let error = refused(refusal.clone());
            assert!(error.is_handled(), "{refusal}");
            assert_eq!(error.to_string(), refusal.to_string());
        }
    }
}
