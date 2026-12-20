//! Each format's fixtures, the cube, in ASCII and in binary, and the files each refuses, with why.

use tetera2_io::{Format, Surface, read};

const PLY: &[u8] = include_bytes!("fixtures/cube.ply");
const STL: &[u8] = include_bytes!("fixtures/cube.stl");
const OBJ: &[u8] = include_bytes!("fixtures/cube.obj");

/// The fixtures' cube: its corners, and its faces, counterclockwise seen from outside, with
/// their normals.
const CORNERS: [[f64; 3]; 8] = [
    [0.0, 0.0, 0.0],
    [1.0, 0.0, 0.0],
    [1.0, 1.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, 0.0, 1.0],
    [1.0, 0.0, 1.0],
    [1.0, 1.0, 1.0],
    [0.0, 1.0, 1.0],
];
const FACES: [([usize; 4], [f32; 3]); 6] = [
    ([0, 3, 2, 1], [0.0, 0.0, -1.0]),
    ([4, 5, 6, 7], [0.0, 0.0, 1.0]),
    ([0, 1, 5, 4], [0.0, -1.0, 0.0]),
    ([1, 2, 6, 5], [1.0, 0.0, 0.0]),
    ([2, 3, 7, 6], [0.0, 1.0, 0.0]),
    ([3, 0, 4, 7], [-1.0, 0.0, 0.0]),
];

/// The cube's triangles, by their corners' positions, as each fixture has them: each face a fan.
fn cube() -> Vec<[[f64; 3]; 3]> {
    let fan = |[a, b, c, d]: [usize; 4]| [[a, b, c], [a, c, d]];
    let triangles = FACES.into_iter().flat_map(|(quad, _)| fan(quad));
    triangles.map(|t| t.map(|v| CORNERS[v])).collect()
}

/// A surface's triangles, by their corners' positions.
fn triangles(surface: &Surface) -> Vec<[[f64; 3]; 3]> {
    let corner = |vertex: u32| surface.positions[vertex as usize];
    surface.triangles.iter().map(|t| t.map(corner)).collect()
}

#[test]
fn each_formats_fixture_is_the_cube() {
    for (format, bytes) in [(Format::Ply, PLY), (Format::Stl, STL), (Format::Obj, OBJ)] {
        let surface = read(format, bytes).unwrap();
        assert_eq!(triangles(&surface), cube(), "{format}");
    }
    // PLY's colours and texture coordinates are read past. STL's corners are made one vertex for
    // each position, −0 as +0, as the fixture's first is, and its normals read past.
    for (format, bytes) in [(Format::Ply, PLY), (Format::Stl, STL)] {
        let surface = read(format, bytes).unwrap();
        assert_eq!(
            (surface.positions.len(), surface.normals),
            (8, None),
            "{format}"
        );
    }
    // Each of OBJ's pairs of a position and a normal is a vertex.
    let obj = read(Format::Obj, OBJ).unwrap();
    let normals = obj.normals.as_ref().unwrap();
    assert_eq!((obj.positions.len(), normals.len()), (24, 24));
    let faces = FACES.iter().flat_map(|&(_, normal)| [normal; 2]);
    for (triangle, normal) in obj.triangles.iter().zip(faces) {
        assert_eq!(triangle.map(|v| normals[v as usize]), [normal; 3]);
    }
}

/// `surface` as a binary STL file. Its header starts with `solid`, as some writers' do: its
/// length says it's binary.
fn binary_stl(surface: &Surface) -> Vec<u8> {
    let mut bytes = b"solid".to_vec();
    bytes.resize(80, b' ');
    bytes.extend((surface.triangles.len() as u32).to_le_bytes());
    for corners in triangles(surface) {
        // Its normal, zeros, as many writers write.
        bytes.extend([0; 12]);
        for x in corners.as_flattened() {
            bytes.extend((*x as f32).to_le_bytes());
        }
        bytes.extend([0; 2]);
    }
    bytes
}

/// `surface` as a binary PLY file, in either byte order, with Windows' line ends: its positions
/// as doubles and a byte of flags, and its faces as lists of `uint`.
fn binary_ply(surface: &Surface, big: bool) -> Vec<u8> {
    let order = ["binary_little_endian", "binary_big_endian"][usize::from(big)];
    let (vertices, faces) = (surface.positions.len(), surface.triangles.len());
    let header = [
        "ply".to_owned(),
        format!("format {order} 1.0"),
        format!("element vertex {vertices}"),
        "property double x\r\nproperty double y\r\nproperty double z".to_owned(),
        "property uchar flags".to_owned(),
        format!("element face {faces}"),
        "property list uchar uint vertex_indices".to_owned(),
        "end_header\r\n".to_owned(),
    ];
    let mut bytes = header.join("\r\n").into_bytes();
    for position in &surface.positions {
        for x in position {
            bytes.extend(if big {
                x.to_be_bytes()
            } else {
                x.to_le_bytes()
            });
        }
        bytes.push(7);
    }
    for triangle in &surface.triangles {
        bytes.push(3);
        for v in triangle {
            bytes.extend(if big {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            });
        }
    }
    bytes
}

#[test]
fn binary_files_read_as_their_ascii_fixtures_do() {
    let ply = read(Format::Ply, PLY).unwrap();
    for big in [false, true] {
        assert_eq!(
            read(Format::Ply, &binary_ply(&ply, big)).unwrap(),
            ply,
            "{big}"
        );
    }
    let stl = read(Format::Stl, STL).unwrap();
    assert_eq!(read(Format::Stl, &binary_stl(&stl)).unwrap(), stl);
}

#[test]
fn an_obj_files_normals_are_used_only_if_every_corner_has_one() {
    let obj = String::from_utf8(OBJ.to_vec()).unwrap();
    let bare = obj.replace("f 1//1 4//1 3//1 2//1", "f 1 4 3 2");
    let surface = read(Format::Obj, bare.as_bytes()).unwrap();
    assert_eq!(triangles(&surface), cube());
    assert_eq!((surface.positions.len(), surface.normals), (8, None));
}

/// `fixture` with `from` replaced by `to`, once.
fn changed(fixture: &[u8], from: &str, to: &str) -> Vec<u8> {
    let text = std::str::from_utf8(fixture).unwrap();
    assert_eq!(text.matches(from).count(), 1, "{from}");
    text.replace(from, to).into_bytes()
}

#[test]
fn a_file_that_isnt_a_mesh_of_its_format_is_refused_with_why() {
    let ply = read(Format::Ply, PLY).unwrap();
    let binary = binary_ply(&ply, false);
    let cut = &PLY[..PLY.len() - 4];
    let cases: Vec<(Format, Vec<u8>, &str)> = vec![
        (
            Format::Ply,
            STL.to_vec(),
            "it doesn't start with the line `ply`",
        ),
        (
            Format::Ply,
            b"ply\nformat ascii 1.0\n".to_vec(),
            "its header has no line `end_header`",
        ),
        (
            Format::Ply,
            changed(PLY, "format ascii", "format binary_middle_endian"),
            "its header's line 2, `format binary_middle_endian 1.0`: an encoding that PLY 1.0 hasn't",
        ),
        (
            Format::Ply,
            changed(PLY, "property float y", "property quad y"),
            "its header's line 6, `property quad y`: a type that PLY 1.0 hasn't",
        ),
        (
            Format::Ply,
            changed(PLY, "property float z", "property float w"),
            "its vertex element has no x, y and z",
        ),
        (Format::Ply, cut.to_vec(), "its face 6 of 6: the file ends"),
        (
            Format::Ply,
            binary[..binary.len() - 3].to_vec(),
            "its face 12 of 12: the file ends",
        ),
        (
            Format::Ply,
            changed(PLY, "4 3 0 4 7", "4 3 0 4 8"),
            "its face 6 of 6: vertex 8, but the file has 8",
        ),
        (
            Format::Ply,
            changed(PLY, "0 1 1 0 0 255", "0 1 one 0 0 255"),
            "its vertex 8 of 8: `one` isn't a number",
        ),
        (
            Format::Stl,
            b"\x00\x01".to_vec(),
            "it's neither binary, 84 bytes and 50 for each triangle, nor ASCII, from `solid`",
        ),
        (
            Format::Stl,
            changed(STL, "      vertex 1 1 0\n      vertex 1 0 0\n", ""),
            "its facet 2: 1 vertices, not 3",
        ),
        (
            Format::Stl,
            changed(
                STL,
                "vertex -0 0 0\n      vertex 0 1 0",
                "vertex -0 0 0\n      vertex 0 one 0",
            ),
            "its facet 1: `one` isn't a number",
        ),
        (
            Format::Stl,
            STL[..STL.len() - 30].to_vec(),
            "its facet 12: the file ends",
        ),
        (
            Format::Obj,
            changed(OBJ, "f 1//1 4//1 3//1 2//1", "f 1//1 4//1 3//1 9//1"),
            "its line 25: `9//1` names no position defined before it",
        ),
        (
            Format::Obj,
            changed(OBJ, "f 1//1 4//1 3//1 2//1", "f 1//1 4//1 3//1 0//1"),
            "its line 25: `0//1` names no position defined before it",
        ),
        (
            Format::Obj,
            changed(OBJ, "f 1//1 4//1 3//1 2//1", "f 1//1 4//1 3//1 2//7"),
            "its line 25: `2//7` names no normal defined before it",
        ),
        (
            Format::Obj,
            changed(OBJ, "v 1 1 0\n", "v 1 1\n"),
            "its line 7: `v` with fewer than three numbers",
        ),
        (
            Format::Obj,
            changed(OBJ, "v 1 1 0\n", "v 1 inf 0\n"),
            "vertex 3's position isn't three finite numbers",
        ),
    ];
    for (format, bytes, why) in cases {
        let article = if format == Format::Ply { "a" } else { "an" };
        let expected = format!("not {article} {format} mesh: {why}");
        assert_eq!(read(format, &bytes).unwrap_err().to_string(), expected);
    }
}
