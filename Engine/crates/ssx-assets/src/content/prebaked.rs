//! The prebaked ASTC texture cache written by `tvos-bundler` (`Stage/GameData/Cache/Textures`): an `index.tsv`
//! mapping each base texture id to its AVTC entry, and one verified entry file per texture.
//!
//! The tvOS app has no ASTC encoder (decision M4); it reads a valid entry without decoding the source XPR/DDS at
//! all, and falls back to the decoded RGBA8 path when the entry is missing or the target is not ASTC.

use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

use ssx_content::ContentId;
use ssx_content::hash::ContentHash;
use ssx_content::texture::cache::TextureCache;
use ssx_content::texture::{AstcBlock, AstcChannel, BlockChain, GpuFormat, Shape, TextureKind, Want, fit};

pub const INDEX_FILE: &str = "index.tsv";
pub const INDEX_HEADER: &str = "id\tkind\tblock\tchannel\tshape\tshapes\tkey";
const MAX_LEVELS: usize = 96;

/// One prebaked texture: the cache key, kind, ASTC block/channel, shape and the (possibly face-flattened) level shapes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: ContentHash,
    pub kind: TextureKind,
    pub block: AstcBlock,
    pub channel: AstcChannel,
    pub shape: Shape,
    pub shapes: Vec<(u32, u32)>,
}

fn shape_name(shape: Shape) -> &'static str {
    match shape {
        Shape::Plane => "plane",
        Shape::Cube => "cube",
        Shape::Volume => "volume",
    }
}

fn parse_shape(text: &str) -> Option<Shape> {
    match text {
        "plane" => Some(Shape::Plane),
        "cube" => Some(Shape::Cube),
        "volume" => Some(Shape::Volume),
        _ => None,
    }
}

impl Entry {
    pub fn format(&self) -> GpuFormat {
        GpuFormat::Astc { block: self.block, channel: self.channel }
    }

    pub fn line(&self, id: &ContentId) -> String {
        let shapes: Vec<String> = self.shapes.iter().map(|(w, h)| format!("{w}x{h}")).collect();
        format!(
            "{id}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.kind.as_str(),
            self.block.name(),
            self.channel.name(),
            shape_name(self.shape),
            shapes.join(","),
            self.key
        )
    }
}

fn parse_shapes(text: &str) -> Option<Vec<(u32, u32)>> {
    let mut out = Vec::new();
    for part in text.split(',').filter(|p| !p.is_empty()) {
        let (w, h) = part.split_once('x')?;
        let w = w.parse::<u32>().ok().filter(|v| *v > 0)?;
        let h = h.parse::<u32>().ok().filter(|v| *v > 0)?;
        out.push((w, h));
    }
    (!out.is_empty() && out.len() <= MAX_LEVELS).then_some(out)
}

fn parse_kind(text: &str) -> Option<TextureKind> {
    TextureKind::ALL.into_iter().find(|k| k.as_str() == text)
}

/// Parses the index text; a malformed line makes the whole index unusable (`None`).
pub fn parse_index(text: &str) -> Option<BTreeMap<ContentId, Entry>> {
    let mut lines = text.lines();
    if lines.next()? != INDEX_HEADER {
        return None;
    }
    let mut entries = BTreeMap::new();
    for line in lines.filter(|l| !l.trim().is_empty()) {
        let cols: Vec<&str> = line.split('\t').collect();
        let [id, kind, block, channel, shape, shapes, key] = cols[..] else { return None };
        let id = ContentId::from_str(id).ok()?;
        let entry = Entry {
            key: key.parse().ok()?,
            kind: parse_kind(kind)?,
            block: AstcBlock::parse(block)?,
            channel: AstcChannel::parse(channel)?,
            shape: parse_shape(shape)?,
            shapes: parse_shapes(shapes)?,
        };
        if entries.insert(id, entry).is_some() {
            return None;
        }
    }
    Some(entries)
}

/// Writes the index (sorted by id) for `entries`.
pub fn write_index(dir: &Path, entries: &BTreeMap<ContentId, Entry>) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut text = String::from(INDEX_HEADER);
    text.push('\n');
    for (id, entry) in entries {
        text.push_str(&entry.line(id));
        text.push('\n');
    }
    std::fs::write(dir.join(INDEX_FILE), text)
}

pub struct Prebaked {
    cache: TextureCache,
    entries: BTreeMap<ContentId, Entry>,
}

impl Prebaked {
    /// Loads `<dir>/index.tsv`; a missing or malformed index is `None` (the decoded path is used).
    pub fn load(dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join(INDEX_FILE)).ok()?;
        let entries = parse_index(&text)?;
        Some(Prebaked { cache: TextureCache::new(dir), entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entry(&self, id: &ContentId) -> Option<&Entry> {
        self.entries.get(id)
    }

    /// The verified compressed chain for `id`, when the id's entry exists, has the shape `want` asks for, fits
    /// `want` and the entry file is intact. A cube's chain is face-major (face 0's mips, then face 1's…).
    pub fn chain(&self, id: &ContentId, want: &Want) -> Option<(BlockChain, TextureKind)> {
        let entry = self.entries.get(id)?;
        if entry.shape != want.shape {
            return None;
        }
        let kind = fit(entry.shape, Some(entry.kind), want).ok()?;
        let chain = self.cache.read_entry(&entry.key, entry.format(), &entry.shapes)?;
        Some((chain, kind))
    }

    pub fn cache(&self) -> &TextureCache {
        &self.cache
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssx_content::texture::{BlockLevel, Level, Texture, mips};

    fn id(s: &str) -> ContentId {
        s.parse().unwrap()
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ssx-prebaked-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_index_round_trips_and_rejects_damage() {
        let entry = Entry {
            key: ContentHash::of(b"entry"),
            kind: TextureKind::Normal,
            block: AstcBlock::B5x5,
            channel: AstcChannel::Unorm,
            shape: Shape::Plane,
            shapes: vec![(256, 256), (128, 128)],
        };
        let mut entries = BTreeMap::new();
        entries.insert(id("ssx:texture/worlds/textures/rock_norm"), entry.clone());
        let dir = temp("index");
        write_index(&dir, &entries).unwrap();
        let text = std::fs::read_to_string(dir.join(INDEX_FILE)).unwrap();
        assert_eq!(parse_index(&text), Some(entries));
        assert_eq!(parse_index("wrong\n"), None);
        assert_eq!(parse_index(&text.replace("5x5", "9x9")), None);
        assert_eq!(parse_index(&text.replace("normal", "bogus")), None);
        let duplicated = format!("{text}{}", text.lines().nth(1).unwrap());
        assert_eq!(parse_index(&duplicated), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_present_matching_entry_serves_the_chain_without_the_source() {
        let dir = temp("entry");
        let cache = TextureCache::new(&dir);
        let format = GpuFormat::Astc { block: AstcBlock::B6x6, channel: AstcChannel::UnormSrgb };
        let shapes = vec![(64, 64), (32, 32)];
        let chain = BlockChain {
            format,
            levels: shapes
                .iter()
                .map(|&(w, h)| BlockLevel { width: w, height: h, data: vec![7; format.level_bytes(w, h) as usize] })
                .collect(),
        };
        let hash = ContentHash::of(b"rock");
        let key = TextureCache::key_gpu(&hash, format, TextureKind::Color, &shapes);
        cache.write_entry(&key, &chain).unwrap();
        let mut entries = BTreeMap::new();
        entries.insert(
            id("ssx:texture/worlds/textures/rock"),
            Entry {
                key,
                kind: TextureKind::Color,
                block: AstcBlock::B6x6,
                channel: AstcChannel::UnormSrgb,
                shape: Shape::Plane,
                shapes: shapes.clone(),
            },
        );
        write_index(&dir, &entries).unwrap();
        let prebaked = Prebaked::load(&dir).unwrap();
        let (got, kind) = prebaked.chain(&id("ssx:texture/worlds/textures/rock"), &Want::PLANE).unwrap();
        assert_eq!((got, kind), (chain, TextureKind::Color));
        assert!(prebaked.chain(&id("ssx:texture/worlds/textures/rock"), &Want::NORMAL).is_none());
        assert!(prebaked.chain(&id("ssx:texture/worlds/textures/missing"), &Want::PLANE).is_none());
        std::fs::remove_file(dir.join(format!("{key}.bc"))).unwrap();
        assert!(prebaked.chain(&id("ssx:texture/worlds/textures/rock"), &Want::PLANE).is_none());
        let _ = std::fs::remove_dir_all(&dir);

        // Sanity: a texture decoded from RGBA can still be built for comparison.
        let t = Texture::from_rgba8(8, 8, vec![0; 8 * 8 * 4]).unwrap();
        assert_eq!(t.levels, mips::build_chain(Level { width: 8, height: 8, images: vec![vec![0; 256]] }));
    }
}
