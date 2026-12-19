//! SHA-256 and `SHA256SUMS`, the checksums each release carries beside its assets (tetera2's
//! ADR-0003).

#[cfg(test)]
use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

/// The checksums' file each release carries beside its assets.
pub const SUMS: &str = "SHA256SUMS";

/// Reads a `SHA256SUMS` file: `<hex>  <name>` a line, as `sha256sum` writes it. tetera2's
/// `fetch` reads it so; here, the tests check that what `release` writes reads back.
#[cfg(test)]
pub fn parse_sums(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut sums = BTreeMap::new();
    for (n, line) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let (hex, file) = line
            .split_once(char::is_whitespace)
            .ok_or_else(|| format!("{SUMS}, line {}: no file name", n + 1))?;
        let file = file.trim_start().trim_start_matches('*');
        if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("{SUMS}, line {}: not a SHA-256", n + 1));
        }
        sums.insert(file.to_owned(), hex.to_ascii_lowercase());
    }
    Ok(sums)
}

/// The SHA-256 of `bytes`, in lower-case hex.
pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_are_read_and_checked() {
        let hex = sha256(b"abc");
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let sums = parse_sums(&format!("{hex}  openapi.json\n{hex} *server.zip\n")).unwrap();
        assert_eq!(sums["openapi.json"], hex);
        assert_eq!(sums["server.zip"], hex);
        assert!(parse_sums("abc  openapi.json").is_err());
        assert!(parse_sums(&hex).is_err());
    }
}
