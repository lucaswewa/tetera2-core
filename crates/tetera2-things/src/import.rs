//! The `import` command's job: a file that the session uploaded, read as a mesh and committed as
//! a `mesh` entity (tetera2's ADR-0002, decisions 2 and 8).
//!
//! - **The file must be the session's upload** ([`Uploads`]): a session that knows another's
//!   hash can't import its file.
//! - **The mesh is put into the content store,** its clusters and its mesh frame
//!   ([`tetera2_io::Mesh::put`]), and the core's document, [`DOCUMENT`], refers to each, before
//!   the job's finish commits the entity: a client that follows the document can fetch its
//!   chunks as soon as it sees it.
//! - **The entity** is a `mesh`, whose data names its mesh frame, `{"mesh": "…"}`. Its transform
//!   puts the mesh where the file has it, and its material is [`GREY`].
//! - **The store's references are in memory:** at start-up, [`refer_again`] refers to what the
//!   document's entities name, before the server listens.

use tetera2_content::{DocumentId, Handle, Store};
use tetera2_document::{Data, Edit, IDENTITY, Material, Snapshot};
use tetera2_io::Format;

use crate::Uploads;

/// The core's document, the one there is until tetera2's sessions come (C8.1). Every session may
/// read it, and so the content it refers to: the subscription's snapshots, and what imports
/// make.
pub const DOCUMENT: DocumentId = DocumentId(0);

/// An imported mesh's material: a light grey, opaque.
pub const GREY: Material = Material {
    color: [0.8, 0.8, 0.8],
    opacity: 1.0,
};

/// The import of the session `session`'s upload `upload`, a `format` file: the edit of its job's
/// finish, or why it failed. It blocks on the disk and the CPU.
pub(crate) fn import(
    uploads: &Uploads,
    session: &str,
    upload: &Handle,
    format: Format,
) -> Result<Vec<Edit>, String> {
    let file = uploads
        .get(session, upload)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("the session uploaded no {upload} since the core started"))?;
    let mesh = tetera2_io::read(format, &file)
        .and_then(|surface| surface.mesh())
        .map_err(|e| e.to_string())?;
    let store = uploads.store();
    let put = mesh.put(store).map_err(|e| e.to_string())?;
    for handle in put.clusters.iter().chain([&put.mesh]) {
        store.refer(DOCUMENT, handle).map_err(|e| e.to_string())?;
    }
    let mut transform = IDENTITY;
    transform[12..15].copy_from_slice(&mesh.origin);
    Ok(vec![Edit::Add {
        kind: "mesh".into(),
        transform,
        material: GREY,
        data: Data::from([("mesh".to_owned(), put.mesh)]),
    }])
}

/// Refers again to the content that `snapshot`'s entities name, as the store keeps its
/// references in memory: each handle of their data, and a mesh's clusters. How many it referred
/// to, and why it couldn't for each it couldn't, such as content the store lost.
pub fn refer_again(store: &Store, snapshot: &Snapshot) -> (usize, Vec<String>) {
    let (mut referred, mut failed) = (0, Vec::new());
    for entity in snapshot.entities() {
        for (name, handle) in &entity.data {
            let handles = match name.as_str() {
                "mesh" => mesh(store, handle),
                _ => Ok(vec![*handle]),
            };
            for handle in handles.unwrap_or_else(|why| {
                failed.push(why);
                Vec::new()
            }) {
                match store.refer(DOCUMENT, &handle) {
                    Ok(()) => referred += 1,
                    Err(e) => failed.push(e.to_string()),
                }
            }
        }
    }
    (referred, failed)
}

/// The handles of the mesh whose frame `mesh` names: its clusters', then its own.
fn mesh(store: &Store, mesh: &Handle) -> Result<Vec<Handle>, String> {
    let frame = store
        .get(mesh)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("the content store hasn't {mesh}"))?;
    let mut handles = tetera2_io::cluster_handles(&frame)
        .map_err(|e| format!("the mesh {mesh} can't be read: {e}"))?;
    handles.push(*mesh);
    Ok(handles)
}
