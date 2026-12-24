//! The tvOS dev-data manifest: the Mac's `tvos-bundler dev-data` server lists the staged `GameData` tree in it, and
//! the app's sync (`Engine/apps/game/src/devdata.rs`) downloads the entries whose hash differs.
//!
//! Format (one TSV document, LF line endings):
//! ```text
//! # pj-devdata 1 <generation>
//! <path>\t<size>\t<blake3>
//! ```
//! The generation is the BLAKE3 of the rows (without the header line), so a manifest with no changed rows keeps its
//! generation and the app's sync only checks the local files.

use std::collections::BTreeMap;
use std::fmt;

use crate::hash::ContentHash;

/// The first line's prefix; the full line is `# pj-devdata 1 <generation>`.
pub const HEADER_PREFIX: &str = "# pj-devdata 1";

/// One file of the staged data: its byte size and BLAKE3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub size: u64,
    pub hash: ContentHash,
}

/// The manifest: a generation and the files of `Stage/GameData` (paths relative to it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevManifest {
    pub generation: ContentHash,
    pub entries: BTreeMap<String, Entry>,
}

/// A malformed manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestError(pub String);

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ManifestError {}

impl DevManifest {
    /// Builds the manifest of `entries` and derives its generation from their rows.
    pub fn from_entries(entries: BTreeMap<String, Entry>) -> Self {
        let body = rows(&entries);
        let generation = ContentHash::of(body.as_bytes());
        Self { generation, entries }
    }

    /// The wire form: the header line, then one row per file in path order.
    pub fn to_text(&self) -> String {
        let mut out = format!("{HEADER_PREFIX} {}\n", self.generation);
        out.push_str(&rows(&self.entries));
        out
    }

    /// Parses and validates a manifest; the generation must match the rows.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let err = |message: String| ManifestError(message);
        let mut lines = text.lines().enumerate();
        let Some((_, header)) = lines.next() else {
            return Err(err("the manifest is empty".into()));
        };
        let Some(generation) = header.strip_prefix(HEADER_PREFIX).and_then(|rest| rest.strip_prefix(' ')) else {
            return Err(err(format!("line 1: expected the header {HEADER_PREFIX:?} and a generation")));
        };
        let generation: ContentHash =
            generation.parse().map_err(|e: crate::hash::HashParseError| err(format!("line 1: {e}")))?;
        let mut entries = BTreeMap::new();
        for (i, line) in lines {
            if line.is_empty() {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            let [path, size, hash] = cols[..] else {
                return Err(err(format!("line {}: expected 3 columns", i + 1)));
            };
            check_path(path).map_err(|m| err(format!("line {}: {m}", i + 1)))?;
            let size = parse_size(size).ok_or_else(|| err(format!("line {}: bad size {size:?}", i + 1)))?;
            let hash: ContentHash =
                hash.parse().map_err(|e: crate::hash::HashParseError| err(format!("line {}: {e}", i + 1)))?;
            if entries.insert(path.to_string(), Entry { size, hash }).is_some() {
                return Err(err(format!("line {}: {path} is listed twice", i + 1)));
            }
        }
        let computed = Self::from_entries(entries);
        if computed.generation != generation {
            return Err(err(format!("the generation says {generation}, the rows hash to {}", computed.generation)));
        }
        Ok(computed)
    }
}

fn rows(entries: &BTreeMap<String, Entry>) -> String {
    let mut out = String::new();
    for (path, entry) in entries {
        out.push_str(path);
        out.push('\t');
        out.push_str(&entry.size.to_string());
        out.push('\t');
        out.push_str(&entry.hash.to_string());
        out.push('\n');
    }
    out
}

fn parse_size(text: &str) -> Option<u64> {
    let canonical =
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) && (text == "0" || !text.starts_with('0'));
    canonical.then(|| text.parse::<u64>().ok()).flatten()
}

/// Whether `rel` is a safe, relative, `/`-separated path inside the dev-data tree.
pub fn check_path(rel: &str) -> Result<(), String> {
    let bad = rel.is_empty()
        || rel.starts_with('/')
        || rel.ends_with('/')
        || rel.chars().any(|c| c == '\\' || c.is_control())
        || rel.split('/').any(|part| part.is_empty() || part == "." || part == "..");
    if bad { Err(format!("bad dev-data path {:?}", ssx_core::text::quoted(rel))) } else { Ok(()) }
}

/// Percent-encodes a relative path for `/file/<path>`; `/` stays, as do the unreserved URL characters.
pub fn encode_path(rel: &str) -> String {
    let mut out = String::with_capacity(rel.len());
    for byte in rel.bytes() {
        if matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Decodes a percent-encoded path; the result is not yet checked with [`check_path`].
pub fn decode_path(encoded: &str) -> Result<String, String> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
            let byte = hex
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| format!("bad percent escape at byte {i} of {:?}", ssx_core::text::quoted(encoded)))?;
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("{:?} is not UTF-8", ssx_core::text::quoted(encoded)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(entries: &[(&str, &[u8])]) -> DevManifest {
        let entries = entries
            .iter()
            .map(|(path, bytes)| (path.to_string(), Entry { size: bytes.len() as u64, hash: ContentHash::of(bytes) }))
            .collect();
        DevManifest::from_entries(entries)
    }

    #[test]
    fn round_trips_and_the_generation_follows_the_rows() {
        let a = manifest(&[("big/x.bin", b"one"), ("disc/movie.vp6", b"two")]);
        let text = a.to_text();
        assert!(text.starts_with("# pj-devdata 1 "));
        assert_eq!(DevManifest::parse(&text).unwrap(), a);
        let b = manifest(&[("big/x.bin", b"one"), ("disc/movie.vp6", b"changed")]);
        assert_ne!(a.generation, b.generation);
        let same = manifest(&[("big/x.bin", b"one"), ("disc/movie.vp6", b"two")]);
        assert_eq!(a.generation, same.generation, "the same rows keep the generation");
    }

    #[test]
    fn rejects_bad_manifests() {
        let good = manifest(&[("big/a", b"a")]).to_text();
        let forged =
            good.replacen(&manifest(&[("big/a", b"a")]).generation.to_string(), &ContentHash::of(b"x").to_string(), 1);
        assert!(DevManifest::parse(&forged).unwrap_err().0.contains("generation"));
        assert!(DevManifest::parse("").is_err());
        assert!(DevManifest::parse("path\tsize\tblake3\n").is_err());
        let hash = ContentHash::of(b"a");
        for path in ["../big/a", "/big/a", "big//a", "big/a/", "big/./a", "big\\a"] {
            let text = format!(
                "{HEADER_PREFIX} {}\n{path}\t1\t{hash}\n",
                DevManifest::from_entries(BTreeMap::new()).generation
            );
            assert!(DevManifest::parse(&text).is_err(), "path {path:?}");
        }
        let bad_size =
            format!("{HEADER_PREFIX} {}\nbig/a\t01\t{hash}\n", DevManifest::from_entries(BTreeMap::new()).generation);
        assert!(DevManifest::parse(&bad_size).is_err());
    }

    #[test]
    fn percent_encoding_round_trips_paths_with_spaces_and_non_ascii() {
        for path in ["big/a b/c.bin", "dlc/title updates/x%y", "big/caf\u{e9}/\u{ff}.dat"] {
            let encoded = encode_path(path);
            assert!(!encoded.contains(' '), "{encoded}");
            assert_eq!(decode_path(&encoded).unwrap(), path);
        }
        assert_eq!(encode_path("big/a b"), "big/a%20b");
        assert!(decode_path("bad%2").is_err());
        assert!(decode_path("bad%zz").is_err());
    }
}
