//! Prebake ASTC LDR textures for the tvOS GPU into `Stage/GameData/Cache/Textures`.
//!
//! The tvOS app has no ASTC encoder (plan M4); it reads the `index.tsv` and AVTC entries this step writes and never
//! decodes the large XPR/DDS sources on the TV. The Mac-side encoder is ARM's astcenc through `ctt-astcenc`.
//!
//! Coverage (plan M2): plane `.xpr`/`.dds` textures whose larger side is over 256 px or whose decoded RGBA mip chain
//! would be over 256 KiB. Cubes and volumes stay on the decoded path for now. Entries are keyed by the source's
//! blake3 (from `content.tsv` when it agrees), the ASTC block/channel, the texture kind and the encoder identity, so
//! an unchanged texture is skipped and a changed one is encoded again.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use ctt_astcenc::{Context as AstcContext, Flags, Preset, Profile, Swizzle, bindings, config_init};
use ssx_assets::content::prebaked::{self, Entry};
use ssx_assets::content::textures::{self, DiscTextures};
use ssx_content::hash::{ContentHash, ContentIndex};
use ssx_content::texture::cache::TextureCache;
use ssx_content::texture::mips;
use ssx_content::texture::{
    AstcBlock, AstcChannel, BlockChain, BlockLevel, GpuFormat, Shape, TextureKind, chain_bytes,
};
use ssx_formats::dds::{DdsFile, DdsFormat};
use ssx_formats::xenos::TextureFormat;
use ssx_formats::xpr::XprFile;

/// The default `--astc-max-side`: the prebaked chain keeps levels up to this side, so the runtime cap can later rise
/// from 512 to 1024 without re-staging.
pub const DEFAULT_ASTC_MAX_SIDE: u32 = 1024;
const MIN_SIDE: u32 = 256;
const MIN_CHAIN_BYTES: u64 = 256 << 10;

#[derive(Clone, Copy, Debug)]
struct Info {
    width: u32,
    height: u32,
    kind: TextureKind,
    /// UI/front-end DDS textures are alpha-sensitive (text and icons): prefer the crisp 4x4 block (plan M3/phase 4).
    ui: bool,
    shape: Shape,
}

#[derive(Default, Debug)]
struct Stats {
    candidate: usize,
    encoded: usize,
    unchanged: usize,
    small: usize,
    non_plane: usize,
    unaligned: usize,
    failed: usize,
    encoded_bytes: u64,
    encoded_levels: usize,
}

/// The prebake step: append `Cache/Textures/index.tsv` + entries under `game` (`Stage/GameData`) and print a summary.
pub fn prebake(game: &Path, max_side: u32, no_astc: bool) -> Result<()> {
    if no_astc {
        println!("astc: off (--no-astc)");
        return Ok(());
    }
    let max_side = max_side.clamp(64, 4096);
    let big = game.join("big");
    if !big.is_dir() {
        bail!("{} is missing: `tvos-bundler stage` writes GameData/big before prebaking textures", big.display());
    }
    let disc = DiscTextures::index(&big).with_context(|| format!("indexing textures under {}", big.display()))?;
    let index_text = std::fs::read_to_string(game.join(ssx_assets::folder::INDEX_FILE)).ok();
    let hashes: BTreeMap<String, ContentHash> = index_text
        .as_deref()
        .and_then(|t| ContentIndex::from_tsv(t).ok())
        .map(|i| i.entries.into_iter().map(|(p, (_, h))| (p, h)).collect())
        .unwrap_or_default();
    let out_dir = game.join(ssx_assets::content::store::TEXTURE_CACHE);
    let cache = TextureCache::new(&out_dir);
    let previous = std::fs::read_to_string(out_dir.join(prebaked::INDEX_FILE))
        .ok()
        .and_then(|t| prebaked::parse_index(&t))
        .unwrap_or_default();
    let blocks = env_blocks();
    let start = Instant::now();

    // The decoder reads the runtime cap; prebake decodes to `--astc-max-side` instead.
    let old_cap = ssx_content::texture::cap_side();
    let _restore = CapRestore(old_cap);
    ssx_content::texture::set_cap_side(Some(max_side));

    let mut entries = BTreeMap::new();
    let mut stats = Stats::default();
    for (id, path) in disc.files() {
        let Some(ext) = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase) else { continue };
        if ext != "xpr" && ext != "dds" {
            continue;
        }
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                stats.failed += 1;
                eprintln!("astc: {}: not read: {e}", path.display());
                continue;
            }
        };
        let name = path.to_string_lossy().into_owned();
        let info = match header_info(&ext, &bytes) {
            Ok(Some(info)) => info,
            Ok(None) => {
                stats.non_plane += 1;
                continue;
            }
            Err(e) => {
                stats.failed += 1;
                eprintln!("astc: {id}: header not read ({e:#}); kept decoded");
                continue;
            }
        };
        if !covered(&info) {
            stats.small += 1;
            continue;
        }
        stats.candidate += 1;
        let hash = content_rel(game, path)
            .and_then(|rel| hashes.get(&rel).copied())
            .unwrap_or_else(|| ContentHash::of(&bytes));
        let Some(block) = choose_block(info.kind, info.width, info.height, info.ui, &blocks) else {
            stats.unaligned += 1;
            continue;
        };
        let channel = channel_for(info.kind);
        let format = GpuFormat::Astc { block, channel };
        let texture = match ext.as_str() {
            "xpr" => texts_decode_xpr(&bytes, &name),
            _ => decode_dds_chain(&bytes, &name, max_side),
        };
        let texture = match texture {
            Ok(t) => t,
            Err(e) => {
                stats.failed += 1;
                eprintln!("astc: {id}: not decoded ({e:#}); kept decoded");
                continue;
            }
        };
        if texture.shape != info.shape {
            stats.failed += 1;
            eprintln!("astc: {id}: header shape {:?} but decoded {:?}; kept decoded", info.shape, texture.shape);
            continue;
        }
        let shapes = flat_shapes(&texture.levels, info.shape);
        let key = TextureCache::key_gpu(&hash, format, info.kind, &shapes);
        let entry = Entry { key, kind: info.kind, block, channel, shape: info.shape, shapes: shapes.clone() };
        if let Some(prev) = previous.get(id)
            && prev == &entry
            && cache.read_entry(&key, format, &shapes).is_some()
        {
            entries.insert(id.clone(), prev.clone());
            stats.unchanged += 1;
            continue;
        }
        if texture.levels.len() > 16 {
            stats.failed += 1;
            continue;
        }
        let encoded = encode_chain(&texture.levels, info.kind, format, info.shape);
        match encoded {
            Ok(chain) => {
                let bytes: u64 = chain.levels.iter().map(|l| l.data.len() as u64).sum();
                if let Err(e) = cache.write_entry(&key, &chain) {
                    stats.failed += 1;
                    eprintln!("astc: {id}: entry not written ({e}); kept decoded");
                    continue;
                }
                entries.insert(id.clone(), entry);
                stats.encoded += 1;
                stats.encoded_bytes += bytes;
                stats.encoded_levels += chain.levels.len();
                if stats.encoded.is_multiple_of(100) {
                    println!("astc: {} textures encoded ({:.1} MiB)", stats.encoded, mib(stats.encoded_bytes));
                }
            }
            Err(e) => {
                stats.failed += 1;
                eprintln!("astc: {id}: not ASTC-encoded ({e:#}); kept decoded");
            }
        }
    }
    prebaked::write_index(&out_dir, &entries)
        .with_context(|| format!("writing {}", out_dir.join(prebaked::INDEX_FILE).display()))?;
    println!(
        "astc: {} entries ({:.1} MiB; {} levels, {} encoded, {} unchanged; skipped: {} small, {} non-plane, {} unaligned, \
         {} failed) in {:.1} s; block overrides {:?}",
        entries.len(),
        mib(stats.encoded_bytes),
        stats.encoded_levels,
        stats.encoded,
        stats.unchanged,
        stats.small,
        stats.non_plane,
        stats.unaligned,
        stats.failed,
        start.elapsed().as_secs_f64(),
        blocks
    );
    if stats.candidate == 0 {
        println!("astc: no texture passed the {MIN_SIDE}-px / {MIN_CHAIN_BYTES}-byte threshold");
    }
    Ok(())
}

struct CapRestore(Option<u32>);

impl Drop for CapRestore {
    fn drop(&mut self) {
        ssx_content::texture::set_cap_side(self.0);
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / 1048576.0
}

fn content_rel(game: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(game).ok()?;
    Some(rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase())
}

fn texts_decode_xpr(bytes: &[u8], name: &str) -> Result<ssx_content::texture::Texture> {
    textures::decode_xpr(bytes, name)
}

fn decode_dds_chain(bytes: &[u8], name: &str, max_side: u32) -> Result<ssx_content::texture::Texture> {
    let mut texture = textures::decode_dds(bytes, name)?;
    let level0 = texture.levels.into_iter().next().with_context(|| format!("{name}: no level"))?;
    texture.levels = mips::build_chain_capped(level0, Some(max_side));
    Ok(texture)
}

fn header_info(ext: &str, bytes: &[u8]) -> Result<Option<Info>> {
    match ext {
        "xpr" => {
            let xpr = XprFile::parse(bytes).context("parsing XPR2")?;
            let Some(res) = xpr.resources.first() else { return Ok(None) };
            let f = &res.fetch;
            let shape = if f.linear_volume().is_some() {
                Shape::Volume
            } else {
                let Some(surface) = f.surface_2d() else { return Ok(None) };
                match surface.array_size {
                    1 => Shape::Plane,
                    6 => Shape::Cube,
                    _ => return Ok(None),
                }
            };
            let kind = match f.format {
                TextureFormat::Dxn => TextureKind::Normal,
                TextureFormat::Dxt1 | TextureFormat::Dxt23 | TextureFormat::Dxt45 => TextureKind::Color,
                _ => TextureKind::Data,
            };
            Ok(Some(Info { width: f.width, height: f.height, kind, ui: false, shape }))
        }
        "dds" => {
            let dds = DdsFile::parse(bytes).context("parsing DDS")?;
            let kind = match dds.format {
                DdsFormat::Dxt1 | DdsFormat::Dxt3 | DdsFormat::Dxt5 => TextureKind::Color,
            };
            Ok(Some(Info { width: dds.width, height: dds.height, kind, ui: true, shape: Shape::Plane }))
        }
        _ => Ok(None),
    }
}

/// The layer count a volume/cube chain flattens over.
fn layer_count(levels: &[ssx_content::texture::Level], shape: Shape) -> usize {
    match shape {
        Shape::Plane => 1,
        Shape::Cube => 6,
        Shape::Volume => levels.first().map_or(1, |l| l.images.len().max(1)),
    }
}

/// The flattened, face-major level shapes a prebaked entry stores: a plane's mips, a cube's faces with their mips, or
/// a volume's depth slices.
fn flat_shapes(levels: &[ssx_content::texture::Level], shape: Shape) -> Vec<(u32, u32)> {
    let layers = layer_count(levels, shape);
    (0..layers).flat_map(|_| levels.iter().map(|l| (l.width, l.height))).collect()
}

fn covered(info: &Info) -> bool {
    info.width.max(info.height) > MIN_SIDE || chain_bytes(info.width, info.height) > MIN_CHAIN_BYTES
}

fn channel_for(kind: TextureKind) -> AstcChannel {
    match kind {
        TextureKind::Color => AstcChannel::UnormSrgb,
        TextureKind::Normal | TextureKind::Data => AstcChannel::Unorm,
    }
}

fn env_block(name: &str) -> Option<AstcBlock> {
    let raw = std::env::var(name).ok()?;
    match AstcBlock::parse(&raw) {
        Some(b) => Some(b),
        None => {
            eprintln!("astc: {name} {raw:?}: expected 4x4, 5x5, 6x6 or 8x8; ignored");
            None
        }
    }
}

/// `SSX_ASTC_*_BLOCK` overrides for A/B on the device, in `[colour, normal, data]` order.
fn env_blocks() -> [Option<AstcBlock>; 3] {
    [env_block("SSX_ASTC_COLOR_BLOCK"), env_block("SSX_ASTC_NORMAL_BLOCK"), env_block("SSX_ASTC_DATA_BLOCK")]
}

fn desired_block(kind: TextureKind, ui: bool, blocks: &[Option<AstcBlock>; 3]) -> AstcBlock {
    let override_block = match kind {
        TextureKind::Color => blocks[0],
        TextureKind::Normal => blocks[1],
        TextureKind::Data => blocks[2],
    };
    override_block.unwrap_or(if ui {
        AstcBlock::B4x4
    } else {
        match kind {
            TextureKind::Color => AstcBlock::B6x6,
            TextureKind::Normal => AstcBlock::B5x5,
            TextureKind::Data => AstcBlock::B6x6,
        }
    })
}

/// Picks the ASTC block for a texture: the desired block when both base dimensions are multiples of it (wgpu requires
/// compressed base dimensions to be multiple of the block dimensions), else a smaller fallback that fits. `None`
/// leaves the texture on the decoded RGBA8 path.
fn choose_block(
    kind: TextureKind,
    width: u32,
    height: u32,
    ui: bool,
    blocks: &[Option<AstcBlock>; 3],
) -> Option<AstcBlock> {
    let fits = |b: AstcBlock| {
        let (bw, bh) = b.dims();
        width.is_multiple_of(bw) && height.is_multiple_of(bh)
    };
    let desired = desired_block(kind, ui, blocks);
    let candidates: Vec<AstcBlock> = match kind {
        TextureKind::Normal => vec![desired, AstcBlock::B4x4, AstcBlock::B8x8],
        TextureKind::Color | TextureKind::Data => vec![desired, AstcBlock::B8x8, AstcBlock::B4x4],
    };
    candidates.into_iter().find(|b| fits(*b))
}

fn encode_chain(
    levels: &[ssx_content::texture::Level],
    kind: TextureKind,
    format: GpuFormat,
    shape: Shape,
) -> Result<BlockChain> {
    let GpuFormat::Astc { block, channel } = format else {
        bail!("not an ASTC format");
    };
    let profile = match channel {
        AstcChannel::Unorm => Profile::Ldr,
        AstcChannel::UnormSrgb => Profile::LdrSrgb,
    };
    let (bw, bh) = block.dims();
    let config = config_init(profile, bw, bh, 1, Preset::Medium, Flags::USE_DECODE_UNORM8)?;
    let mut context = AstcContext::new(&config).map_err(|e| anyhow::anyhow!("{e}"))?;
    let layers = layer_count(levels, shape);
    let mut out_levels = Vec::with_capacity(levels.len() * layers);
    for face in 0..layers {
        for level in levels {
            let rgba = level.images.get(face).with_context(|| format!("a level without image {face}"))?;
            let (w, h) = (level.width, level.height);
            if rgba.len() as u64 != u64::from(w) * u64::from(h) * 4 {
                bail!("a {w}×{h} level of {} bytes", rgba.len());
            }
            let (pw, ph) = (w.div_ceil(bw) * bw, h.div_ceil(bh) * bh);
            let mut pixels = vec![0u8; (pw * ph * 4) as usize];
            if kind == TextureKind::Normal {
                for y in 0..ph {
                    let sy = y.min(h - 1);
                    for x in 0..pw {
                        let sx = x.min(w - 1);
                        let s = ((sy * w + sx) * 4) as usize;
                        let d = ((y * pw + x) * 4) as usize;
                        pixels[d] = rgba[s];
                        pixels[d + 1] = rgba[s + 1];
                        pixels[d + 2] = 0;
                        pixels[d + 3] = 255;
                    }
                }
            } else {
                for y in 0..ph {
                    let sy = y.min(h - 1);
                    let src = (sy * w * 4) as usize;
                    let dst = (y * pw * 4) as usize;
                    let row = (w * 4) as usize;
                    pixels[dst..dst + row].copy_from_slice(&rgba[src..src + row]);
                    let last = pixels[dst + row - 4..dst + row].to_vec();
                    for x in w..pw {
                        let d = dst + (x * 4) as usize;
                        pixels[d..d + 4].copy_from_slice(&last);
                    }
                }
            }
            let mut planes: [*mut std::ffi::c_void; 1] = [pixels.as_mut_ptr().cast()];
            let mut image = bindings::astcenc_image {
                dim_x: pw,
                dim_y: ph,
                dim_z: 1,
                data_type: bindings::astcenc_type_ASTCENC_TYPE_U8,
                data: planes.as_mut_ptr(),
            };
            let blocks = (pw.div_ceil(bw) * ph.div_ceil(bh)) as usize;
            let mut data = vec![0u8; blocks * 16];
            context.compress(&mut image, Swizzle::IDENTITY, &mut data).map_err(|e| anyhow::anyhow!("{e}"))?;
            context.compress_reset().map_err(|e| anyhow::anyhow!("{e}"))?;
            out_levels.push(BlockLevel { width: w, height: h, data });
        }
    }
    Ok(BlockChain { format, levels: out_levels })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_is_the_threshold_or_a_large_decoded_chain() {
        let info = |width, height, kind, ui| Info { width, height, kind, ui, shape: Shape::Plane };
        assert!(!covered(&info(84, 48, TextureKind::Color, false)));
        assert!(covered(&info(257, 48, TextureKind::Color, false)));
        assert!(covered(&info(256, 256, TextureKind::Color, true)), "chain over 256 KiB");
        assert!(!covered(&info(128, 128, TextureKind::Normal, false)));
    }

    #[test]
    fn a_block_that_divides_the_dimensions_is_chosen() {
        let blocks = [None, None, None];
        assert_eq!(choose_block(TextureKind::Color, 12, 12, false, &blocks), Some(AstcBlock::B6x6));
        assert_eq!(choose_block(TextureKind::Color, 512, 512, false, &blocks), Some(AstcBlock::B8x8));
        assert_eq!(choose_block(TextureKind::Normal, 10, 10, false, &blocks), Some(AstcBlock::B5x5));
        assert_eq!(choose_block(TextureKind::Normal, 512, 512, false, &blocks), Some(AstcBlock::B4x4));
        assert_eq!(choose_block(TextureKind::Color, 320, 212, false, &blocks), Some(AstcBlock::B4x4));
        assert_eq!(choose_block(TextureKind::Color, 100, 100, false, &blocks), Some(AstcBlock::B4x4));
        assert_eq!(choose_block(TextureKind::Color, 500, 300, false, &blocks), Some(AstcBlock::B4x4));
        assert_eq!(choose_block(TextureKind::Color, 42, 43, false, &blocks), None);
        let forced = [Some(AstcBlock::B4x4), None, None];
        assert_eq!(choose_block(TextureKind::Color, 512, 512, false, &forced), Some(AstcBlock::B4x4));
        assert_eq!(choose_block(TextureKind::Color, 512, 512, true, &blocks), Some(AstcBlock::B4x4));
    }

    #[test]
    fn a_small_texture_encodes_a_valid_astc_chain() {
        let rgba: Vec<u8> = (0..48u32 * 48).flat_map(|i| [(i % 48 * 5) as u8, (i / 48 * 5) as u8, 90, 255]).collect();
        let levels = mips::build_chain(ssx_content::texture::Level { width: 48, height: 48, images: vec![rgba] });
        let format = GpuFormat::Astc { block: AstcBlock::B6x6, channel: AstcChannel::UnormSrgb };
        let chain = encode_chain(&levels, TextureKind::Color, format, Shape::Plane).unwrap();
        assert_eq!(chain.format, format);
        assert_eq!(chain.levels.len(), levels.len());
        for (level, out) in levels.iter().zip(&chain.levels) {
            assert_eq!(
                out.data.len() as u64,
                format.level_bytes(level.width, level.height),
                "{}x{}",
                level.width,
                level.height
            );
        }
        // A 1x1 mip is padded to one 6x6 block.
        assert_eq!(chain.levels.last().unwrap().data.len(), 16);
    }

    #[test]
    fn a_cube_encodes_face_major_levels() {
        let rgba: Vec<u8> = (0..48u32 * 48).flat_map(|i| [(i % 48 * 5) as u8, (i / 48 * 5) as u8, 90, 255]).collect();
        let level = ssx_content::texture::Level { width: 48, height: 48, images: vec![rgba; 6] };
        let levels = mips::build_chain(level);
        let format = GpuFormat::Astc { block: AstcBlock::B6x6, channel: AstcChannel::UnormSrgb };
        let chain = encode_chain(&levels, TextureKind::Color, format, Shape::Cube).unwrap();
        assert_eq!(chain.levels.len(), levels.len() * 6);
        assert_eq!(
            flat_shapes(&levels, Shape::Cube),
            chain.levels.iter().map(|l| (l.width, l.height)).collect::<Vec<_>>()
        );
    }
}
