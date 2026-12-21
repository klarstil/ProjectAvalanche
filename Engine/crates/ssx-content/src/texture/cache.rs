use std::path::{Path, PathBuf};

use super::encode::{ENCODER, encode_chain};
use super::{BlockChain, BlockFormat, BlockLevel, GpuFormat, Texture, TextureKind};
use crate::hash::ContentHash;

const MAGIC: &[u8; 4] = b"AVTC";
/// Version 2: the format word is a [`GpuFormat`] code (BC 1-7, ASTC in `0x100`).
const VERSION: u32 = 2;
const MAX_LEVELS: usize = 16;

/// The encoder identity for prebaked ASTC entries in the cache key (the Mac-side tvos-bundler encoder).
pub const ASTC_ENCODER: &str = "ctt-astcenc 0.7.0 astcenc medium";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Hit,
    Stored,
    Encoded,
}

#[derive(Clone, Debug)]
pub struct TextureCache {
    dir: PathBuf,
}

impl TextureCache {
    pub fn new(dir: &Path) -> Self {
        TextureCache { dir: dir.to_path_buf() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The encoder identity that keys `format`'s entries: the BC encoder for BC, the prebake encoder for ASTC.
    pub fn encoder_for(format: GpuFormat) -> &'static str {
        match format {
            GpuFormat::Bc(_) => ENCODER,
            GpuFormat::Astc { .. } => ASTC_ENCODER,
        }
    }

    pub fn key(source: &ContentHash, format: BlockFormat, kind: TextureKind, shapes: &[(u32, u32)]) -> ContentHash {
        Self::key_gpu(source, format.into(), kind, shapes)
    }

    /// The cache key of `format`'s entry for `source`: source hash, format (block size and channel included), kind,
    /// the encoder identity and the level shapes.
    pub fn key_gpu(source: &ContentHash, format: GpuFormat, kind: TextureKind, shapes: &[(u32, u32)]) -> ContentHash {
        let mut h = blake3::Hasher::new();
        h.update(b"ava-texture-cache\0");
        h.update(&source.0);
        h.update(&format.code().to_le_bytes());
        h.update(kind.as_str().as_bytes());
        h.update(b"\0");
        h.update(Self::encoder_for(format).as_bytes());
        for (w, ht) in shapes {
            h.update(&w.to_le_bytes());
            h.update(&ht.to_le_bytes());
        }
        ContentHash(*h.finalize().as_bytes())
    }

    fn path(&self, key: &ContentHash) -> PathBuf {
        self.dir.join(format!("{key}.bc"))
    }

    /// Reads a verified entry for `format` and `shapes`; a missing, damaged or stale entry is `None`.
    pub fn read_entry(&self, key: &ContentHash, format: GpuFormat, shapes: &[(u32, u32)]) -> Option<BlockChain> {
        if shapes.len() > MAX_LEVELS {
            return None;
        }
        let expected: u64 = shapes.iter().map(|&(w, h)| format.level_bytes(w, h)).sum();
        let len = 16 + 16 * shapes.len() as u64 + expected + 32;
        let bytes = read_capped(&self.path(key), len)?;
        let (body, hash) = bytes.split_at_checked(bytes.len().checked_sub(32)?)?;
        if blake3::hash(body).as_bytes() != hash || body.get(..4)? != MAGIC {
            return None;
        }
        let word = |at: usize| body.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        if word(4)? != VERSION || word(8)? != format.code() || word(12)? as usize != shapes.len() {
            return None;
        }
        let mut at = 16 + 16 * shapes.len();
        let mut levels = Vec::with_capacity(shapes.len());
        for (i, &(w, h)) in shapes.iter().enumerate() {
            let head = 16 + 16 * i;
            let n = format.level_bytes(w, h) as usize;
            if (word(head)?, word(head + 4)?) != (w, h) || u64::from(word(head + 8)?) != n as u64 {
                return None;
            }
            levels.push(BlockLevel { width: w, height: h, data: body.get(at..at + n)?.to_vec() });
            at += n;
        }
        (at == body.len()).then_some(BlockChain { format, levels })
    }

    /// Writes an entry (atomically) with its blake3 trailer.
    pub fn write_entry(&self, key: &ContentHash, chain: &BlockChain) -> Result<(), String> {
        let mut body = MAGIC.to_vec();
        for v in [VERSION, chain.format.code(), chain.levels.len() as u32] {
            body.extend(v.to_le_bytes());
        }
        for l in &chain.levels {
            for v in [l.width, l.height, l.data.len() as u32, 0] {
                body.extend(v.to_le_bytes());
            }
        }
        chain.levels.iter().for_each(|l| body.extend_from_slice(&l.data));
        body.extend_from_slice(blake3::hash(&body).as_bytes());
        ssx_files::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        ssx_files::replace(&self.path(key), &body, &ssx_files::Options::new()).map_err(|e| e.to_string())
    }
}

fn read_capped(path: &Path, len: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() != len {
        return None;
    }
    let mut out = Vec::with_capacity(len as usize);
    file.take(len + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 == len).then_some(out)
}

pub fn blocks_for(
    cache: Option<&TextureCache>,
    texture: &Texture,
    format: BlockFormat,
    kind: TextureKind,
) -> Result<(BlockChain, Outcome, Option<String>), String> {
    let shapes: Vec<(u32, u32)> = texture.levels.iter().map(|l| (l.width, l.height)).collect();
    if shapes.len() > MAX_LEVELS {
        return Err(format!("{} levels", shapes.len()));
    }
    let gpu = GpuFormat::Bc(format);
    let key = match (cache, &texture.source) {
        (Some(c), Some(source)) => Some((c, TextureCache::key_gpu(source, gpu, kind, &shapes))),
        _ => None,
    };
    if let Some((c, key)) = &key
        && let Some(chain) = c.read_entry(key, gpu, &shapes)
    {
        return Ok((chain, Outcome::Hit, None));
    }
    let chain = encode_chain(texture, format, kind)?;
    match key {
        Some((c, key)) => match c.write_entry(&key, &chain) {
            Ok(()) => Ok((chain, Outcome::Stored, None)),
            Err(e) => Ok((chain, Outcome::Encoded, Some(e))),
        },
        None => Ok((chain, Outcome::Encoded, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    use crate::texture::{AstcBlock, AstcChannel, Level, Shape, mips};

    fn texture(seed: u8) -> Texture {
        let image: Vec<u8> = (0..32u32 * 32).flat_map(|i| [(i as u8).wrapping_mul(seed), seed, 9, 255]).collect();
        let levels = mips::build_chain(Level { width: 32, height: 32, images: vec![image.clone()] });
        Texture { shape: Shape::Plane, levels, blocks: None, kind: None, source: Some(ContentHash::of(&image)) }
    }

    #[test]
    fn stores_reads_and_rejects_damaged_entries() {
        let dir = TestDir::new("texcache");
        let cache = TextureCache::new(&dir.0.join("Cache"));
        let t = texture(3);
        let (a, o, e) = blocks_for(Some(&cache), &t, BlockFormat::Bc1, TextureKind::Color).unwrap();
        assert_eq!((o, e), (Outcome::Stored, None));
        let (b, o, _) = blocks_for(Some(&cache), &t, BlockFormat::Bc1, TextureKind::Color).unwrap();
        assert_eq!((o, &b), (Outcome::Hit, &a));
        let (_, o, _) = blocks_for(Some(&cache), &t, BlockFormat::Bc1, TextureKind::Data).unwrap();
        assert_eq!(o, Outcome::Stored);
        let shapes: Vec<_> = t.levels.iter().map(|l| (l.width, l.height)).collect();
        let key = TextureCache::key(t.source.as_ref().unwrap(), BlockFormat::Bc1, TextureKind::Color, &shapes);
        let path = cache.path(&key);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[40] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        let (c, o, _) = blocks_for(Some(&cache), &t, BlockFormat::Bc1, TextureKind::Color).unwrap();
        assert_eq!((o, &c), (Outcome::Stored, &a));
        std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert_eq!(blocks_for(Some(&cache), &t, BlockFormat::Bc1, TextureKind::Color).unwrap().1, Outcome::Stored);
        assert_eq!(blocks_for(None, &t, BlockFormat::Bc1, TextureKind::Color).unwrap().1, Outcome::Encoded);
    }

    #[test]
    fn astc_entries_round_trip_with_their_block_and_channel() {
        let dir = TestDir::new("texcache-astc");
        let cache = TextureCache::new(&dir.0.join("Cache"));
        let format = GpuFormat::Astc { block: AstcBlock::B6x6, channel: AstcChannel::UnormSrgb };
        let shapes = [(64, 64), (32, 32), (16, 16)];
        let levels: Vec<BlockLevel> = shapes
            .iter()
            .enumerate()
            .map(|(i, &(w, h))| BlockLevel {
                width: w,
                height: h,
                data: vec![i as u8; format.level_bytes(w, h) as usize],
            })
            .collect();
        let chain = BlockChain { format, levels };
        let source = ContentHash::of(b"source");
        let key = TextureCache::key_gpu(&source, format, TextureKind::Color, &shapes);
        cache.write_entry(&key, &chain).unwrap();
        assert_eq!(cache.read_entry(&key, format, &shapes), Some(chain.clone()));

        let other_channel = GpuFormat::Astc { block: AstcBlock::B6x6, channel: AstcChannel::Unorm };
        assert_ne!(TextureCache::key_gpu(&source, other_channel, TextureKind::Color, &shapes), key);
        let other_block = GpuFormat::Astc { block: AstcBlock::B5x5, channel: AstcChannel::UnormSrgb };
        assert_ne!(TextureCache::key_gpu(&source, other_block, TextureKind::Color, &shapes), key);
        assert_eq!(cache.read_entry(&key, other_channel, &shapes), None);

        for format in [
            GpuFormat::Bc(BlockFormat::Bc1),
            GpuFormat::Bc(BlockFormat::Bc7),
            GpuFormat::Astc { block: AstcBlock::B4x4, channel: AstcChannel::Unorm },
            GpuFormat::Astc { block: AstcBlock::B8x8, channel: AstcChannel::UnormSrgb },
        ] {
            assert_eq!(GpuFormat::from_code(format.code()), Some(format), "{format:?}");
        }
        assert_eq!(GpuFormat::from_code(0), None);
        assert_eq!(GpuFormat::from_code(6), None);
        assert_eq!(GpuFormat::from_code(0x100 | (9 << 4)), None);
    }

    #[test]
    fn astc_level_sizes_use_ceil_blocks() {
        let format = GpuFormat::Astc { block: AstcBlock::B6x6, channel: AstcChannel::Unorm };
        assert_eq!(format.block_dims(), (6, 6));
        assert_eq!(format.bytes_per_block(), 16);
        assert_eq!(format.level_bytes(6, 6), 16);
        assert_eq!(format.level_bytes(7, 5), 32);
        assert_eq!(format.level_bytes(12, 12), 64);
        assert_eq!(format.level_bytes(2048, 2048), 342 * 342 * 16);
        let bc = GpuFormat::Bc(BlockFormat::Bc1);
        assert_eq!(bc.level_bytes(8, 8), 32);
        assert_eq!(bc.block_dims(), (4, 4));
    }
}
