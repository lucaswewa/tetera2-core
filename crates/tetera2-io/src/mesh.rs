//! A surface made into tetera2-protocol's mesh, of one level of detail, the mesh as the file has
//! it: no coarser levels are made yet.
//!
//! - **Triangles of no area are left out:** they draw nothing, and have no normal.
//! - **The normals are the file's,** or each corner's is the triangles' around its vertex that
//!   face within [`CREASE`] of its own, weighted by their areas: a smooth surface stays smooth,
//!   and a vertex on an edge is split, one for each side.
//! - **The mesh is kept near its origin,** as its positions are `f32`: one farther from the
//!   origin than it is long is moved there, and [`Mesh::origin`] says where it was, for the
//!   entity's transform.
//! - **Its clusters** are meshoptimizer's spatial clusters of its triangles' centres, at most
//!   [`CLUSTER`] triangles each, so that each is a compact part of the mesh, which the renderer
//!   culls by its box. A cluster's triangles are in meshoptimizer's vertex cache order, and its
//!   vertices in the order they're first used, which the codecs compress best.

use std::collections::HashMap;

use meshoptimizer::{optimize_vertex_cache_in_place, spatial_cluster_points};
use tetera2_content::Store;
use tetera2_protocol::mesh::{ClusterBox, Contents, Level, Mesh as Frame, Vertex};
use tetera2_protocol::{DecodeError, Handle};

use crate::{Error, Surface};

/// The most triangles a cluster has: 8,192, so that a cluster's frame is some 50 KB, a third of
/// its vertices' and indices' bytes.
pub const CLUSTER: usize = 8_192;

/// How far apart, in degrees, the triangles around a vertex may face and share its normal: 30°,
/// as VTK's `vtkPolyDataNormals` has it.
pub const CREASE: f64 = 30.0;

/// A mesh, as the protocol has it, before it's put in the content store.
#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    /// Where its origin is, in the file's coordinates: the translation of the entity's transform.
    pub origin: [f64; 3],
    /// Its clusters: at least one.
    pub clusters: Vec<Cluster>,
}

/// A cluster: its frame, and its box, which the mesh's frame lists.
#[derive(Debug, Clone, PartialEq)]
pub struct Cluster {
    /// Its frame, whose handle names it.
    pub frame: Vec<u8>,
    /// The least x, y and z of its vertices.
    pub min: [f32; 3],
    /// The greatest.
    pub max: [f32; 3],
}

/// The handles of a mesh put in the content store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Put {
    /// Its mesh frame's, which names the others.
    pub mesh: Handle,
    /// Its clusters', in the mesh frame's order.
    pub clusters: Vec<Handle>,
}

impl Surface {
    /// The surface as the protocol's mesh, or why not: it has no triangles of any area, or a
    /// position that `f32` can't hold even near its origin.
    pub fn mesh(&self) -> Result<Mesh, Error> {
        let triangles: Vec<[u32; 3]> = self
            .triangles
            .iter()
            .copied()
            .filter(|&triangle| length(face(&self.positions, triangle)) > 0.0)
            .collect();
        if triangles.is_empty() {
            return Err(Error::new("no triangles: the file has none of any area"));
        }
        let Surface {
            positions,
            normals,
            triangles,
        } = match self.normals {
            Some(_) => Surface {
                triangles,
                ..self.clone()
            },
            None => smooth(&self.positions, &triangles),
        };
        let normals = normals.expect("the file's normals, or those computed");
        let origin = origin(&positions, &triangles);
        let near: Vec<[f32; 3]> = positions
            .iter()
            .map(|position| [0, 1, 2].map(|axis| (position[axis] - origin[axis]) as f32))
            .collect();
        if near.as_flattened().iter().any(|x| !x.is_finite()) {
            return Err(Error::new(
                "a position that f32 can't hold, even near the mesh's origin",
            ));
        }
        Ok(Mesh {
            origin,
            clusters: clusters(&triangles, &near, &normals),
        })
    }
}

impl Mesh {
    /// Puts its clusters' frames in `store`, then its mesh frame, which names them.
    pub fn put(&self, store: &Store) -> Result<Put, tetera2_content::Error> {
        let mut clusters = Vec::with_capacity(self.clusters.len());
        for cluster in &self.clusters {
            clusters.push(ClusterBox {
                handle: store.put(&cluster.frame)?,
                min: cluster.min,
                max: cluster.max,
            });
        }
        let handles = clusters.iter().map(|cluster| cluster.handle).collect();
        let frame = Frame {
            levels: vec![Level {
                error: 0.0,
                clusters,
            }],
        };
        let frame = frame
            .encode()
            .expect("one level, of clusters whose boxes are finite");
        Ok(Put {
            mesh: store.put(&frame)?,
            clusters: handles,
        })
    }
}

/// The handles of the clusters that a mesh's frame, `frame`, names.
pub fn cluster_handles(frame: &[u8]) -> Result<Vec<Handle>, DecodeError> {
    let mesh = Frame::decode(frame)?;
    let levels = mesh.levels.into_iter();
    Ok(levels
        .flat_map(|level| level.clusters)
        .map(|cluster| cluster.handle)
        .collect())
}

/// A mesh's clusters: meshoptimizer's spatial clusters of its triangles' centres.
fn clusters(triangles: &[[u32; 3]], positions: &[[f32; 3]], normals: &[[f32; 3]]) -> Vec<Cluster> {
    let centre = |triangle: &[u32; 3]| {
        let [a, b, c] = triangle.map(|vertex| positions[vertex as usize]);
        [0, 1, 2].map(|axis| (a[axis] + b[axis] + c[axis]) / 3.0)
    };
    let centres: Vec<[f32; 3]> = triangles.iter().map(centre).collect();
    let mut order = vec![0; triangles.len()];
    spatial_cluster_points(
        &mut order,
        centres.as_flattened(),
        centres.len(),
        12,
        CLUSTER,
    )
    .expect("as many centres as triangles");
    let indices = |chunk: &[u32]| -> Vec<u32> {
        chunk
            .iter()
            .flat_map(|&triangle| triangles[triangle as usize])
            .collect()
    };
    order
        .chunks(CLUSTER)
        .map(|chunk| cluster(&indices(chunk), positions, normals))
        .collect()
}

/// The cluster of the triangles `indices` names.
fn cluster(indices: &[u32], positions: &[[f32; 3]], normals: &[[f32; 3]]) -> Cluster {
    let (mut local, vertices) = renumber(indices);
    let count = local.len();
    optimize_vertex_cache_in_place(&mut local, count, vertices.len())
        .expect("triangles whose vertices are the cluster's");
    let (local, order) = renumber(&local);
    let vertices: Vec<u32> = order.iter().map(|&at| vertices[at as usize]).collect();
    let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    let mut bytes = Vec::with_capacity(vertices.len() * Vertex::SIZE);
    for &vertex in &vertices {
        let position = positions[vertex as usize];
        for axis in 0..3 {
            min[axis] = min[axis].min(position[axis]);
            max[axis] = max[axis].max(position[axis]);
        }
        bytes.extend(Vertex::new(position, normals[vertex as usize]).to_bytes());
    }
    let contents = Contents {
        vertices: bytes,
        indices: local,
    };
    Cluster {
        frame: contents
            .encode()
            .expect("at most CLUSTER triangles, and three times as many vertices"),
        min,
        max,
    }
}

/// `indices` numbered again from 0, in the order they're first used, and the number each had.
fn renumber(indices: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let mut numbers = HashMap::new();
    let mut had = Vec::new();
    let indices = indices
        .iter()
        .map(|&index| {
            *numbers.entry(index).or_insert_with(|| {
                had.push(index);
                (had.len() - 1) as u32
            })
        })
        .collect();
    (indices, had)
}

/// The mesh's origin: the middle of its box, if it's farther from the origin than the box is
/// long; otherwise the origin.
fn origin(positions: &[[f64; 3]], triangles: &[[u32; 3]]) -> [f64; 3] {
    let (mut min, mut max) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for &vertex in triangles.as_flattened() {
        let position = positions[vertex as usize];
        for axis in 0..3 {
            min[axis] = min[axis].min(position[axis]);
            max[axis] = max[axis].max(position[axis]);
        }
    }
    let middle = [0, 1, 2].map(|axis| min[axis] / 2.0 + max[axis] / 2.0);
    let size = [0, 1, 2].map(|axis| max[axis] - min[axis]);
    match length(middle) > length(size) {
        true => middle,
        false => [0.0; 3],
    }
}

/// Each corner's normal, as [the module](self) says, and the vertices they make: a vertex whose
/// corners' normals differ becomes one vertex for each.
fn smooth(positions: &[[f64; 3]], triangles: &[[u32; 3]]) -> Surface {
    let faces: Vec<[f64; 3]> = triangles.iter().map(|&t| face(positions, t)).collect();
    let units: Vec<[f64; 3]> = faces.iter().map(|&face| unit(face)).collect();
    // The triangles around each vertex: those of vertex v are around[start[v]..start[v + 1]].
    let mut start = vec![0; positions.len() + 1];
    for &vertex in triangles.as_flattened() {
        start[vertex as usize + 1] += 1;
    }
    for vertex in 0..positions.len() {
        start[vertex + 1] += start[vertex];
    }
    let mut around = vec![0; start[positions.len()]];
    let mut next = start.clone();
    for (triangle, corners) in triangles.iter().enumerate() {
        for &vertex in corners {
            around[next[vertex as usize]] = triangle;
            next[vertex as usize] += 1;
        }
    }
    let crease = CREASE.to_radians().cos();
    let mut vertices = HashMap::new();
    let (mut new_positions, mut normals) = (Vec::new(), Vec::new());
    let mut new_triangles = Vec::with_capacity(triangles.len());
    for (triangle, corners) in triangles.iter().enumerate() {
        new_triangles.push(corners.map(|vertex| {
            let mut normal = [0.0; 3];
            for &other in &around[start[vertex as usize]..start[vertex as usize + 1]] {
                if dot(units[other], units[triangle]) >= crease {
                    normal = [0, 1, 2].map(|axis| normal[axis] + faces[other][axis]);
                }
            }
            let key = (vertex, normal.map(f64::to_bits));
            *vertices.entry(key).or_insert_with(|| {
                new_positions.push(positions[vertex as usize]);
                normals.push(unit(normal).map(|x| x as f32));
                (new_positions.len() - 1) as u32
            })
        }));
    }
    Surface {
        positions: new_positions,
        normals: Some(normals),
        triangles: new_triangles,
    }
}

/// A triangle's normal, as long as twice its area.
fn face(positions: &[[f64; 3]], [a, b, c]: [u32; 3]) -> [f64; 3] {
    let [a, b, c] = [a, b, c].map(|vertex| positions[vertex as usize]);
    let (u, v) = (
        [0, 1, 2].map(|i| b[i] - a[i]),
        [0, 1, 2].map(|i| c[i] - a[i]),
    );
    [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

/// `a` made of length 1: the zero vector stays itself.
fn unit(a: [f64; 3]) -> [f64; 3] {
    let length = length(a);
    match length > 0.0 {
        true => a.map(|x| x / length),
        false => a,
    }
}
