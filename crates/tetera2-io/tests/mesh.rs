//! Surfaces made into the protocol's meshes: their normals, their origin, their clusters, and what
//! is put in the content store.

use std::path::PathBuf;

use tetera2_content::Store;
use tetera2_io::{CLUSTER, Cluster, Format, Mesh, Surface, cluster_handles, read};
use tetera2_protocol::mesh::{self, Vertex};

/// A cluster's triangles, each corner's position and normal, each triangle rotated to start at
/// its least corner, as the codec may rotate it.
fn triangles(cluster: &Cluster) -> Vec<[[f32; 6]; 3]> {
    let contents = mesh::Cluster::decode(&cluster.frame)
        .unwrap()
        .contents()
        .unwrap();
    let (vertices, _) = contents.vertices.as_chunks::<{ Vertex::SIZE }>();
    let corner = |index: &u32| {
        let vertex = Vertex::from_bytes(&vertices[*index as usize]);
        let [[x, y, z], [nx, ny, nz]] = [vertex.position, vertex.normal()];
        [x, y, z, nx, ny, nz]
    };
    let (indices, _) = contents.indices.as_chunks::<3>();
    let rotated = |triangle: &[u32; 3]| {
        let corners = triangle.map(|index| corner(&index));
        let least = (0..3).min_by(|&a, &b| corners[a].partial_cmp(&corners[b]).unwrap());
        let least = least.unwrap();
        [0, 1, 2].map(|at| corners[(least + at) % 3])
    };
    indices.iter().map(rotated).collect()
}

/// A mesh's triangles, as [`triangles`] has them, sorted.
fn sorted(mesh: &Mesh) -> Vec<[[f32; 6]; 3]> {
    let mut all: Vec<_> = mesh.clusters.iter().flat_map(triangles).collect();
    all.sort_by(|a, b| a.partial_cmp(b).unwrap());
    all
}

#[test]
fn a_cubes_vertices_are_split_at_its_edges_one_for_each_face() {
    let fixtures: [(Format, &[u8]); 3] = [
        (Format::Ply, include_bytes!("fixtures/cube.ply")),
        (Format::Stl, include_bytes!("fixtures/cube.stl")),
        (Format::Obj, include_bytes!("fixtures/cube.obj")),
    ];
    // OBJ's normals are its file's; PLY's and STL's are computed, and the same.
    let obj = read(Format::Obj, fixtures[2].1).unwrap().mesh().unwrap();
    for (format, bytes) in fixtures {
        let mesh = read(format, bytes).unwrap().mesh().unwrap();
        assert_eq!(
            (mesh.origin, mesh.clusters.len()),
            ([0.0; 3], 1),
            "{format}"
        );
        let decoded = mesh::Cluster::decode(&mesh.clusters[0].frame).unwrap();
        let counts = (decoded.vertices.count, decoded.triangles.count);
        assert_eq!(counts, (24, 12), "{format}");
        for [a, b, c] in triangles(&mesh.clusters[0]) {
            // Each corner's normal is its face's: the cross product of its edges, outward.
            let edge = |p: [f32; 6], q: [f32; 6]| [0, 1, 2].map(|i| q[i] - p[i]);
            let (u, v) = (edge(a, b), edge(a, c));
            let cross = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            for corner in [a, b, c] {
                assert_eq!(corner[3..], cross, "{format}");
            }
        }
        assert_eq!(sorted(&mesh), sorted(&obj), "{format}");
        assert_eq!(
            (mesh.clusters[0].min, mesh.clusters[0].max),
            ([0.0; 3], [1.0; 3])
        );
    }
}

/// A sphere of radius 1 about `centre`: `rings` rings between its poles, of `4 × rings`
/// vertices each.
fn sphere(rings: usize, centre: [f64; 3]) -> Surface {
    let around = 4 * rings;
    let mut positions = vec![[0.0, 0.0, 1.0], [0.0, 0.0, -1.0]];
    for ring in 1..rings {
        let polar = std::f64::consts::PI * ring as f64 / rings as f64;
        for step in 0..around {
            let azimuth = std::f64::consts::TAU * step as f64 / around as f64;
            let r = polar.sin();
            positions.push([r * azimuth.cos(), r * azimuth.sin(), polar.cos()]);
        }
    }
    let at = |ring: usize, step: usize| (2 + (ring - 1) * around + step % around) as u32;
    let mut triangles = Vec::new();
    for step in 0..around {
        triangles.push([0, at(1, step), at(1, step + 1)]);
        triangles.push([1, at(rings - 1, step + 1), at(rings - 1, step)]);
        for ring in 1..rings - 1 {
            let [a, b] = [at(ring, step), at(ring, step + 1)];
            let [c, d] = [at(ring + 1, step), at(ring + 1, step + 1)];
            triangles.extend([[a, c, d], [a, d, b]]);
        }
    }
    let positions = positions
        .into_iter()
        .map(|p| [0, 1, 2].map(|i| p[i] + centre[i]))
        .collect();
    Surface {
        positions,
        normals: None,
        triangles,
    }
}

#[test]
fn a_smooth_surface_stays_smooth_and_one_far_away_is_moved_to_its_origin() {
    for centre in [[0.0; 3], [2e6, -3e6, 1e6]] {
        let surface = sphere(24, centre);
        let mesh = surface.mesh().unwrap();
        // Moved only when it's farther from the origin than it is long.
        assert_eq!(
            mesh.origin,
            if centre[0] == 0.0 { [0.0; 3] } else { centre }
        );
        let mut vertices = 0;
        for cluster in &mesh.clusters {
            let decoded = mesh::Cluster::decode(&cluster.frame).unwrap();
            vertices += decoded.vertices.count as usize;
            for corner in triangles(cluster).as_flattened() {
                // Its normal points from the sphere's centre, to within two degrees.
                let length = corner[..3].iter().map(|x| x * x).sum::<f32>().sqrt();
                assert!((length - 1.0).abs() < 1e-6, "{corner:?}");
                let cosine: f32 = (0..3).map(|i| corner[i] * corner[3 + i]).sum::<f32>() / length;
                assert!(cosine > 2f32.to_radians().cos(), "{corner:?}");
            }
        }
        // No vertex was split.
        assert_eq!(
            (mesh.clusters.len(), vertices),
            (1, surface.positions.len())
        );
    }
}

/// A square of `side` × `side` quads, two triangles each, facing +z, the triangles in an order far
/// from where they are: each 7,919th of them.
fn grid(side: u32) -> Surface {
    let positions = (0..=side)
        .flat_map(|y| (0..=side).map(move |x| [f64::from(x), f64::from(y), 0.0]))
        .collect();
    let at = |x: u32, y: u32| y * (side + 1) + x;
    let triangles = (0..side)
        .flat_map(|y| (0..side).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let [a, b, c, d] = [at(x, y), at(x + 1, y), at(x + 1, y + 1), at(x, y + 1)];
            [[a, b, c], [a, c, d]]
        })
        .collect::<Vec<_>>();
    let count = triangles.len();
    let triangles = (0..count).map(|i| triangles[i * 7_919 % count]).collect();
    Surface {
        positions,
        normals: None,
        triangles,
    }
}

#[test]
fn a_large_mesh_is_split_into_clusters_each_within_its_box() {
    let surface = grid(100);
    let mesh = surface.mesh().unwrap();
    assert_eq!(mesh.clusters.len(), 20_000_usize.div_ceil(CLUSTER));
    let mut count = 0;
    for cluster in &mesh.clusters {
        let triangles = triangles(cluster);
        count += triangles.len();
        assert!(triangles.len() <= CLUSTER);
        for corner in triangles.as_flattened() {
            for axis in 0..3 {
                let x = corner[axis];
                assert!(
                    cluster.min[axis] <= x && x <= cluster.max[axis],
                    "{corner:?}"
                );
            }
            assert_eq!(corner[3..], [0.0, 0.0, 1.0]);
        }
        // A compact part of the square: its box is little more than its triangles' area.
        let area = (cluster.max[0] - cluster.min[0]) * (cluster.max[1] - cluster.min[1]);
        assert!(area <= 1.25 * triangles.len() as f32 / 2.0, "{area}");
    }
    assert_eq!(count, 20_000);
}

#[test]
fn a_vertexs_normal_is_its_triangles_weighted_by_their_areas() {
    // A large triangle on z = 0, and a small one folded up 20° from it along their edge, y = 0.
    let fold = "v 0 0 0\nv 1 0 0\nv 0 10 0\nv 0 -1 0.364\nf 1 2 3\nf 2 1 4\n";
    let mesh = read(Format::Obj, fold.as_bytes()).unwrap().mesh().unwrap();
    let triangles = triangles(&mesh.clusters[0]);
    let on_the_edge = triangles
        .as_flattened()
        .iter()
        .filter(|corner| corner[1] == 0.0);
    // The edge's normal is near the large triangle's: unweighted, it would be 10° from it.
    for corner in on_the_edge {
        let degrees = corner[5].acos().to_degrees();
        assert!((1.0..3.0).contains(&degrees), "{degrees}");
    }
}

#[test]
fn a_file_without_triangles_of_any_area_or_too_far_for_f32_is_refused() {
    let flat = "v 0 0 0\nv 1 0 0\nv 2 0 0\nf 1 2 3\nf 1 1 2\n";
    let far = "v 0 0 0\nv 1e300 0 0\nv 0 1 0\nf 1 2 3\n";
    let points = "ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nend_header\n0 0 0\n";
    for (format, file, why) in [
        (
            Format::Obj,
            flat,
            "no triangles: the file has none of any area",
        ),
        (
            Format::Ply,
            points,
            "no triangles: the file has none of any area",
        ),
        (
            Format::Obj,
            far,
            "a position that f32 can't hold, even near the mesh's origin",
        ),
    ] {
        let surface = read(format, file.as_bytes()).unwrap();
        assert_eq!(surface.mesh().unwrap_err().to_string(), why);
    }
}

/// A content store of the test's own, in a folder removed when this is dropped.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_mesh_put_in_the_store_names_its_clusters_which_are_there_too() {
    let folder =
        Folder(std::env::temp_dir().join(format!("tetera2-io-put-{}", std::process::id())));
    let store = Store::open(&folder.0, 1 << 20).unwrap();
    let mesh = grid(100).mesh().unwrap();
    let put = mesh.put(&store).unwrap();
    let frame = store.get(&put.mesh).unwrap().unwrap();
    assert_eq!(cluster_handles(&frame).unwrap(), put.clusters);
    let decoded = mesh::Mesh::decode(&frame).unwrap();
    assert_eq!(decoded.levels.len(), 1);
    assert_eq!(decoded.levels[0].error, 0.0);
    for (listed, cluster) in decoded.levels[0].clusters.iter().zip(&mesh.clusters) {
        assert_eq!((listed.min, listed.max), (cluster.min, cluster.max));
        let stored = store.get(&listed.handle).unwrap().unwrap();
        assert_eq!(*stored, cluster.frame[..]);
    }
    // The same mesh puts the same content.
    assert_eq!(grid(100).mesh().unwrap().put(&store).unwrap(), put);
}
