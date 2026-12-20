//! The tetera2 core's file formats, to and from the document: meshes from PLY, STL and OBJ files,
//! made into tetera2-protocol's meshes, whose clusters the renderer fetches (tetera2's ADR-0002).
//!
//! - **[`read`] reads a file** of a [`Format`] into a [`Surface`]: its positions, its triangles,
//!   and its normals if it gives every vertex one. A polygon becomes a fan of triangles. What a
//!   mesh doesn't need is read past: colours, texture coordinates, groups, materials, and other
//!   elements.
//! - **A file that isn't of its format, or holds no mesh,** is an [`Error`] that says why, and
//!   where: an import's job fails with it.
//! - **[`Surface::mesh`] makes it the protocol's mesh,** a [`Mesh`] of one level of detail, the
//!   mesh as the file has it ([`mesh`]): normals where the file has none, an origin near the
//!   mesh, and clusters of at most [`CLUSTER`] triangles each. [`Mesh::put`] puts it in the
//!   content store.

pub mod mesh;
pub mod obj;
pub mod ply;
pub mod stl;

use std::fmt;

pub use mesh::{CLUSTER, CREASE, Cluster, Mesh, Put, cluster_handles};

/// A file format, which the import is told: a file's bytes don't always say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// PLY, version 1.0: ASCII, or binary in either byte order ([`ply`]).
    Ply,
    /// STL: binary, or ASCII ([`stl`]).
    Stl,
    /// Wavefront's OBJ ([`obj`]).
    Obj,
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Format::Ply => "PLY",
            Format::Stl => "STL",
            Format::Obj => "OBJ",
        })
    }
}

/// Why a file can't be imported: what's wrong, and where, as the import's job says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl Error {
    /// The error `why`.
    fn new(why: impl Into<String>) -> Error {
        Error(why.into())
    }

    /// A `format` file that `why` says is wrong.
    fn of(format: Format, why: impl fmt::Display) -> Error {
        let article = match format {
            Format::Ply => "a",
            Format::Stl | Format::Obj => "an",
        };
        Error(format!("not {article} {format} mesh: {why}"))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// A mesh as a file has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Surface {
    /// Each vertex's position, in the file's coordinates.
    pub positions: Vec<[f64; 3]>,
    /// Each vertex's normal, if the file gives every vertex one.
    pub normals: Option<Vec<[f32; 3]>>,
    /// Each triangle's vertices, counterclockwise seen from its front, each below the count of
    /// positions.
    pub triangles: Vec<[u32; 3]>,
}

/// Reads `bytes`, a `format` file: its surface, or why not. Each reader checks its triangles'
/// vertices as it reads them; then every position must be finite.
pub fn read(format: Format, bytes: &[u8]) -> Result<Surface, Error> {
    let surface = match format {
        Format::Ply => ply::read(bytes),
        Format::Stl => stl::read(bytes),
        Format::Obj => obj::read(bytes),
    }?;
    if let Some(vertex) = surface
        .positions
        .iter()
        .position(|position| !position.iter().all(|x| x.is_finite()))
    {
        let why = format!(
            "vertex {}'s position isn't three finite numbers",
            vertex + 1
        );
        return Err(Error::of(format, why));
    }
    Ok(surface)
}

/// The triangles of a polygon of `corners`, a fan from the first: none for fewer than three.
fn fan<T: Copy>(corners: &[T]) -> impl Iterator<Item = [T; 3]> + '_ {
    let rest = corners.get(1..).unwrap_or_default();
    rest.windows(2).map(|pair| [corners[0], pair[0], pair[1]])
}

/// A vertex's number in a file, `index`, checked against the `count` of vertices the file has.
fn vertex(index: f64, count: usize) -> Option<u32> {
    let whole = index.fract() == 0.0 && index >= 0.0 && index < count as f64;
    whole.then_some(index as u32)
}
