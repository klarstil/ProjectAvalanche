pub mod bc;
pub mod cache;
mod dds;
pub mod encode;
mod jpeg;
mod ktx2;
mod load;
pub mod mips;
mod png;
pub mod resolve;
pub mod settings;
pub mod stack;

pub use load::{
    Decoded, FORMATS, TextureProbe, decode_file, decode_file_parts, decode_picture, image_size, kind_channels,
    picture_size, probe_file,
};
pub use resolve::{Fallback, Found, Sampling, Want, fit, resolve, resolve_in};
pub use settings::{FolderSettings, TextureSettings};

use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::hash::ContentHash;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Shape {
    Plane,
    Cube,
    Volume,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Level {
    pub width: u32,
    pub height: u32,
    pub images: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockFormat {
    Bc1,
    Bc2,
    Bc3,
    Bc4,
    Bc5,
    Bc7,
}

impl BlockFormat {
    pub const fn bytes_per_block(self) -> usize {
        match self {
            BlockFormat::Bc1 | BlockFormat::Bc4 => 8,
            BlockFormat::Bc2 | BlockFormat::Bc3 | BlockFormat::Bc5 | BlockFormat::Bc7 => 16,
        }
    }

    pub const fn level_bytes(self, width: u32, height: u32) -> u64 {
        width.div_ceil(4) as u64 * height.div_ceil(4) as u64 * self.bytes_per_block() as u64
    }

    pub const fn name(self) -> &'static str {
        match self {
            BlockFormat::Bc1 => "BC1",
            BlockFormat::Bc2 => "BC2",
            BlockFormat::Bc3 => "BC3",
            BlockFormat::Bc4 => "BC4",
            BlockFormat::Bc5 => "BC5",
            BlockFormat::Bc7 => "BC7",
        }
    }
}

/// ASTC LDR block footprint, matching wgpu's ASTC block list (the prebaked cache's first set).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AstcBlock {
    B4x4,
    B5x5,
    B6x6,
    B8x8,
}

impl AstcBlock {
    pub const ALL: [AstcBlock; 4] = [AstcBlock::B4x4, AstcBlock::B5x5, AstcBlock::B6x6, AstcBlock::B8x8];

    pub const fn dims(self) -> (u32, u32) {
        match self {
            AstcBlock::B4x4 => (4, 4),
            AstcBlock::B5x5 => (5, 5),
            AstcBlock::B6x6 => (6, 6),
            AstcBlock::B8x8 => (8, 8),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            AstcBlock::B4x4 => "4x4",
            AstcBlock::B5x5 => "5x5",
            AstcBlock::B6x6 => "6x6",
            AstcBlock::B8x8 => "8x8",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|b| b.name() == raw)
    }
}

/// ASTC LDR channel encoding: sRGB colour or linear data/normals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AstcChannel {
    Unorm,
    UnormSrgb,
}

impl AstcChannel {
    pub const fn name(self) -> &'static str {
        match self {
            AstcChannel::Unorm => "unorm",
            AstcChannel::UnormSrgb => "srgb",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "unorm" | "linear" => Some(AstcChannel::Unorm),
            "srgb" | "unormsrgb" => Some(AstcChannel::UnormSrgb),
            _ => None,
        }
    }
}

/// The compressed format of a [`BlockChain`]: BC for the disc and mod encoders, ASTC LDR for the prebaked tvOS cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuFormat {
    Bc(BlockFormat),
    Astc { block: AstcBlock, channel: AstcChannel },
}

impl GpuFormat {
    pub const fn block_dims(self) -> (u32, u32) {
        match self {
            GpuFormat::Bc(_) => (4, 4),
            GpuFormat::Astc { block, .. } => block.dims(),
        }
    }

    pub const fn bytes_per_block(self) -> usize {
        match self {
            GpuFormat::Bc(f) => f.bytes_per_block(),
            GpuFormat::Astc { .. } => 16,
        }
    }

    pub const fn level_bytes(self, width: u32, height: u32) -> u64 {
        let (bw, bh) = self.block_dims();
        width.div_ceil(bw) as u64 * height.div_ceil(bh) as u64 * self.bytes_per_block() as u64
    }

    pub fn name(self) -> String {
        match self {
            GpuFormat::Bc(f) => f.name().to_string(),
            GpuFormat::Astc { block, channel } => format!("ASTC {} {}", block.name(), channel.name()),
        }
    }

    pub const fn code(self) -> u32 {
        match self {
            GpuFormat::Bc(f) => match f {
                BlockFormat::Bc1 => 1,
                BlockFormat::Bc2 => 2,
                BlockFormat::Bc3 => 3,
                BlockFormat::Bc4 => 4,
                BlockFormat::Bc5 => 5,
                BlockFormat::Bc7 => 7,
            },
            GpuFormat::Astc { block, channel } => {
                let b = match block {
                    AstcBlock::B4x4 => 0,
                    AstcBlock::B5x5 => 1,
                    AstcBlock::B6x6 => 2,
                    AstcBlock::B8x8 => 3,
                };
                let c = match channel {
                    AstcChannel::Unorm => 0,
                    AstcChannel::UnormSrgb => 1,
                };
                0x100 | (b << 4) | c
            }
        }
    }

    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(GpuFormat::Bc(BlockFormat::Bc1)),
            2 => Some(GpuFormat::Bc(BlockFormat::Bc2)),
            3 => Some(GpuFormat::Bc(BlockFormat::Bc3)),
            4 => Some(GpuFormat::Bc(BlockFormat::Bc4)),
            5 => Some(GpuFormat::Bc(BlockFormat::Bc5)),
            7 => Some(GpuFormat::Bc(BlockFormat::Bc7)),
            c if c & !0x1ff == 0 && c & 0x100 != 0 => {
                let block = match (c >> 4) & 0xf {
                    0 => AstcBlock::B4x4,
                    1 => AstcBlock::B5x5,
                    2 => AstcBlock::B6x6,
                    3 => AstcBlock::B8x8,
                    _ => return None,
                };
                let channel = match c & 0xf {
                    0 => AstcChannel::Unorm,
                    1 => AstcChannel::UnormSrgb,
                    _ => return None,
                };
                Some(GpuFormat::Astc { block, channel })
            }
            _ => None,
        }
    }
}

impl From<BlockFormat> for GpuFormat {
    fn from(format: BlockFormat) -> Self {
        GpuFormat::Bc(format)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockLevel {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockChain {
    pub format: GpuFormat,
    pub levels: Vec<BlockLevel>,
}

pub(crate) struct Parts {
    pub shape: Shape,
    pub levels: Vec<Level>,
    pub blocks: Option<BlockChain>,
    pub stored: Option<BlockFormat>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TextureKind {
    Color,
    Normal,
    Data,
}

impl TextureKind {
    pub const ALL: [TextureKind; 3] = [TextureKind::Color, TextureKind::Normal, TextureKind::Data];

    pub const fn as_str(self) -> &'static str {
        match self {
            TextureKind::Color => "color",
            TextureKind::Normal => "normal",
            TextureKind::Data => "data",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Texture {
    pub shape: Shape,
    pub levels: Vec<Level>,
    pub blocks: Option<BlockChain>,
    pub kind: Option<TextureKind>,
    pub source: Option<ContentHash>,
}

impl Texture {
    pub fn from_rgba8(width: u32, height: u32, rgba: Vec<u8>) -> Result<Texture, String> {
        if width == 0 || height == 0 || rgba.len() as u64 != u64::from(width) * u64::from(height) * 4 {
            return Err(format!("{} bytes are not {width} × {height} RGBA", rgba.len()));
        }
        let levels = mips::build_chain(Level { width, height, images: vec![rgba] });
        Ok(Texture { shape: Shape::Plane, levels, blocks: None, kind: None, source: None })
    }

    /// The base width from the decoded levels, or from the compressed levels when only blocks are held.
    pub fn width(&self) -> u32 {
        self.levels
            .first()
            .map(|l| l.width)
            .or_else(|| self.blocks.as_ref().and_then(|b| b.levels.first()).map(|l| l.width))
            .unwrap_or(0)
    }

    /// The base height from the decoded levels, or from the compressed levels when only blocks are held.
    pub fn height(&self) -> u32 {
        self.levels
            .first()
            .map(|l| l.height)
            .or_else(|| self.blocks.as_ref().and_then(|b| b.levels.first()).map(|l| l.height))
            .unwrap_or(0)
    }

    pub fn has_alpha(&self) -> bool {
        self.levels.first().is_some_and(|l| l.images.iter().any(|i| i.as_chunks::<4>().0.iter().any(|t| t[3] != 255)))
    }

    pub fn decoded_bytes(&self) -> u64 {
        self.levels.iter().flat_map(|l| &l.images).map(|i| i.len() as u64).sum()
    }
}

/// The compressed GPU format the caller's device can take (decision M6): BC where the adapter supports it, ASTC LDR
/// where the runtime was built for it, else the RGBA8 fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CompressedTarget {
    None,
    Bc,
    Astc,
}

impl CompressedTarget {
    pub const fn is_compressed(self) -> bool {
        !matches!(self, CompressedTarget::None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_file_bytes: u64,
    pub max_side: u32,
    pub max_decoded_bytes: u64,
    pub max_jpeg_scans: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_file_bytes: 256 << 20, max_side: 4096, max_decoded_bytes: 256 << 20, max_jpeg_scans: 64 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{}", ssx_core::text::located(.file, .message))]
pub struct TextureError {
    pub file: String,
    pub message: String,
}

impl TextureError {
    pub fn new(file: &str, message: impl Into<String>) -> Self {
        TextureError { file: file.to_string(), message: message.into() }
    }
}

pub(crate) fn check_size(file: &str, width: u32, height: u32, faces: u32, limits: &Limits) -> Result<(), TextureError> {
    if width == 0 || height == 0 {
        return Err(TextureError::new(file, format!("{width}×{height}: an empty image")));
    }
    if width > limits.max_side || height > limits.max_side {
        let max = limits.max_side;
        return Err(TextureError::new(file, format!("{width}×{height} is larger than {max}×{max}")));
    }
    let bytes = chain_bytes(width, height) * u64::from(faces);
    if bytes > limits.max_decoded_bytes {
        let cap = limits.max_decoded_bytes;
        return Err(TextureError::new(file, format!("{bytes} bytes decoded with mips, over the cap of {cap}")));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bound {
    Chain,
    Level0,
}

impl Bound {
    pub(crate) fn check(self, file: &str, width: u32, height: u32, limits: &Limits) -> Result<(), TextureError> {
        match self {
            Bound::Chain => check_size(file, width, height, 1, limits),
            Bound::Level0 => check_level0(file, width, height, limits),
        }
    }
}

pub fn check_level0(file: &str, width: u32, height: u32, limits: &Limits) -> Result<(), TextureError> {
    if width == 0 || height == 0 {
        return Err(TextureError::new(file, format!("{width}×{height}: an empty image")));
    }
    if width > limits.max_side || height > limits.max_side {
        let max = limits.max_side;
        return Err(TextureError::new(file, format!("{width}×{height} is larger than {max}×{max}")));
    }
    let bytes = u64::from(width) * u64::from(height) * 4;
    if bytes > limits.max_decoded_bytes {
        let cap = limits.max_decoded_bytes;
        return Err(TextureError::new(
            file,
            format!("{width}×{height} is {bytes} bytes decoded, over the cap of {cap}"),
        ));
    }
    Ok(())
}

pub fn chain_bytes(width: u32, height: u32) -> u64 {
    let (mut w, mut h, mut total) = (u64::from(width), u64::from(height), 0u64);
    loop {
        total += w * h * 4;
        if w == 1 && h == 1 {
            return total;
        }
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
    }
}

pub fn chain_len(width: u32, height: u32) -> u32 {
    32 - width.max(height).max(1).leading_zeros()
}

/// The side the tvOS build caps decoded textures at: its GPU reports no BC support, so the disc's textures arrive as
/// RGBA8 (four times the block data) and one level's upload (339 MiB for a tutorial on the device) crossed the system's
/// about 2 GiB memory limit. Skipping the top mips to a side of at most 512 saves 4× on a 1024 texture and 16× on a
/// 2048 one.
pub const TVOS_CAP_SIDE: u32 = 512;

const MIN_CAP_SIDE: u32 = 16;
const MAX_CAP_SIDE: u32 = 4096;

/// The runtime cap: 0 means off, otherwise the active maximum side.
static CAP_INIT: Once = Once::new();
static CAP_SIDE: AtomicU32 = AtomicU32::new(0);

fn ensure_cap() {
    CAP_INIT.call_once(|| {
        let default = cfg!(target_os = "tvos").then_some(TVOS_CAP_SIDE);
        let raw = std::env::var("SSX_TEXTURE_CAP").ok();
        CAP_SIDE.store(encode_cap(parse_cap(raw.as_deref(), default)), Ordering::Release);
    });
}

fn encode_cap(side: Option<u32>) -> u32 {
    side.unwrap_or(0)
}

fn decode_cap(raw: u32) -> Option<u32> {
    (raw != 0).then_some(raw)
}

fn tightened(current: Option<u32>, side: u32) -> Option<u32> {
    let side = side.clamp(MIN_CAP_SIDE, MAX_CAP_SIDE);
    current.map(|c| c.min(side))
}

/// The maximum texture side decoded for the GPU, or `None` to keep every size. `SSX_TEXTURE_CAP=<side>` sets it
/// (16 to 4096); `off`, `0` or `false` disables it; the tvOS build defaults to [`TVOS_CAP_SIDE`], the desktop to none.
pub fn cap_side() -> Option<u32> {
    ensure_cap();
    decode_cap(CAP_SIDE.load(Ordering::Acquire))
}

/// Sets the active cap (`None` disables it) and returns the cap in force. For tests and tools; a memory warning uses
/// [`tighten_cap`].
pub fn set_cap_side(side: Option<u32>) -> Option<u32> {
    ensure_cap();
    let side = side.map(|s| s.clamp(MIN_CAP_SIDE, MAX_CAP_SIDE));
    CAP_SIDE.store(encode_cap(side), Ordering::Release);
    side
}

/// Lowers the active cap to at most `side` (16 to 4096); never raises it and never re-enables an explicitly disabled
/// cap. Lock-free, so the memory-warning hook can call it before the next frame. Returns the cap in force.
pub fn tighten_cap(side: u32) -> Option<u32> {
    ensure_cap();
    let side = side.clamp(MIN_CAP_SIDE, MAX_CAP_SIDE);
    let mut current = CAP_SIDE.load(Ordering::Acquire);
    loop {
        let next = match tightened(decode_cap(current), side) {
            Some(next) => encode_cap(Some(next)),
            None => return None,
        };
        if next == current {
            return decode_cap(current);
        }
        match CAP_SIDE.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Some(next),
            Err(actual) => current = actual,
        }
    }
}

fn parse_cap(raw: Option<&str>, default: Option<u32>) -> Option<u32> {
    match raw.map(str::trim) {
        Some(s) if matches!(s.to_ascii_lowercase().as_str(), "off" | "0" | "false") => None,
        Some(s) => match s.parse::<u32>() {
            Ok(n) if (MIN_CAP_SIDE..=MAX_CAP_SIDE).contains(&n) => Some(n),
            _ => {
                ssx_core::eprintln!(
                    "warning: SSX_TEXTURE_CAP {s:?}: a texture side from {MIN_CAP_SIDE} to {MAX_CAP_SIDE}, or off; \
                     using {default:?}"
                );
                default
            }
        },
        None => default,
    }
}

/// How many leading (larger than `cap`) levels a chain has. `None` or a chain whose base already fits: 0; a chain with
/// no level at or under the cap: 0 (all of it is kept).
pub fn cap_skip(sizes: impl IntoIterator<Item = (u32, u32)>, cap: Option<u32>) -> usize {
    let Some(cap) = cap else { return 0 };
    sizes.into_iter().position(|(w, h)| w.max(h) <= cap).unwrap_or(0)
}

/// Drops the levels larger than `cap` from a decoded chain in place, keeping `blocks` aligned with `levels`. Returns the
/// number of levels dropped (0 when nothing changed).
pub fn trim_to_cap(levels: &mut Vec<Level>, blocks: &mut Option<BlockChain>, cap: Option<u32>) -> usize {
    let start = cap_skip(levels.iter().map(|l| (l.width, l.height)), cap);
    if start == 0 {
        return 0;
    }
    let total = levels.len();
    levels.drain(..start);
    if let Some(chain) = blocks.as_mut() {
        if chain.levels.len() == total {
            chain.levels.drain(..start);
        } else {
            *blocks = None;
        }
    }
    start
}

#[cfg(test)]
mod tests;
