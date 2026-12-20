//! OBJ, Wavefront's: lines of text.
//!
//! - **`v` lines** give the positions, and **`vn` lines** the normals.
//! - **`f` lines** give the polygons, each corner `v`, `v/vt`, `v/vt/vn` or `v//vn`: numbers from
//!   1, or from −1 for the last defined before the line.
//! - **The normals are used if every corner has one:** each pair of a position and a normal is
//!   then a vertex. Otherwise they're computed.
//! - **Other lines are read past:** texture coordinates, groups, objects, smoothing groups,
//!   materials, lines and points.

use std::collections::HashMap;

use crate::{Error, Format, Surface, fan, vertex};

/// Reads an OBJ file.
pub(crate) fn read(bytes: &[u8]) -> Result<Surface, Error> {
    let text = String::from_utf8_lossy(bytes);
    let (mut positions, mut normals) = (Vec::new(), Vec::<[f64; 3]>::new());
    // Each triangle's corners: a position, and a normal if it has one.
    let mut corners: Vec<[(u32, Option<u32>); 3]> = Vec::new();
    let mut polygon = Vec::new();
    for (line, row) in text.lines().zip(1..) {
        let at = |why: String| Error::of(Format::Obj, format!("its line {row}: {why}"));
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some(keyword @ ("v" | "vn")) => {
                let values: Vec<&str> = words.by_ref().take(3).collect();
                let three = match values[..] {
                    [x, y, z] => [x, y, z].map(str::parse::<f64>),
                    _ => return Err(at(format!("`{keyword}` with fewer than three numbers"))),
                };
                let three = match three {
                    [Ok(x), Ok(y), Ok(z)] => [x, y, z],
                    _ => return Err(at(format!("`{line}` holds what isn't a number"))),
                };
                match keyword {
                    "v" => positions.push(three),
                    _ => normals.push(three),
                }
            }
            Some("f") => {
                polygon.clear();
                for word in words {
                    let mut numbers = word.split('/');
                    let position = numbers.next().unwrap_or_default();
                    let normal = numbers.nth(1).filter(|normal| !normal.is_empty());
                    let position = number(position, positions.len()).ok_or_else(|| {
                        at(format!("`{word}` names no position defined before it"))
                    })?;
                    let normal = match normal {
                        Some(normal) => Some(number(normal, normals.len()).ok_or_else(|| {
                            at(format!("`{word}` names no normal defined before it"))
                        })?),
                        None => None,
                    };
                    polygon.push((position, normal));
                }
                corners.extend(fan(&polygon));
            }
            _ => {}
        }
    }
    let with_normals = corners
        .as_flattened()
        .iter()
        .all(|(_, normal)| normal.is_some());
    if !with_normals || corners.is_empty() {
        let triangles = corners
            .iter()
            .map(|corners| corners.map(|(v, _)| v))
            .collect();
        return Ok(Surface {
            positions,
            normals: None,
            triangles,
        });
    }
    // Each pair of a position and a normal is a vertex.
    let mut vertices = HashMap::new();
    let mut surface = Surface {
        positions: Vec::new(),
        normals: Some(Vec::new()),
        triangles: Vec::new(),
    };
    for triangle in &corners {
        let triangle = triangle.map(|(position, normal)| {
            let normal = normal.expect("every corner has a normal");
            *vertices.entry((position, normal)).or_insert_with(|| {
                surface.positions.push(positions[position as usize]);
                let normal = normals[normal as usize].map(|x| x as f32);
                surface.normals.as_mut().expect("normals").push(normal);
                (surface.positions.len() - 1) as u32
            })
        });
        surface.triangles.push(triangle);
    }
    Ok(surface)
}

/// The vertex or normal that `word` numbers, of the `count` defined so far: from 1, or from −1 for
/// the last.
fn number(word: &str, count: usize) -> Option<u32> {
    let number: i64 = word.parse().ok()?;
    let index = match number {
        0 => return None,
        _ if number > 0 => number - 1,
        _ => count as i64 + number,
    };
    vertex(index as f64, count)
}
