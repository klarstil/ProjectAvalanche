use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use anyhow::{Context, Result, bail, ensure};
use bevy::asset::RenderAssetUsages;
use bevy::image::{Image, ImageSampler};
use bevy::log::warn;
use bevy::render::render_resource::{
    Extent3d, TextureDimension, TextureFormat, TextureViewDescriptor, TextureViewDimension,
};
use ssx_assets::content::GameContent;
use ssx_assets::texture;
use ssx_content::texture::{BlockChain, BlockFormat, CompressedTarget, GpuFormat, Want};
use ssx_content::{ContentId, Layer};

use crate::render::reload::Recipe;

pub struct MipChain {
    pub levels: Vec<texture::Image>,
    pub blocks: Option<BlockChain>,
    pub origin: Option<(ContentId, Layer)>,
}

impl MipChain {
    pub fn from_levels(levels: Vec<texture::Image>) -> Self {
        Self { levels, blocks: None, origin: None }
    }

    pub fn is_mod(&self) -> bool {
        self.origin.as_ref().is_some_and(|(_, l)| *l > Layer::Port)
    }

    /// The base dimensions, from the decoded levels or (ASTC blocks-only) from the compressed levels.
    pub fn dims(&self) -> Option<(u32, u32)> {
        self.levels
            .first()
            .map(|l| (l.width, l.height))
            .or_else(|| self.blocks.as_ref().and_then(|b| b.levels.first()).map(|l| (l.width, l.height)))
    }

    /// The level shapes, from the decoded levels or from the compressed levels when only blocks are held.
    pub fn shapes(&self) -> Vec<(u32, u32)> {
        if !self.levels.is_empty() {
            return self.levels.iter().map(|l| (l.width, l.height)).collect();
        }
        self.blocks.as_ref().map_or_else(Vec::new, |b| b.levels.iter().map(|l| (l.width, l.height)).collect())
    }
}

pub static BLOCK_BYTES: AtomicU64 = AtomicU64::new(0);
pub static DECODED_BYTES: AtomicU64 = AtomicU64::new(0);

// PORT(choice): the decode workers are bounded by an estimated in-flight byte budget as well as the CPUs: each job's
// estimate is twice its RGBA level-0 size at the active cap (the RGBA chain and the source buffer together), so a
// memory warning's tighter budget leaves one or two workers instead of one per texture.
const DECODE_BUDGET_NORMAL: usize = 256 << 20;
const DECODE_BUDGET_TIGHT: usize = 4 << 20;
static DECODE_TIGHT: AtomicBool = AtomicBool::new(false);

/// A memory warning arrived: bound the in-flight decode work more tightly (set from the lock-free warning hook).
pub(crate) fn tighten() {
    DECODE_TIGHT.store(true, Ordering::Release);
}

fn decode_threads(jobs: usize, cap: Option<u32>, tight: bool) -> usize {
    if jobs == 0 {
        return 0;
    }
    let budget = if tight { DECODE_BUDGET_TIGHT } else { DECODE_BUDGET_NORMAL };
    let side = cap.unwrap_or(1024).clamp(1, 2048) as usize;
    let per_job = (side * side * 4 * 2).max(1);
    let by_budget = (budget / per_job).max(1);
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    jobs.min(by_budget).min(cpus).max(1)
}

/// The compressed GPU texture target chosen for this process (M6: BC, ASTC LDR or the RGBA8 fallback).
static TARGET: OnceLock<CompressedTarget> = OnceLock::new();

fn env_target() -> Option<CompressedTarget> {
    match std::env::var("SSX_TEXTURE_FORMAT").ok()?.trim().to_ascii_lowercase().as_str() {
        "bc" => Some(CompressedTarget::Bc),
        "astc" => Some(CompressedTarget::Astc),
        "rgba" | "rgba8" | "none" | "off" => Some(CompressedTarget::None),
        _ => None,
    }
}

fn compressed_env_disabled() -> bool {
    std::env::var("SSX_BC_TEXTURES")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0" | "false" | "fallback"))
}

/// What the process asked for before the adapter is known: the explicit `SSX_TEXTURE_FORMAT`, else the platform's
/// default (ASTC on tvOS, BC on desktop), else RGBA when `SSX_BC_TEXTURES` disables compressed uploads.
pub(crate) fn requested_target() -> CompressedTarget {
    if let Some(t) = env_target() {
        return t;
    }
    if compressed_env_disabled() {
        return CompressedTarget::None;
    }
    if cfg!(target_os = "tvos") { CompressedTarget::Astc } else { CompressedTarget::Bc }
}

/// The compression target in force (the adapter's supported one once [`init_block_textures`] ran).
pub(crate) fn compression_target() -> CompressedTarget {
    TARGET.get().copied().unwrap_or_else(requested_target)
}

fn select_target(formats: bevy::image::CompressedImageFormats) -> CompressedTarget {
    use bevy::image::CompressedImageFormats as F;
    let bc = formats.contains(F::BC);
    let astc = formats.contains(F::ASTC_LDR);
    if let Some(t) = env_target() {
        let ok = match t {
            CompressedTarget::None => true,
            CompressedTarget::Bc => bc,
            CompressedTarget::Astc => astc,
        };
        if !ok {
            bevy::log::warn!(
                "textures: SSX_TEXTURE_FORMAT asks for {} but the adapter reports no support; using RGBA8",
                target_name(t)
            );
            return CompressedTarget::None;
        }
        return t;
    }
    if compressed_env_disabled() {
        return CompressedTarget::None;
    }
    // Project Avalanche patch (PR-5): tvOS honours the prebaked ASTC_LDR cache by default even when the adapter also
    // reports BC; `SSX_TEXTURE_FORMAT=bc` (above) stays the escape hatch.
    if cfg!(target_os = "tvos") && astc {
        return CompressedTarget::Astc;
    }
    if bc {
        CompressedTarget::Bc
    } else if astc {
        CompressedTarget::Astc
    } else {
        CompressedTarget::None
    }
}

fn target_name(t: CompressedTarget) -> &'static str {
    match t {
        CompressedTarget::Bc => "BC",
        CompressedTarget::Astc => "ASTC",
        CompressedTarget::None => "RGBA8",
    }
}

fn kept_blocks(blocks: Option<BlockChain>, target: CompressedTarget) -> Option<BlockChain> {
    let matches = blocks.as_ref().is_some_and(|b| match target {
        CompressedTarget::Bc => matches!(b.format, GpuFormat::Bc(_)),
        CompressedTarget::Astc => matches!(b.format, GpuFormat::Astc { .. }),
        CompressedTarget::None => false,
    });
    matches.then_some(blocks).flatten()
}

fn compression_flags(formats: bevy::image::CompressedImageFormats) -> String {
    use bevy::image::CompressedImageFormats as F;
    let parts: Vec<&str> = [(F::ASTC_LDR, "ASTC_LDR"), (F::ASTC_HDR, "ASTC_HDR"), (F::BC, "BC"), (F::ETC2, "ETC2")]
        .into_iter()
        .filter(|(flag, _)| formats.contains(*flag))
        .map(|(_, name)| name)
        .collect();
    if parts.is_empty() { "none".into() } else { parts.join(" ") }
}

pub fn init_block_textures(app: &mut bevy::app::App) {
    let formats = app
        .world()
        .get_resource::<bevy::image::CompressedImageFormatSupport>()
        .map_or(bevy::image::CompressedImageFormats::NONE, |s| s.0);
    let requested = requested_target();
    let selected = select_target(formats);
    let target = *TARGET.get_or_init(|| selected);
    // Globe assets load before the render device exists, with `requested_target`; if the adapter chose another target
    // they are rebuilt lazily from `assets_source` on the next globe frame.
    if target != requested {
        crate::ui::globe::release_loaded_assets(app.world_mut());
    }
    if target == CompressedTarget::None {
        use bevy::ecs::schedule::IntoScheduleConfigs;
        app.add_systems(bevy::app::PostUpdate, decode_blocks.after(bevy::asset::AssetEventSystems));
    }
    let cap = ssx_content::texture::cap_side();
    let block = match target {
        CompressedTarget::Bc => "BC (the disc's blocks on the GPU)",
        CompressedTarget::Astc => "ASTC LDR (prebaked cache)",
        CompressedTarget::None => "RGBA8 (decoded)",
    };
    if std::env::var("SSX_BC_TEXTURES").is_ok_and(|v| v == "fallback") {
        bevy::log::info!("textures: SSX_BC_TEXTURES=fallback: compressed textures decoded on the CPU");
    }
    bevy::log::info!(
        "textures: {} [{}]; target {block}; cap {}",
        crate::shell::level::MEMORY_BUILD,
        compression_flags(formats),
        cap.map_or_else(|| "off".into(), |side| format!("{side} px"))
    );
}

fn decode_blocks(
    mut events: bevy::ecs::message::MessageReader<bevy::asset::AssetEvent<Image>>,
    mut images: bevy::ecs::system::ResMut<bevy::asset::Assets<Image>>,
) {
    for event in events.read() {
        let bevy::asset::AssetEvent::Added { id } = event else { continue };
        let Some(mut image) = images.get_mut(*id) else { continue };
        if let Err(e) = image_to_rgba8(&mut image) {
            warn!("texture {id:?}: block image not decoded ({e:#})");
        }
    }
}

fn image_to_rgba8(image: &mut Image) -> Result<()> {
    let desc = &image.texture_descriptor;
    let (blocks, format) = match desc.format {
        TextureFormat::Bc1RgbaUnorm => (BlockFormat::Bc1, TextureFormat::Rgba8Unorm),
        TextureFormat::Bc2RgbaUnorm => (BlockFormat::Bc2, TextureFormat::Rgba8Unorm),
        TextureFormat::Bc3RgbaUnorm => (BlockFormat::Bc3, TextureFormat::Rgba8Unorm),
        TextureFormat::Bc4RUnorm => (BlockFormat::Bc4, TextureFormat::Rgba8Unorm),
        TextureFormat::Bc5RgUnorm => (BlockFormat::Bc5, TextureFormat::Rgba8Unorm),
        TextureFormat::Bc7RgbaUnorm => (BlockFormat::Bc7, TextureFormat::Rgba8Unorm),
        TextureFormat::Bc1RgbaUnormSrgb => (BlockFormat::Bc1, TextureFormat::Rgba8UnormSrgb),
        TextureFormat::Bc2RgbaUnormSrgb => (BlockFormat::Bc2, TextureFormat::Rgba8UnormSrgb),
        TextureFormat::Bc3RgbaUnormSrgb => (BlockFormat::Bc3, TextureFormat::Rgba8UnormSrgb),
        _ => return Ok(()),
    };
    let (w, h, layers, mips) =
        (desc.size.width, desc.size.height, desc.size.depth_or_array_layers, desc.mip_level_count);
    let data = image.data.take().context("no data")?;
    let mut out = Vec::new();
    let mut at = 0;
    for _ in 0..layers {
        for m in 0..mips {
            let (lw, lh) = ((w >> m).max(1), (h >> m).max(1));
            let n = blocks.level_bytes(lw, lh) as usize;
            let level = data.get(at..at + n).context("block data shorter than its levels")?;
            at += n;
            out.extend(ssx_content::texture::bc::decode_level(blocks, level, lw, lh).map_err(anyhow::Error::msg)?);
        }
    }
    image.data = Some(out);
    image.texture_descriptor.format = format;
    Ok(())
}

fn count_bytes(format: TextureFormat, bytes: usize) {
    let counter = if format.is_compressed() { &BLOCK_BYTES } else { &DECODED_BYTES };
    counter.fetch_add(bytes as u64, Ordering::Relaxed);
}

// TODO(guess): the host GPU's block decode stands in for Xenos' texture unit (the disc's DXT1 / DXT2-3 / DXT4-5 / DXN blocks are BC1 / BC2 / BC3 / BC5 byte for byte; palette rounding at most one code value apart, `bc_check`: on the development machine's GPU 75–85 % of the disc's channel values equal the CPU decoder's, the rest one code value off); settle: a console capture of decoded DXT texels.
pub(crate) fn block_format(format: BlockFormat, texels: Texels) -> Option<TextureFormat> {
    match (texels, format) {
        (Texels::Linear, BlockFormat::Bc1) => Some(TextureFormat::Bc1RgbaUnorm),
        (Texels::Linear, BlockFormat::Bc2) => Some(TextureFormat::Bc2RgbaUnorm),
        (Texels::Linear, BlockFormat::Bc3) => Some(TextureFormat::Bc3RgbaUnorm),
        (Texels::Linear, BlockFormat::Bc4) => Some(TextureFormat::Bc4RUnorm),
        (Texels::Linear | Texels::NormalXy, BlockFormat::Bc5) => Some(TextureFormat::Bc5RgUnorm),
        (Texels::Linear, BlockFormat::Bc7) => Some(TextureFormat::Bc7RgbaUnorm),
        (Texels::ColourSrgb, BlockFormat::Bc1) => Some(TextureFormat::Bc1RgbaUnormSrgb),
        (Texels::ColourSrgb, BlockFormat::Bc2) => Some(TextureFormat::Bc2RgbaUnormSrgb),
        (Texels::ColourSrgb, BlockFormat::Bc3) => Some(TextureFormat::Bc3RgbaUnormSrgb),
        _ => None,
    }
}

pub(crate) fn gpu_format(format: GpuFormat, texels: Texels) -> Option<TextureFormat> {
    use bevy::render::render_resource::{AstcBlock, AstcChannel};
    match format {
        GpuFormat::Bc(f) => block_format(f, texels),
        GpuFormat::Astc { block, channel } => {
            let block = match block {
                ssx_content::texture::AstcBlock::B4x4 => AstcBlock::B4x4,
                ssx_content::texture::AstcBlock::B5x5 => AstcBlock::B5x5,
                ssx_content::texture::AstcBlock::B6x6 => AstcBlock::B6x6,
                ssx_content::texture::AstcBlock::B8x8 => AstcBlock::B8x8,
            };
            let channel = match channel {
                ssx_content::texture::AstcChannel::Unorm => AstcChannel::Unorm,
                ssx_content::texture::AstcChannel::UnormSrgb => AstcChannel::UnormSrgb,
            };
            Some(TextureFormat::Astc { block, channel })
        }
    }
}

fn block_upload(chains: &[(&MipChain, usize)], mips: usize, texels: Texels) -> Option<(TextureFormat, Vec<u8>)> {
    let first = chains.first()?.0.blocks.as_ref()?;
    let format = gpu_format(first.format, texels)?;
    let (bw, bh) = first.format.block_dims();
    let mut data = Vec::new();
    for &(chain, skip) in chains {
        let b = chain.blocks.as_ref()?;
        if b.format != first.format || b.levels.len() < skip + mips {
            return None;
        }
        let base = &b.levels[skip];
        if base.width % bw != 0 || base.height % bh != 0 {
            return None;
        }
        for (k, level) in b.levels[skip..skip + mips].iter().enumerate() {
            if let Some(rgba) = chain.levels.get(skip + k)
                && (level.width, level.height) != (rgba.width, rgba.height)
            {
                return None;
            }
            data.extend_from_slice(&level.data);
        }
    }
    Some((format, data))
}

pub fn load_chain(big_root: &Path, id: &ContentId, want: &Want) -> Result<MipChain> {
    load_chain_target(big_root, id, want, compression_target())
}

fn load_chain_target(big_root: &Path, id: &ContentId, want: &Want, target: CompressedTarget) -> Result<MipChain> {
    let found = GameContent::of(big_root).texture_for_gpu(id, want, target)?;
    let t = found.texture;
    let levels: Vec<texture::Image> = t
        .levels
        .into_iter()
        .filter_map(|l| {
            let (width, height) = (l.width, l.height);
            l.images.into_iter().next().map(|rgba| texture::Image { width, height, rgba })
        })
        .collect();
    let blocks = kept_blocks(t.blocks, target);
    ensure!(!levels.is_empty() || blocks.is_some(), "{id}: no levels");
    Ok(MipChain { levels, blocks, origin: Some((id.clone(), found.layer)) })
}

/// Loads the RGBA chain from the source (no prebaked compressed-only entry), for layers that must mix with CPU-made
/// layers or other formats in one texture array.
pub fn load_chain_decoded(big_root: &Path, id: &ContentId, want: &Want) -> Result<MipChain> {
    load_chain_target(big_root, id, want, CompressedTarget::None)
}

pub fn model_image_chain(
    big_root: &Path,
    model: &ContentId,
    image: usize,
    kind: ssx_content::texture::TextureKind,
    want: &Want,
) -> Result<MipChain> {
    let target = compression_target();
    let found = GameContent::of(big_root).model_image_for_gpu(model, image, kind, want, target)?;
    let t = found.texture;
    let levels: Vec<texture::Image> = t
        .levels
        .into_iter()
        .filter_map(|l| {
            let (width, height) = (l.width, l.height);
            l.images.into_iter().next().map(|rgba| texture::Image { width, height, rgba })
        })
        .collect();
    let blocks = kept_blocks(t.blocks, target);
    ensure!(!levels.is_empty() || blocks.is_some(), "{model} image {image}: no levels");
    Ok(MipChain { levels, blocks, origin: Some((model.clone(), found.layer)) })
}

pub fn rgba_chain(big_root: &Path, id: &ContentId, want: &Want) -> Result<MipChain> {
    let found = GameContent::of(big_root).texture(id, want)?;
    let t = found.texture;
    let levels: Vec<texture::Image> = t
        .levels
        .into_iter()
        .filter_map(|l| {
            let (width, height) = (l.width, l.height);
            l.images.into_iter().next().map(|rgba| texture::Image { width, height, rgba })
        })
        .collect();
    ensure!(!levels.is_empty(), "{id}: no levels");
    Ok(MipChain {
        levels,
        blocks: kept_blocks(t.blocks, compression_target()),
        origin: Some((id.clone(), found.layer)),
    })
}

pub fn decode_all(
    big_root: &Path,
    items: impl IntoIterator<Item = (ContentId, Want)>,
) -> Result<HashMap<(ContentId, Want), MipChain>> {
    decode_all_target(big_root, items, compression_target())
}

/// Like [`decode_all`], with the compression target fixed: [`CompressedTarget::None`] loads decoded RGBA chains for
/// layers that have to mix with CPU-made layers in an array.
pub fn decode_all_decoded(
    big_root: &Path,
    items: impl IntoIterator<Item = (ContentId, Want)>,
) -> Result<HashMap<(ContentId, Want), MipChain>> {
    decode_all_target(big_root, items, CompressedTarget::None)
}

fn decode_all_target(
    big_root: &Path,
    items: impl IntoIterator<Item = (ContentId, Want)>,
    target: CompressedTarget,
) -> Result<HashMap<(ContentId, Want), MipChain>> {
    let mut unique: Vec<(ContentId, Want)> = items.into_iter().collect();
    unique.sort();
    unique.dedup();
    let workers = decode_threads(unique.len(), ssx_content::texture::cap_side(), DECODE_TIGHT.load(Ordering::Acquire));
    if workers == 0 {
        return Ok(HashMap::new());
    }
    let next = AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<Result<MipChain>>>> =
        (0..unique.len()).map(|_| Default::default()).collect();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= unique.len() {
                        break;
                    }
                    let (id, want) = &unique[i];
                    let chain = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        load_chain_target(big_root, id, want, target)
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("decoder thread panicked on {id}")));
                    *slots[i].lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(chain);
                }
            });
        }
    });
    unique
        .into_iter()
        .zip(slots)
        .map(|(item, slot)| {
            let chain = slot.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok((item, chain.expect("every decode job runs before the scope returns")?))
        })
        .collect()
}

pub fn fit_layers(big_root: &Path, layers: &[&MipChain], want: &Want) -> Vec<Option<MipChain>> {
    use ssx_content::texture::stack::{Size, fit_stack, stack_of};
    let sizes = |c: &MipChain| -> Vec<Size> { c.shapes().into_iter().collect() };
    let others: Vec<Vec<Size>> = layers.iter().filter(|c| !c.is_mod()).map(|c| sizes(c)).collect();
    let stack = stack_of(&others.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let content = GameContent::of(big_root);
    layers
        .iter()
        .map(|chain| {
            let stack = stack.as_ref()?;
            if !chain.is_mod() {
                return None;
            }
            let why = fit_stack(&sizes(chain), stack).err()?;
            let (id, _) = chain.origin.clone()?;
            match content.base_texture(&id, want) {
                Ok(found) => {
                    warn!("content: {id} from a mod is {why}: the disc's is used");
                    let levels = found
                        .texture
                        .levels
                        .into_iter()
                        .filter_map(|l| {
                            let (width, height) = (l.width, l.height);
                            l.images.into_iter().next().map(|rgba| texture::Image { width, height, rgba })
                        })
                        .collect();
                    Some(MipChain {
                        levels,
                        blocks: kept_blocks(found.texture.blocks, compression_target()),
                        origin: Some((id, Layer::Base)),
                    })
                }
                Err(e) => {
                    warn!("content: {id}: the disc's texture for its array: {e}");
                    None
                }
            }
        })
        .collect()
}

pub fn plane_recipe(big_root: &Path, id: &ContentId, want: Want, texels: Texels, sampler: ImageSampler) -> Recipe {
    let (root, one) = (big_root.to_path_buf(), id.clone());
    Recipe::new(vec![id.clone()], move || Ok(texture_2d(&load_chain(&root, &one, &want)?, texels, sampler.clone())))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Origin {
    Registry,
    Package(String, ssx_content::Layer),
    Base,
}

pub fn origin_chain(big_root: &Path, id: &ContentId, origin: &Origin, want: &Want) -> Result<MipChain> {
    let content = GameContent::of(big_root);
    let target = compression_target();
    let found = match origin {
        Origin::Registry => return load_chain(big_root, id, want),
        Origin::Package(source, layer) => content.texture_for_gpu_from(id, source, *layer, want, target)?,
        Origin::Base => content.base_texture(id, want)?,
    };
    let t = found.texture;
    let levels: Vec<texture::Image> = t
        .levels
        .into_iter()
        .filter_map(|l| {
            let (width, height) = (l.width, l.height);
            l.images.into_iter().next().map(|rgba| texture::Image { width, height, rgba })
        })
        .collect();
    let blocks = kept_blocks(t.blocks, target);
    ensure!(!levels.is_empty() || blocks.is_some(), "{id}: no levels");
    Ok(MipChain { levels, blocks, origin: Some((id.clone(), found.layer)) })
}

pub fn source_recipe(
    big_root: &Path,
    src: &ssx_content::material::TextureRef,
    origin: &Origin,
    want: Want,
    texels: Texels,
    sampler: ImageSampler,
) -> Option<Recipe> {
    use ssx_content::material::TextureRef;
    match src {
        TextureRef::Id(id) if *origin == Origin::Registry => Some(plane_recipe(big_root, id, want, texels, sampler)),
        TextureRef::Id(id) => {
            let (root, one, origin) = (big_root.to_path_buf(), id.clone(), origin.clone());
            Some(Recipe::new(vec![id.clone()], move || {
                Ok(texture_2d(&origin_chain(&root, &one, &origin, &want)?, texels, sampler.clone()))
            }))
        }
        TextureRef::ModelImage { model, image, kind } => {
            let (root, model, image, kind) = (big_root.to_path_buf(), model.clone(), *image, *kind);
            let ids = vec![model.clone()];
            Some(Recipe::new(ids, move || {
                Ok(texture_2d(&model_image_chain(&root, &model, image, kind, &want)?, texels, sampler.clone()))
            }))
        }
        TextureRef::Path(_) => None,
    }
}

pub fn source_chain(
    big_root: &Path,
    src: &ssx_content::material::TextureRef,
    origin: &Origin,
    want: &Want,
) -> Result<MipChain> {
    use ssx_content::material::TextureRef;
    match src {
        TextureRef::Id(id) => origin_chain(big_root, id, origin, want),
        TextureRef::ModelImage { model, image, kind } => model_image_chain(big_root, model, *image, *kind, want),
        TextureRef::Path(p) => anyhow::bail!("{p:?} is not a texture id"),
    }
}

pub fn array_recipe(big_root: &Path, ids: &[ContentId], want: Want, texels: Texels, sampler: ImageSampler) -> Recipe {
    let (root, all) = (big_root.to_path_buf(), ids.to_vec());
    Recipe::new(ids.to_vec(), move || {
        let mut chains = all.iter().map(|id| load_chain(&root, id, &want)).collect::<Result<Vec<_>>>()?;
        // A compressed-only (prebaked ASTC) chain cannot fall back to RGBA; if the layers do not share one compressed
        // format, reload all of them decoded so the array has ones format.
        if chains.iter().any(|c| c.blocks.is_some() && c.levels.is_empty()) && !blocks_compatible(&chains) {
            chains = all.iter().map(|id| load_chain_decoded(&root, id, &want)).collect::<Result<Vec<_>>>()?;
        }
        let layers: Vec<&MipChain> = chains.iter().collect();
        let fitted = fit_layers(&root, &layers, &want);
        let layers: Vec<&MipChain> = layers.iter().zip(&fitted).map(|(c, f)| f.as_ref().unwrap_or(c)).collect();
        array_texture(&layers, texels, sampler.clone())
    })
}

fn blocks_compatible(chains: &[MipChain]) -> bool {
    let Some(first) = chains.first().and_then(|c| c.blocks.as_ref()) else {
        return chains.iter().all(|c| c.blocks.is_none());
    };
    chains.iter().all(|c| c.blocks.as_ref().is_some_and(|b| b.format == first.format))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Texels {
    #[allow(dead_code)]
    ColourSrgb,
    NormalXy,
    Linear,
}

impl Texels {
    pub(crate) fn format(self) -> TextureFormat {
        match self {
            Texels::ColourSrgb => TextureFormat::Rgba8UnormSrgb,
            Texels::NormalXy => TextureFormat::Rg8Unorm,
            Texels::Linear => TextureFormat::Rgba8Unorm,
        }
    }

    fn extend(self, data: &mut Vec<u8>, level: &texture::Image) {
        match self {
            Texels::ColourSrgb | Texels::Linear => data.extend_from_slice(&level.rgba),
            Texels::NormalXy => data.extend(level.rgba.as_chunks::<4>().0.iter().flat_map(|t| [t[0], t[1]])),
        }
    }
}

pub fn texture_2d(chain: &MipChain, texels: Texels, sampler: ImageSampler) -> Image {
    let (width, height) = chain.dims().unwrap_or((1, 1));
    let shapes = chain.shapes();
    let mips = shapes
        .iter()
        .enumerate()
        .take_while(|(i, shape)| shape.0 == (width >> i).max(1) && shape.1 == (height >> i).max(1))
        .count()
        .max(1);
    let (format, data) = block_upload(&[(chain, 0)], mips, texels).unwrap_or_else(|| {
        let mut data = Vec::new();
        for level in &chain.levels[..mips.min(chain.levels.len())] {
            texels.extend(&mut data, level);
        }
        (texels.format(), data)
    });
    count_bytes(format, data.len());
    let size = Extent3d { width, height, depth_or_array_layers: 1 };
    let mut image = Image::new_uninit(size, TextureDimension::D2, format, RenderAssetUsages::RENDER_WORLD);
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = mips as u32;
    image.sampler = sampler;
    image
}

pub fn array_texture(layers: &[&MipChain], texels: Texels, sampler: ImageSampler) -> Result<Image> {
    let first = layers.first().context("no texture layers")?;
    let shapes: Vec<Vec<(u32, u32)>> = layers.iter().map(|c| c.shapes()).collect();
    let base = shapes.iter().filter_map(|s| s.first().map(|&(w, _)| w)).min().unwrap_or(0);
    if shapes.iter().any(|s| s.first().map(|&(w, _)| w) != Some(base)) {
        warn!("texture array layers of different sizes: larger ones lose their top mips");
    }
    let mut trimmed_shapes = Vec::with_capacity(layers.len());
    let mut skips = Vec::with_capacity(layers.len());
    for (chain, shape) in layers.iter().zip(&shapes) {
        let skip = shape.iter().position(|&(w, _)| w == base).with_context(|| {
            format!(
                "cannot stack: no {base}-wide level in a chain starting at {}",
                shape.first().map_or(0, |&(w, _)| w)
            )
        })?;
        trimmed_shapes.push(shape[skip..].to_vec());
        skips.push((*chain, skip));
    }
    let mips = trimmed_shapes.iter().map(Vec::len).min().unwrap_or(0);
    let expected = trimmed_shapes[0][..mips].to_vec();
    if trimmed_shapes.iter().any(|s| s[..mips] != expected[..]) {
        bail!(
            "texture layers differ in shape (first layer {}x{})",
            first.dims().map_or(0, |(w, _)| w),
            first.dims().map_or(0, |(_, h)| h)
        );
    }

    let (format, data) = match block_upload(&skips, mips, texels) {
        Some(pair) => pair,
        None => {
            let mut data = Vec::new();
            for &(chain, skip) in &skips {
                let levels = chain.levels.get(skip..skip + mips).with_context(|| {
                    format!(
                        "texture array layer has no decoded levels for {mips} mips at {skip} (mixed compressed and \
                         decoded layers)"
                    )
                })?;
                for level in levels {
                    texels.extend(&mut data, level);
                }
            }
            (texels.format(), data)
        }
    };
    count_bytes(format, data.len());
    let size = Extent3d { width: expected[0].0, height: expected[0].1, depth_or_array_layers: layers.len() as u32 };
    let mut image = Image::new_uninit(size, TextureDimension::D2, format, RenderAssetUsages::RENDER_WORLD);
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = mips as u32;
    image.texture_view_descriptor =
        Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..Default::default() });
    image.sampler = sampler;
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_images_decode_like_the_cpu_path() {
        let block = |k: u8| [0x1F ^ k, 0xF8, 0xE0 | k, 0x07, 0x1B, 0xE4, 0x4E ^ k, 0xB1];
        let shapes = [(8u32, 8u32, 4usize), (4, 4, 1), (2, 2, 1), (1, 1, 1)];
        let levels: Vec<texture::BlockLevel> = shapes
            .iter()
            .enumerate()
            .map(|(m, &(w, h, n))| texture::BlockLevel {
                width: w,
                height: h,
                blocks: (0..n).flat_map(|b| block((m * 4 + b) as u8)).collect(),
            })
            .collect();
        let rgba: Vec<texture::Image> = levels
            .iter()
            .map(|l| texture::decode_block_level(ssx_formats::xenos::TextureFormat::Dxt1, l).unwrap())
            .collect();
        let size = Extent3d { width: 8, height: 8, depth_or_array_layers: 1 };
        let usage = RenderAssetUsages::RENDER_WORLD;
        let mut image = Image::new_uninit(size, TextureDimension::D2, TextureFormat::Bc1RgbaUnorm, usage);
        image.data = Some(levels.iter().flat_map(|l| l.blocks.iter().copied()).collect());
        image.texture_descriptor.mip_level_count = 4;
        image_to_rgba8(&mut image).unwrap();
        assert_eq!(image.texture_descriptor.format, TextureFormat::Rgba8Unorm);
        let want: Vec<u8> = rgba.iter().flat_map(|l| l.rgba.iter().copied()).collect();
        assert_eq!(image.data.unwrap(), want);
    }

    #[test]
    fn the_decode_pool_is_bounded_by_the_cpu_count_and_the_byte_budget() {
        assert_eq!(decode_threads(0, Some(512), false), 0);
        assert_eq!(decode_threads(1, Some(512), false), 1);
        assert_eq!(decode_threads(64, Some(512), false), decode_threads(64, Some(512), false).min(64));
        assert!((1..=2).contains(&decode_threads(64, Some(512), true)), "4 MiB budget, 2 MiB per job");
        assert!(
            decode_threads(64, Some(256), true) >= decode_threads(64, Some(512), true),
            "256 cap halves the estimate"
        );
        assert!(decode_threads(64, Some(512), false) >= decode_threads(64, Some(512), true));
        assert_eq!(decode_threads(3, None, true), 1, "an uncapped job estimates 8 MiB");
        assert!(decode_threads(64, Some(4096), true) <= 64);
    }

    #[test]
    fn a_blocks_only_astc_chain_uploads_without_rgba() {
        let format = GpuFormat::Astc {
            block: ssx_content::texture::AstcBlock::B8x8,
            channel: ssx_content::texture::AstcChannel::UnormSrgb,
        };
        let mut levels = Vec::new();
        let (mut w, mut h) = (64u32, 64u32);
        loop {
            levels.push(ssx_content::texture::BlockLevel {
                width: w,
                height: h,
                data: vec![0; format.level_bytes(w, h) as usize],
            });
            if (w, h) == (1, 1) {
                break;
            }
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        let chain = MipChain { levels: Vec::new(), blocks: Some(BlockChain { format, levels }), origin: None };
        assert_eq!(chain.dims(), Some((64, 64)));
        assert_eq!(chain.shapes().len(), 7);
        let image = texture_2d(&chain, Texels::Linear, ImageSampler::Default);
        assert_eq!(
            image.texture_descriptor.format,
            TextureFormat::Astc {
                block: bevy::render::render_resource::AstcBlock::B8x8,
                channel: bevy::render::render_resource::AstcChannel::UnormSrgb,
            }
        );
        assert_eq!(image.texture_descriptor.mip_level_count, 7);
        assert_eq!(image.texture_descriptor.size.width, 64);
        let array = array_texture(&[&chain], Texels::Linear, ImageSampler::Default).unwrap();
        assert_eq!(array.texture_descriptor.size.depth_or_array_layers, 1);
        assert_eq!(array.texture_descriptor.format, image.texture_descriptor.format);
    }

    #[test]
    fn a_compressed_only_layer_mixed_with_a_decoded_one_is_an_error_not_a_panic() {
        let format = GpuFormat::Astc {
            block: ssx_content::texture::AstcBlock::B8x8,
            channel: ssx_content::texture::AstcChannel::UnormSrgb,
        };
        let (mut w, mut h) = (64u32, 64u32);
        let (mut blocks, mut decoded) = (Vec::new(), Vec::new());
        loop {
            blocks.push(ssx_content::texture::BlockLevel {
                width: w,
                height: h,
                data: vec![0; format.level_bytes(w, h) as usize],
            });
            decoded.push(texture::Image { width: w, height: h, rgba: vec![0; (w * h * 4) as usize] });
            if (w, h) == (1, 1) {
                break;
            }
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        let compressed =
            MipChain { levels: Vec::new(), blocks: Some(BlockChain { format, levels: blocks }), origin: None };
        let rgba = MipChain::from_levels(decoded);
        assert!(!blocks_compatible(&[
            MipChain { levels: Vec::new(), blocks: Some(BlockChain { format, levels: Vec::new() }), origin: None },
            MipChain::from_levels(Vec::new()),
        ]));
        let err = array_texture(&[&compressed, &rgba], Texels::Linear, ImageSampler::Default).unwrap_err();
        assert!(err.to_string().contains("no decoded levels"), "{err}");
    }
}
