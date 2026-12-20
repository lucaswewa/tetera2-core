//! PLY, version 1.0: a header of text, then the elements it declares, in ASCII or binary in
//! either byte order.
//!
//! - **The `vertex` element** gives the positions, its properties `x`, `y` and `z`, and the
//!   normals if it also has `nx`, `ny` and `nz`.
//! - **The `face` element's list** `vertex_indices`, or `vertex_index`, gives the polygons.
//! - **Other elements and properties** are read past, such as colours, or edges.

use crate::{Error, Format, Surface, fan, vertex};

/// How the body holds its values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Ascii,
    Little,
    Big,
}

/// A value's type.
#[derive(Debug, Clone, Copy)]
enum Scalar {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Scalar {
    /// The type that a header names `name`, by its name in PLY 1.0 or by its size.
    fn named(name: &str) -> Option<Scalar> {
        Some(match name {
            "char" | "int8" => Scalar::I8,
            "uchar" | "uint8" => Scalar::U8,
            "short" | "int16" => Scalar::I16,
            "ushort" | "uint16" => Scalar::U16,
            "int" | "int32" => Scalar::I32,
            "uint" | "uint32" => Scalar::U32,
            "float" | "float32" => Scalar::F32,
            "double" | "float64" => Scalar::F64,
            _ => return None,
        })
    }
}

/// A property: a value, or a list of them after their count.
#[derive(Debug)]
enum Property {
    Value(Scalar),
    List { count: Scalar, item: Scalar },
}

/// An element the header declares: how many, and their properties, in order.
#[derive(Debug)]
struct Element {
    name: String,
    count: usize,
    properties: Vec<(String, Property)>,
}

/// Reads a PLY file.
pub(crate) fn read(bytes: &[u8]) -> Result<Surface, Error> {
    let (encoding, elements, body) = header(bytes)?;
    let text;
    let mut values = match encoding {
        Encoding::Ascii => {
            text = String::from_utf8_lossy(&bytes[body..]);
            Values::Ascii(text.split_ascii_whitespace())
        }
        Encoding::Little | Encoding::Big => Values::Binary {
            bytes: &bytes[body..],
            big: encoding == Encoding::Big,
        },
    };
    let vertices: usize = elements
        .iter()
        .filter(|element| element.name == "vertex")
        .map(|element| element.count)
        .sum();
    let mut surface = Surface {
        positions: Vec::new(),
        normals: None,
        triangles: Vec::new(),
    };
    let mut normals = Vec::new();
    for element in &elements {
        let find = |name: &str| {
            element
                .properties
                .iter()
                .position(|(property, _)| property == name)
        };
        let [x, y, z, nx, ny, nz] = ["x", "y", "z", "nx", "ny", "nz"].map(find);
        let indices = find("vertex_indices").or(find("vertex_index"));
        match element.name.as_str() {
            "vertex" if x.is_none() || y.is_none() || z.is_none() => {
                return Err(error("its vertex element has no x, y and z"));
            }
            "face" if indices.is_none() => {
                return Err(error("its face element has no list vertex_indices"));
            }
            _ => {}
        }
        let has_normals = nx.is_some() && ny.is_some() && nz.is_some();
        let mut row: Vec<f64> = Vec::new();
        let mut polygon: Vec<u32> = Vec::new();
        for item in 0..element.count {
            let at = |why: String| {
                let (name, count) = (&element.name, element.count);
                error(format!("its {name} {} of {count}: {why}", item + 1))
            };
            row.clear();
            polygon.clear();
            for (index, (_, property)) in element.properties.iter().enumerate() {
                match *property {
                    Property::Value(scalar) => row.push(values.next(scalar).map_err(at)?),
                    Property::List { count, item: each } => {
                        let length = values.next(count).map_err(at)?;
                        if length.fract() != 0.0 || length < 0.0 {
                            return Err(at(format!("a list of {length} values")));
                        }
                        row.push(f64::NAN);
                        for _ in 0..length as usize {
                            let value = values.next(each).map_err(at)?;
                            if Some(index) != indices || element.name != "face" {
                                continue;
                            }
                            let corner = vertex(value, vertices).ok_or_else(|| {
                                at(format!("vertex {value}, but the file has {vertices}"))
                            })?;
                            polygon.push(corner);
                        }
                    }
                }
            }
            match element.name.as_str() {
                "vertex" => {
                    let value = |property: Option<usize>| property.map_or(0.0, |at| row[at]);
                    surface.positions.push([x, y, z].map(value));
                    if has_normals {
                        normals.push([nx, ny, nz].map(|property| value(property) as f32));
                    }
                }
                "face" => surface.triangles.extend(fan(&polygon)),
                _ => {}
            }
        }
    }
    if !normals.is_empty() && normals.len() == surface.positions.len() {
        surface.normals = Some(normals);
    }
    Ok(surface)
}

/// The header: how the body holds its values, its elements, and where the body starts.
fn header(bytes: &[u8]) -> Result<(Encoding, Vec<Element>, usize), Error> {
    let mut encoding = None;
    let mut elements: Vec<Element> = Vec::new();
    let mut at = 0;
    for number in 1.. {
        let rest = &bytes[at..];
        let Some(length) = rest.iter().position(|&byte| byte == b'\n') else {
            return Err(match number {
                1 => error("it doesn't start with the line `ply`"),
                _ => error("its header has no line `end_header`"),
            });
        };
        let line = String::from_utf8_lossy(&rest[..length]);
        let line = line.trim_end_matches('\r');
        at += length + 1;
        let wrong = |why: &str| error(format!("its header's line {number}, `{line}`: {why}"));
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        match words[..] {
            ["ply"] if number == 1 => {}
            _ if number == 1 => return Err(error("it doesn't start with the line `ply`")),
            ["format", name, "1.0"] => {
                encoding = Some(match name {
                    "ascii" => Encoding::Ascii,
                    "binary_little_endian" => Encoding::Little,
                    "binary_big_endian" => Encoding::Big,
                    _ => return Err(wrong("an encoding that PLY 1.0 hasn't")),
                });
            }
            ["comment", ..] | ["obj_info", ..] | [] => {}
            ["element", name, count] => elements.push(Element {
                name: name.to_owned(),
                count: count.parse().map_err(|_| wrong("a count that isn't one"))?,
                properties: Vec::new(),
            }),
            ["property", ref kind @ .., name] => {
                let property = match *kind {
                    [scalar] => Scalar::named(scalar).map(Property::Value),
                    ["list", count, item] => Scalar::named(count)
                        .zip(Scalar::named(item))
                        .map(|(count, item)| Property::List { count, item }),
                    _ => None,
                };
                let property = property.ok_or_else(|| wrong("a type that PLY 1.0 hasn't"))?;
                let element = elements
                    .last_mut()
                    .ok_or_else(|| wrong("a property before any element"))?;
                element.properties.push((name.to_owned(), property));
            }
            ["end_header"] => {
                let encoding = encoding.ok_or_else(|| error("its header has no format"))?;
                return Ok((encoding, elements, at));
            }
            _ => return Err(wrong("not a line of PLY 1.0's header")),
        }
    }
    unreachable!("the lines are counted until the header ends")
}

/// The body's values, read in order.
enum Values<'a> {
    Ascii(std::str::SplitAsciiWhitespace<'a>),
    Binary { bytes: &'a [u8], big: bool },
}

impl Values<'_> {
    /// The next value, a `scalar`, as an `f64`, which holds each exactly.
    fn next(&mut self, scalar: Scalar) -> Result<f64, String> {
        match self {
            Values::Ascii(words) => {
                let word = words.next().ok_or("the file ends")?;
                word.parse().map_err(|_| format!("`{word}` isn't a number"))
            }
            Values::Binary { bytes, big } => {
                macro_rules! take {
                    ($type:ty) => {{
                        const SIZE: usize = size_of::<$type>();
                        let (value, rest) =
                            bytes.split_first_chunk::<SIZE>().ok_or("the file ends")?;
                        *bytes = rest;
                        f64::from(match big {
                            true => <$type>::from_be_bytes(*value),
                            false => <$type>::from_le_bytes(*value),
                        })
                    }};
                }
                Ok(match scalar {
                    Scalar::I8 => take!(i8),
                    Scalar::U8 => take!(u8),
                    Scalar::I16 => take!(i16),
                    Scalar::U16 => take!(u16),
                    Scalar::I32 => take!(i32),
                    Scalar::U32 => take!(u32),
                    Scalar::F32 => take!(f32),
                    Scalar::F64 => take!(f64),
                })
            }
        }
    }
}

fn error(why: impl std::fmt::Display) -> Error {
    Error::of(Format::Ply, why)
}
