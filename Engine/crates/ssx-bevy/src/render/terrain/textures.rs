use std::collections::HashMap;
use std::path::Path;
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
use ssx_content::texture::{BlockChain, BlockFormat, Want};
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

static BLOCK_TEXTURES: AtomicBool = AtomicBool::new(true);

pub(crate) fn block_textures() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let off = *OFF
        .get_or_init(|| std::env::var("SSX_BC_TEXTURES").is_ok_and(|v| matches!(v.as_str(), "off" | "0" | "false")));
    !off && BLOCK_TEXTURES.load(Ordering::Relaxed)
}

fn kept_blocks(blocks: Option<BlockChain>) -> Option<BlockChain> {
    if block_textures() { blocks } else { None }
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
    let bc = formats.contains(bevy::image::CompressedImageFormats::BC);
    let fallback = std::env::var("SSX_BC_TEXTURES").is_ok_and(|v| v == "fallback");
    if !bc || fallback {
        BLOCK_TEXTURES.store(false, Ordering::Relaxed);
        use bevy::ecs::schedule::IntoScheduleConfigs;
        app.add_systems(bevy::app::PostUpdate, decode_blocks.after(bevy::asset::AssetEventSystems));
    }
    let cap = ssx_content::texture::cap_side();
    bevy::log::info!(
        "textures: {} [{}]; {}; cap {}",
        crate::shell::level::MEMORY_BUILD,
        compression_flags(formats),
        if block_textures() { "target BC (the disc's blocks on the GPU)" } else { "target RGBA8 (decoded)" },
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

fn block_upload(chains: &[(&MipChain, usize)], mips: usize, texels: Texels) -> Option<(TextureFormat, Vec<u8>)> {
    if !block_textures() {
        return None;
    }
    let first = chains.first()?.0.blocks.as_ref()?;
    let format = block_format(first.format, texels)?;
    let mut data = Vec::new();
    for &(chain, skip) in chains {
        let b = chain.blocks.as_ref()?;
        if b.format != first.format || b.levels.len() < skip + mips {
            return None;
        }
        let base = &b.levels[skip];
        if base.width % 4 != 0 || base.height % 4 != 0 {
            return None;
        }
        for (k, level) in b.levels[skip..skip + mips].iter().enumerate() {
            let rgba = &chain.levels[skip + k];
            if (level.width, level.height) != (rgba.width, rgba.height) {
                return None;
            }
            data.extend_from_slice(&level.data);
        }
    }
    Some((format, data))
}

pub fn load_chain(big_root: &Path, id: &ContentId, want: &Want) -> Result<MipChain> {
    let found = GameContent::of(big_root).texture_for_gpu(id, want, block_textures())?;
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
    Ok(MipChain { levels, blocks: kept_blocks(t.blocks), origin: Some((id.clone(), found.layer)) })
}

pub fn model_image_chain(
    big_root: &Path,
    model: &ContentId,
    image: usize,
    kind: ssx_content::texture::TextureKind,
    want: &Want,
) -> Result<MipChain> {
    let found = GameContent::of(big_root).model_image_for_gpu(model, image, kind, want, block_textures())?;
    let t = found.texture;
    let levels: Vec<texture::Image> = t
        .levels
        .into_iter()
        .filter_map(|l| {
            let (width, height) = (l.width, l.height);
            l.images.into_iter().next().map(|rgba| texture::Image { width, height, rgba })
        })
        .collect();
    ensure!(!levels.is_empty(), "{model} image {image}: no levels");
    Ok(MipChain { levels, blocks: kept_blocks(t.blocks), origin: Some((model.clone(), found.layer)) })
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
    Ok(MipChain { levels, blocks: kept_blocks(t.blocks), origin: Some((id.clone(), found.layer)) })
}

pub fn decode_all(
    big_root: &Path,
    items: impl IntoIterator<Item = (ContentId, Want)>,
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
                    let chain =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load_chain(big_root, id, want)))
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
    let sizes = |c: &MipChain| -> Vec<Size> { c.levels.iter().map(|l| (l.width, l.height)).collect() };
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
                        blocks: kept_blocks(found.texture.blocks),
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
    let found = match origin {
        Origin::Registry => return load_chain(big_root, id, want),
        Origin::Package(source, layer) => content.texture_for_gpu_from(id, source, *layer, want, block_textures())?,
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
    ensure!(!levels.is_empty(), "{id}: no levels");
    Ok(MipChain { levels, blocks: kept_blocks(t.blocks), origin: Some((id.clone(), found.layer)) })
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
        let chains = all.iter().map(|id| load_chain(&root, id, &want)).collect::<Result<Vec<_>>>()?;
        let layers: Vec<&MipChain> = chains.iter().collect();
        let fitted = fit_layers(&root, &layers, &want);
        let layers: Vec<&MipChain> = layers.iter().zip(&fitted).map(|(c, f)| f.as_ref().unwrap_or(c)).collect();
        array_texture(&layers, texels, sampler.clone())
    })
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
    let (width, height) = (chain.levels[0].width, chain.levels[0].height);
    let mips = chain
        .levels
        .iter()
        .enumerate()
        .take_while(|(i, l)| l.width == (width >> i).max(1) && l.height == (height >> i).max(1))
        .count();
    let (format, data) = block_upload(&[(chain, 0)], mips, texels).unwrap_or_else(|| {
        let mut data = Vec::new();
        for level in &chain.levels[..mips] {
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
    let base = layers.iter().map(|c| c.levels[0].width).min().unwrap_or(0);
    if layers.iter().any(|c| c.levels[0].width != base) {
        warn!("texture array layers of different sizes: larger ones lose their top mips");
    }
    let mut trimmed = Vec::with_capacity(layers.len());
    let mut skips = Vec::with_capacity(layers.len());
    for chain in layers {
        let skip = chain.levels.iter().position(|l| l.width == base).with_context(|| {
            format!("cannot stack: no {base}-wide level in a chain starting at {}", chain.levels[0].width)
        })?;
        trimmed.push(&chain.levels[skip..]);
        skips.push((*chain, skip));
    }
    let mips = trimmed.iter().map(|l| l.len()).min().unwrap_or(0);
    let shape = |levels: &[texture::Image]| levels[..mips].iter().map(|l| (l.width, l.height)).collect::<Vec<_>>();
    let expected = shape(trimmed[0]);
    if trimmed.iter().any(|l| shape(l) != expected) {
        bail!("texture layers differ in shape (first layer {}x{})", first.levels[0].width, first.levels[0].height);
    }

    let (format, data) = block_upload(&skips, mips, texels).unwrap_or_else(|| {
        let mut data = Vec::new();
        for levels in &trimmed {
            for level in &levels[..mips] {
                texels.extend(&mut data, level);
            }
        }
        (texels.format(), data)
    });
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
}
