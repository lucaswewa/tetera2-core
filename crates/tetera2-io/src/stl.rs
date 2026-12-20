//! STL: binary, 80 bytes of header, a count of triangles and 50 bytes each; or ASCII, from
//! `solid` to `endsolid`.
//!
//! - **Its triangles share no vertices:** the same position, to the bit, is made one vertex.
//! - **Its normals are read past,** as many files write zeros: they're computed from the
//!   triangles, which are counterclockwise seen from outside.

use std::collections::HashMap;

use crate::{Error, Format, Surface};

/// A binary file's bytes before its triangles.
const HEADER: usize = 84;
/// A binary file's bytes for each triangle: its normal, its three corners and two bytes more.
const TRIANGLE: usize = 50;

/// Reads an STL file.
pub(crate) fn read(bytes: &[u8]) -> Result<Surface, Error> {
    let corners = match binary(bytes) {
        Some(count) => (0..count)
            .flat_map(|triangle| {
                let start = HEADER + TRIANGLE * triangle + 12;
                (0..3).map(move |corner| {
                    let at = start + 12 * corner;
                    [0, 1, 2].map(|axis| {
                        let value = &bytes[at + 4 * axis..at + 4 * axis + 4];
                        f64::from(f32::from_le_bytes(value.try_into().expect("four bytes")))
                    })
                })
            })
            .collect(),
        None => ascii(bytes)?,
    };
    // The same position, to the bit, is one vertex: −0 is +0.
    let mut vertices = HashMap::new();
    let mut positions = Vec::new();
    let indices: Vec<u32> = corners
        .iter()
        .map(|corner: &[f64; 3]| {
            let key = corner.map(|x| (x + 0.0).to_bits());
            *vertices.entry(key).or_insert_with(|| {
                positions.push(*corner);
                (positions.len() - 1) as u32
            })
        })
        .collect();
    let (triangles, _) = indices.as_chunks::<3>();
    Ok(Surface {
        positions,
        normals: None,
        triangles: triangles.to_vec(),
    })
}

/// A binary file's count of triangles, if `bytes` are as long as it says.
fn binary(bytes: &[u8]) -> Option<usize> {
    let count = u32::from_le_bytes(bytes.get(80..HEADER)?.try_into().ok()?) as usize;
    (bytes.len() as u64 == HEADER as u64 + TRIANGLE as u64 * count as u64).then_some(count)
}

/// An ASCII file's corners, three a facet.
fn ascii(bytes: &[u8]) -> Result<Vec<[f64; 3]>, Error> {
    let text = String::from_utf8_lossy(bytes);
    let mut words = text.split_ascii_whitespace();
    if words.next() != Some("solid") {
        return Err(Error::of(
            Format::Stl,
            "it's neither binary, 84 bytes and 50 for each triangle, nor ASCII, from `solid`",
        ));
    }
    let mut corners = Vec::new();
    // The facets so far, and where the corners of the one that's open start.
    let (mut facets, mut open) = (0, None);
    while let Some(word) = words.next() {
        match (word, open) {
            ("facet", None) => {
                facets += 1;
                open = Some(corners.len());
            }
            ("vertex", Some(_)) => {
                let mut corner = [0.0; 3];
                for value in &mut corner {
                    let word = words.next().ok_or_else(|| at(facets, "the file ends"))?;
                    *value = word
                        .parse()
                        .map_err(|_| at(facets, format!("`{word}` isn't a number")))?;
                }
                corners.push(corner);
            }
            ("endfacet", Some(start)) if corners.len() - start == 3 => open = None,
            ("endfacet", Some(start)) => {
                let count = corners.len() - start;
                return Err(at(facets, format!("{count} vertices, not 3")));
            }
            ("facet" | "vertex" | "endfacet", _) => {
                return Err(at(facets, format!("`{word}` where it can't be")));
            }
            _ => {}
        }
    }
    match open {
        Some(_) => Err(at(facets, "the file ends")),
        None => Ok(corners),
    }
}

/// The error `why` in the ASCII file's facet `facet`.
fn at(facet: usize, why: impl std::fmt::Display) -> Error {
    Error::of(Format::Stl, format!("its facet {facet}: {why}"))
}
