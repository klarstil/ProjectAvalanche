//! Project Avalanche tvOS PR-3: the MetalFX temporal scaler wired into the render path, and the 4K present pass.
//!
//! The level camera renders its scene (no UI or fade) into the `Rgba16Float` render-height target with
//! `MotionVectorPrepass` and `TemporalJitter`. `post_rest` captures the finished scene, prepass depth and motion
//! textures; after wgpu's frame submission (`NextFrameImages`), `encode` commits an `MTLFXTemporalScaler` command
//! buffer on wgpu's `MTLCommandQueue` into the 4K output texture. The next frame's `MetalFxPresentCamera` pass samples
//! that output with the isolated UI texture and the screen fade, and Bevy presents it through FIFO.
//!
//! Everything is a runtime capability: the mode resolves to MetalFX only when the device supports it and the EDR
//! path is on; the simulator and SDR runs keep the existing RenderScale/PresentCamera path.

use core::ffi::c_void;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use bevy::app::SubApp;
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::ecs::system::SystemParam;
use bevy::core_pipeline::upscaling::upscaling;
use bevy::core_pipeline::{Core2d, Core2dSystems};
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{Render, RenderStartup, RenderSystems};
use bevy::shader::Shader;

use crate::render::bind_cache::BindGroupCache;
use crate::render::buffers::QueuedUniform;
use crate::render::edr::EdrConfig;
use crate::render::framegen::{
    FrameGenSupportState, MetalFxPresentCamera, MetalFxPresentParams, MetalFxSizes,
};
use crate::render::post::UpscaleMode;
use crate::render::swap_chain::NextFrameImages;
use crate::ui::fade::ScreenFade;

const SHADER: &str = "embedded://ssx_bevy/render/post/metalfx_present.wgsl";
#[cfg(target_os = "tvos")]
const RGBA16FLOAT: i32 = 115;
#[cfg(target_os = "tvos")]
const DEPTH32FLOAT: i32 = 252;
#[cfg(target_os = "tvos")]
const RG16FLOAT: i32 = 65;

fn trace_enabled() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("SSX_FRAMEGEN_TRACE").is_some())
}

fn profile_path() -> Option<std::path::PathBuf> {
    std::env::var_os("SSX_FRAMEGEN_TSV")
        .filter(|v| !v.is_empty())
        .map(|p| {
            let path = std::path::PathBuf::from(p);
            if path.is_absolute() {
                path
            } else {
                ssx_assets::setup::app_dir().join(path)
            }
        })
}

/// The per-frame profiling story written when `SSX_FRAMEGEN_TSV=<path>` is set. The render path records the encode
/// CPU time, reset reason and raw MetalFX GPU totals; `present` adds the present interval, the drawable acquire wait
/// and the presented source. Only the profiling runs open the file.
#[derive(Resource)]
struct FrameGenProfile {
    out: std::io::BufWriter<std::fs::File>,
    last_present: Option<Instant>,
    encode_ms: f32,
    present_ms: f32,
    reset: String,
    frame: u64,
    raw_gpu_ms: f32,
    stage_ms: [f32; 3],
}

/// The drawable acquire wait (`prepare_windows` on the render thread), read by `present` for the profile TSV.
static ACQUIRE_NS: AtomicU64 = AtomicU64::new(0);
static ACQUIRE_START_NS: AtomicU64 = AtomicU64::new(0);

static CLOCK: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

pub(crate) fn acquire_begin() {
    let t = CLOCK.get_or_init(Instant::now).elapsed().as_nanos() as u64;
    ACQUIRE_START_NS.store(t, Ordering::Relaxed);
}

pub(crate) fn acquire_end() {
    let start = ACQUIRE_START_NS.load(Ordering::Relaxed);
    if start == 0 {
        return;
    }
    let t = CLOCK.get_or_init(Instant::now).elapsed().as_nanos() as u64;
    ACQUIRE_START_NS.store(0, Ordering::Relaxed);
    ACQUIRE_NS.store(t.saturating_sub(start), Ordering::Relaxed);
}

fn last_acquire_ms() -> f32 {
    ACQUIRE_NS.load(Ordering::Relaxed) as f32 * 1e-6
}

fn init_profile(render: &mut SubApp) {
    let Some(path) = profile_path() else { return };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::File::create(&path) {
        Ok(file) => {
            let mut out = std::io::BufWriter::new(file);
            let _ = writeln!(
                out,
                "t\tframe\tpresented\theavy\tdrawable_w\tdrawable_h\trender_w\trender_h\tpresent_interval_ms\tacquire_ms\tencode_ms\tpresent_ms\tgpu_wgpu_ms\tgpu_raw_fx_ms\treset\tstage_real_ms\tstage_interp_ms\tstage_spatial_ms"
            );
            render.insert_resource(FrameGenProfile {
                out,
                last_present: None,
                encode_ms: 0.0,
                present_ms: 0.0,
                reset: String::new(),
                frame: 0,
                raw_gpu_ms: 0.0,
                stage_ms: [0.0; 3],
            });
            info!("framegen: per-frame profile TSV {}", path.display());
        }
        Err(e) => warn!("framegen: cannot create SSX_FRAMEGEN_TSV {}: {e}", path.display()),
    }
}

#[derive(Resource, Default)]
struct MetalFxPresentUniform(QueuedUniform<MetalFxPresentParams>);

#[derive(Resource)]
struct MetalFxPresentPipelines {
    layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    pipeline: CachedRenderPipelineId,
}

#[derive(Resource, Default)]
struct MetalFxGpu {
    scaler: usize,
    scaler_key: Option<(UVec2, UVec2)>,
    spatial: usize,
    spatial_key: Option<(UVec2, UVec2)>,
    interp: usize,
    interp_key: Option<UVec2>,
    output: Option<OutputTarget>,
    real_output: Option<OutputTarget>,
    interp_1080: Option<OutputTarget>,
    prev: Option<ViewState>,
    first: bool,
    upscale: bool,
    ready: bool,
    real_ready: bool,
    interp_ready: bool,
    skipped_slow: bool,
    frames: u64,
    resets: u64,
    keep: Vec<Texture>,
}

struct OutputTarget {
    texture: Texture,
    view: TextureView,
    size: UVec2,
}

impl OutputTarget {
    fn new(device: &RenderDevice, size: UVec2) -> Option<OutputTarget> {
        if size.min_element() == 0 {
            return None;
        }
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("ssx_metalfx_output"),
            size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::STORAGE_BINDING
                | TextureUsages::COPY_SRC
                | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        Some(OutputTarget { texture, view, size })
    }
}

#[derive(Default)]
struct MetalFxJob {
    color: Option<Texture>,
    depth: Option<Texture>,
    motion: Option<Texture>,
    input_size: UVec2,
    output_size: UVec2,
    view: ViewState,
    jitter: Vec2,
    delta_secs: f32,
    reset: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct ViewState {
    world_from_view: Mat4,
    fov: f32,
    near: f32,
    far: f32,
    aspect: f32,
}

impl ViewState {
    fn from_view(view: &ExtractedView, size: UVec2) -> ViewState {
        let m = view.clip_from_view;
        let m11 = m.y_axis.y;
        let fov = if m11.is_finite() && m11 > 0.0 { (2.0 * (1.0 / m11).atan()).to_degrees() } else { 90.0 };
        let r = m.z_axis.z;
        let rf = m.w_axis.z;
        let (near, far) = if r.is_finite() && r > 0.0 && rf.is_finite() {
            let far = rf / r;
            let near = rf / (1.0 + r);
            if far > near && near > 0.0 { (near, far) } else { (0.5, 8000.0) }
        } else {
            (0.5, 8000.0)
        };
        ViewState {
            world_from_view: view.world_from_view.to_matrix(),
            fov,
            near,
            far,
            aspect: size.x as f32 / size.y.max(1) as f32,
        }
    }

    fn discontinuity_reason(&self, other: &ViewState) -> Option<&'static str> {
        let (_, q0, t0) = self.world_from_view.to_scale_rotation_translation();
        let (_, q1, t1) = other.world_from_view.to_scale_rotation_translation();
        if t0.distance(t1) > 25.0 {
            Some("camera translated >25 m")
        } else if q0.angle_between(q1) > 30.0_f32.to_radians() {
            Some("camera rotated >30 deg")
        } else if (self.fov - other.fov).abs() > 15.0 {
            Some("fov jumped")
        } else if (self.near - other.near).abs() > self.near.max(1.0) * 0.25
            || (self.far - other.far).abs() > self.far.max(1.0) * 0.25
        {
            Some("projection near/far changed")
        } else if (self.aspect - other.aspect).abs() > 0.01 {
            Some("aspect changed")
        } else {
            None
        }
    }

    #[cfg(test)]
    fn discontinuity(&self, other: &ViewState) -> bool {
        self.discontinuity_reason(other).is_some()
    }
}

/// One frame's MetalFX inputs captured after the post chain (before the next frame's encode). Interior mutability:
/// `post_rest` also takes `&World`, so it can only hold a shared `Res`.
#[derive(Resource, Default)]
pub(crate) struct MetalFxPendingJob(std::sync::Mutex<Option<MetalFxJob>>);

impl MetalFxPendingJob {
    pub(crate) fn clear(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn take(&self) -> Option<MetalFxJob> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn set(&self, job: MetalFxJob) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(job);
    }
}

/// Queue the frame's MetalFX encode: the finished scene, the prepass depth/motion textures, the view and jitter.
#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_job(
    pending: &MetalFxPendingJob,
    color: Texture,
    depth: Texture,
    motion: Texture,
    input_size: UVec2,
    output_size: UVec2,
    view: &ExtractedView,
    jitter: Vec2,
    delta_secs: f32,
    reset: bool,
) {
    pending.set(MetalFxJob {
        color: Some(color),
        depth: Some(depth),
        motion: Some(motion),
        input_size,
        output_size,
        view: ViewState::from_view(view, input_size),
        jitter,
        delta_secs,
        reset,
    });
}

pub(crate) fn build(render: &mut SubApp) {
    init_profile(render);
    render
        .init_resource::<MetalFxGpu>()
        .init_resource::<MetalFxPendingJob>()
        .init_resource::<MetalFxPresentUniform>()
        .add_systems(RenderStartup, init)
        .add_systems(Render, (prepare, clear_pending).in_set(RenderSystems::PrepareResources));
    if crate::render::swap_chain::installed(render) {
        render.add_systems(NextFrameImages, encode);
    } else {
        render.add_systems(
            Render,
            encode.in_set(RenderSystems::Render).after(bevy::render::renderer::render_system),
        );
    }
    render.add_systems(
        Core2d,
        present
            .in_set(Core2dSystems::PostProcess)
            .after(tonemapping)
            .before(upscaling),
    );
}

fn init(
    mut commands: Commands,
    device: Res<RenderDevice>,
    assets: Res<AssetServer>,
    cache: Res<PipelineCache>,
) {
    let float = TextureSampleType::Float { filterable: true };
    let layout = BindGroupLayoutDescriptor::new(
        "ssx_metalfx_present",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(float),
                sampler(SamplerBindingType::Filtering),
                texture_2d(float),
                uniform_buffer::<MetalFxPresentParams>(false),
            ),
        ),
    );
    let shader = assets.load::<Shader>(SHADER);
    let pipeline = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("ssx_metalfx_present".into()),
        layout: vec![layout.clone()],
        vertex: VertexState {
            shader: shader.clone(),
            shader_defs: Vec::new(),
            entry_point: Some("vs_full".into()),
            buffers: Vec::new(),
            constants: Vec::new(),
        },
        fragment: Some(FragmentState {
            shader,
            shader_defs: Vec::new(),
            entry_point: Some("fs_present".into()),
            targets: vec![Some(ColorTargetState {
                format: TextureFormat::Rgba16Float,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        ..default()
    });
    let sampler = device.create_sampler(&SamplerDescriptor {
        label: Some("ssx_metalfx_present"),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    });
    commands.insert_resource(MetalFxPresentPipelines { layout, sampler, pipeline });
}

fn clear_pending(mode: Option<Res<UpscaleMode>>, pending: Res<MetalFxPendingJob>) {
    if mode.is_none_or(|m| !m.is_metalfx()) {
        pending.clear();
    }
}

#[cfg(target_os = "tvos")]
fn raw_texture(texture: &Texture) -> *mut c_void {
    // SAFETY: Metal is the active backend on tvOS; the raw pointer is live while `texture` is borrowed and the
    // caller keeps the texture alive through the submission.
    unsafe { texture.as_hal::<wgpu::hal::api::Metal>().map_or(core::ptr::null_mut(), |t| t.raw_texture_ptr()) }
}

#[cfg(not(target_os = "tvos"))]
fn raw_texture(_texture: &Texture) -> *mut c_void {
    core::ptr::null_mut()
}

#[cfg(target_os = "tvos")]
fn raw_queue(queue: &RenderQueue) -> *mut c_void {
    // SAFETY: Metal is the active backend on tvOS; the raw queue is live for the resource's life.
    unsafe { queue.as_hal::<wgpu::hal::api::Metal>().map_or(core::ptr::null_mut(), |q| q.raw_command_queue_ptr()) }
}

#[cfg(not(target_os = "tvos"))]
fn raw_queue(_queue: &RenderQueue) -> *mut c_void {
    core::ptr::null_mut()
}

#[cfg(target_os = "tvos")]
fn scaler_create(device: *mut c_void, input: UVec2, output: UVec2) -> usize {
    // SAFETY: `device` is the live MTLDevice; the bridge checks availability and returns NULL on failure.
    unsafe {
        crate::render::framegen::ffi::avalanche_framegen_temporal_scaler_create(
            device,
            input.x as i32,
            input.y as i32,
            output.x as i32,
            output.y as i32,
            RGBA16FLOAT,
            DEPTH32FLOAT,
            RG16FLOAT,
        ) as usize
    }
}

#[cfg(not(target_os = "tvos"))]
fn scaler_create(_device: *mut c_void, _input: UVec2, _output: UVec2) -> usize {
    0
}

#[cfg(target_os = "tvos")]
fn scaler_destroy(scaler: usize) {
    // SAFETY: the pointer came from the bridge and is destroyed once.
    unsafe { crate::render::framegen::ffi::avalanche_framegen_temporal_scaler_destroy(scaler as *mut c_void) }
}

#[cfg(not(target_os = "tvos"))]
fn scaler_destroy(_scaler: usize) {}

#[cfg(target_os = "tvos")]
fn scaler_usage(scaler: usize) -> (u64, u64, u64, u64) {
    let (mut color, mut depth, mut motion, mut output) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: the scaler pointer is live; the out pointers are valid stack references.
    unsafe {
        crate::render::framegen::ffi::avalanche_framegen_temporal_scaler_usage(
            scaler as *mut c_void,
            &mut color,
            &mut depth,
            &mut motion,
            &mut output,
        );
    }
    (color, depth, motion, output)
}

#[cfg(not(target_os = "tvos"))]
fn scaler_usage(_scaler: usize) -> (u64, u64, u64, u64) {
    (0, 0, 0, 0)
}

#[cfg(target_os = "tvos")]
fn scaler_gpu_stats() -> (u64, u64, u64) {
    let (mut count, mut sum_ns, mut max_ns) = (0u64, 0u64, 0u64);
    // SAFETY: the out pointers are valid stack references; the bridge drains its lock-free scaler GPU gauge.
    unsafe {
        crate::render::framegen::ffi::avalanche_framegen_temporal_scaler_take_gpu_stats(
            &mut count,
            &mut sum_ns,
            &mut max_ns,
        );
    }
    (count, sum_ns, max_ns)
}

#[cfg(not(target_os = "tvos"))]
fn scaler_gpu_stats() -> (u64, u64, u64) {
    (0, 0, 0)
}

#[cfg(target_os = "tvos")]
fn interp_create(device: *mut c_void, input: UVec2) -> usize {
    // SAFETY: `device` is a live Metal object; the bridge checks availability and returns NULL on failure.
    unsafe {
        crate::render::framegen::ffi::avalanche_framegen_interpolator_create(
            device,
            input.x as i32,
            input.y as i32,
            RGBA16FLOAT,
            RGBA16FLOAT,
            DEPTH32FLOAT,
            RG16FLOAT,
            RGBA16FLOAT,
            0,
        ) as usize
    }
}

#[cfg(not(target_os = "tvos"))]
fn interp_create(_device: *mut c_void, _input: UVec2) -> usize {
    0
}

#[cfg(target_os = "tvos")]
fn interp_destroy(interp: usize) {
    // SAFETY: the pointer came from the bridge and is destroyed once.
    unsafe { crate::render::framegen::ffi::avalanche_framegen_interpolator_destroy(interp as *mut c_void) }
}

#[cfg(not(target_os = "tvos"))]
fn interp_destroy(_interp: usize) {}

#[cfg(target_os = "tvos")]
fn spatial_create(device: *mut c_void, input: UVec2, output: UVec2) -> usize {
    // SAFETY: `device` is a live Metal object; the bridge checks availability and returns NULL on failure.
    unsafe {
        crate::render::framegen::ffi::avalanche_framegen_spatial_scaler_create(
            device,
            input.x as i32,
            input.y as i32,
            output.x as i32,
            output.y as i32,
            RGBA16FLOAT,
            RGBA16FLOAT,
        ) as usize
    }
}

#[cfg(not(target_os = "tvos"))]
fn spatial_create(_device: *mut c_void, _input: UVec2, _output: UVec2) -> usize {
    0
}

#[cfg(target_os = "tvos")]
fn spatial_destroy(scaler: usize) {
    // SAFETY: the pointer came from the bridge and is destroyed once.
    unsafe { crate::render::framegen::ffi::avalanche_framegen_spatial_scaler_destroy(scaler as *mut c_void) }
}

#[cfg(not(target_os = "tvos"))]
fn spatial_destroy(_scaler: usize) {}

#[cfg(target_os = "tvos")]
#[allow(clippy::too_many_arguments)]
fn frame_submit(
    queue: *mut c_void,
    scaler: usize,
    interp: usize,
    spatial: usize,
    color: *mut c_void,
    depth: *mut c_void,
    motion: *mut c_void,
    real_output: *mut c_void,
    interp_output: *mut c_void,
    spatial_output: *mut c_void,
    delta_secs: f32,
    view: &ViewState,
    jitter: Vec2,
    scale: Vec2,
    real_reset: bool,
    interp_reset: bool,
) {
    // SAFETY: every pointer is a live Metal object; the bridge encodes the whole FI frame and commits one command buffer.
    unsafe {
        crate::render::framegen::ffi::avalanche_framegen_frame_submit(
            queue,
            scaler as *mut c_void,
            color,
            depth,
            motion,
            real_output,
            jitter.x,
            jitter.y,
            i32::from(real_reset),
            scale.x,
            scale.y,
            interp as *mut c_void,
            interp_output,
            delta_secs,
            view.near,
            view.far,
            view.fov,
            view.aspect,
            i32::from(interp_reset),
            spatial as *mut c_void,
            spatial_output,
        );
    }
}

#[cfg(not(target_os = "tvos"))]
#[allow(clippy::too_many_arguments)]
fn frame_submit(
    _queue: *mut c_void,
    _scaler: usize,
    _interp: usize,
    _spatial: usize,
    _color: *mut c_void,
    _depth: *mut c_void,
    _motion: *mut c_void,
    _real_output: *mut c_void,
    _interp_output: *mut c_void,
    _spatial_output: *mut c_void,
    _delta_secs: f32,
    _view: &ViewState,
    _jitter: Vec2,
    _scale: Vec2,
    _real_reset: bool,
    _interp_reset: bool,
) {
}

#[cfg(target_os = "tvos")]
fn frame_gpu_stats() -> (u64, u64, u64) {
    let (mut count, mut sum_ns, mut max_ns) = (0u64, 0u64, 0u64);
    // SAFETY: the out pointers are valid stack references; the bridge drains its lock-free raw-frame GPU gauge.
    unsafe {
        crate::render::framegen::ffi::avalanche_framegen_frame_take_gpu_stats(
            &mut count,
            &mut sum_ns,
            &mut max_ns,
        );
    }
    (count, sum_ns, max_ns)
}

#[cfg(not(target_os = "tvos"))]
fn frame_gpu_stats() -> (u64, u64, u64) {
    (0, 0, 0)
}

#[cfg(target_os = "tvos")]
fn stage_gpu_stats() -> [(u64, u64, u64); 3] {
    let (mut counts, mut sums, mut maxes) = ([0u64; 3], [0u64; 3], [0u64; 3]);
    // SAFETY: the out pointers are valid stack references; the bridge drains its per-stage GPU gauges.
    unsafe {
        crate::render::framegen::ffi::avalanche_framegen_take_stage_gpu_stats(
            counts.as_mut_ptr(),
            sums.as_mut_ptr(),
            maxes.as_mut_ptr(),
        );
    }
    [(counts[0], sums[0], maxes[0]), (counts[1], sums[1], maxes[1]), (counts[2], sums[2], maxes[2])]
}

#[cfg(not(target_os = "tvos"))]
fn stage_gpu_stats() -> [(u64, u64, u64); 3] {
    [(0, 0, 0); 3]
}

#[cfg(target_os = "tvos")]
#[allow(clippy::too_many_arguments)]
fn scaler_submit(
    queue: *mut c_void,
    scaler: usize,
    color: *mut c_void,
    depth: *mut c_void,
    motion: *mut c_void,
    output: *mut c_void,
    jitter: Vec2,
    reset: bool,
    scale: Vec2,
) {
    // SAFETY: every pointer is a live Metal object; the bridge encodes and commits the scaler on the queue.
    unsafe {
        crate::render::framegen::ffi::avalanche_framegen_temporal_scaler_submit(
            queue,
            scaler as *mut c_void,
            color,
            depth,
            motion,
            output,
            jitter.x,
            jitter.y,
            i32::from(reset),
            scale.x,
            scale.y,
        );
    }
}

#[cfg(not(target_os = "tvos"))]
#[allow(clippy::too_many_arguments)]
fn scaler_submit(
    _queue: *mut c_void,
    _scaler: usize,
    _color: *mut c_void,
    _depth: *mut c_void,
    _motion: *mut c_void,
    _output: *mut c_void,
    _jitter: Vec2,
    _reset: bool,
    _scale: Vec2,
) {
}

fn prepare(
    mode: Option<Res<UpscaleMode>>,
    sizes: Option<Res<MetalFxSizes>>,
    device: Res<RenderDevice>,
    support: Option<Res<FrameGenSupportState>>,
    mut gpu: ResMut<MetalFxGpu>,
    mut warned: Local<bool>,
    mut warned_interp: Local<bool>,
) {
    let fi = mode.as_deref().is_some_and(|m| m.is_interpolated());
    let active = mode.as_deref().is_some_and(|m| m.is_metalfx()) && sizes.as_ref().is_some_and(|s| s.active);
    if !active {
        if gpu.ready
            || gpu.real_ready
            || gpu.interp_ready
            || gpu.real_output.is_some()
            || gpu.interp_1080.is_some()
            || !gpu.first
        {
            info!("framegen: MetalFX prepare inactive (frame slots released)");
        }
        gpu.ready = false;
        gpu.real_ready = false;
        gpu.interp_ready = false;
        gpu.skipped_slow = false;
        gpu.upscale = false;
        gpu.real_output = None;
        gpu.interp_1080 = None;
        gpu.prev = None;
        gpu.first = true;
        return;
    }
    let Some(sizes) = sizes else { return };
    if sizes.scene.min_element() == 0 || sizes.output.min_element() == 0 {
        return;
    }
    let upscale = sizes.scene != sizes.output;
    let device_ptr: *mut c_void = {
        // SAFETY: Metal is the active backend on tvOS.
        #[cfg(target_os = "tvos")]
        unsafe {
            device
                .wgpu_device()
                .as_hal::<wgpu::hal::api::Metal>()
                .map_or(core::ptr::null_mut(), |d| d.raw_device_ptr())
        }
        #[cfg(not(target_os = "tvos"))]
        core::ptr::null_mut()
    };
    if device_ptr.is_null() {
        if !*warned {
            *warned = true;
            warn!("framegen: MetalFx prepare: no raw MTLDevice from wgpu-hal; MetalFX path unavailable");
        }
        if let Some(support) = support {
            support.fail();
        }
        return;
    }
    if gpu.output.as_ref().is_none_or(|o| o.size != sizes.output) {
        let previous = gpu.output.as_ref().map(|o| o.size);
        gpu.output = OutputTarget::new(&device, sizes.output);
        gpu.real_output = None;
        gpu.interp_1080 = None;
        gpu.ready = false;
        gpu.real_ready = false;
        gpu.interp_ready = false;
        gpu.skipped_slow = false;
        gpu.prev = None;
        gpu.first = true;
        info!(
            "framegen: MetalFX output target {} -> {}x{} (ready {})",
            previous.map_or_else(|| "none".to_string(), |s| format!("{}x{}", s.x, s.y)),
            sizes.output.x,
            sizes.output.y,
            gpu.output.is_some()
        );
    }
    let key = (sizes.scene, sizes.output);
    let need_scaler = !fi || upscale;
    if need_scaler && (gpu.scaler == 0 || gpu.scaler_key != Some(key)) {
        let replaced = gpu.scaler_key;
        if gpu.interp != 0 {
            interp_destroy(gpu.interp);
            gpu.interp = 0;
            gpu.interp_key = None;
        }
        if gpu.spatial != 0 {
            spatial_destroy(gpu.spatial);
            gpu.spatial = 0;
            gpu.spatial_key = None;
        }
        if gpu.scaler != 0 {
            scaler_destroy(gpu.scaler);
            gpu.scaler = 0;
        }
        let scaler = scaler_create(device_ptr, key.0, key.1);
        if scaler == 0 {
            if !*warned {
                *warned = true;
                warn!(
                    "framegen: MTLFXTemporalScaler creation failed for {}x{} -> {}x{}; falling back to the SDR path",
                    key.0.x, key.0.y, key.1.x, key.1.y
                );
            }
            if let Some(support) = support {
                support.fail();
            }
            return;
        }
        gpu.scaler = scaler;
        gpu.scaler_key = Some(key);
        gpu.first = true;
        gpu.ready = false;
        gpu.real_ready = false;
        gpu.interp_ready = false;
        gpu.skipped_slow = false;
        gpu.real_output = None;
        gpu.interp_1080 = None;
        gpu.prev = None;
        gpu.keep.clear();
        let usage = scaler_usage(gpu.scaler);
        info!(
            "framegen: temporal scaler created {}x{} -> {}x{} (was {}; frame {}; resets {}) usage color {:#x}, depth {:#x}, motion {:#x}, output {:#x}",
            key.0.x,
            key.0.y,
            key.1.x,
            key.1.y,
            replaced.map_or_else(|| "none".to_string(), |k| format!("{}x{} -> {}x{}", k.0.x, k.0.y, k.1.x, k.1.y)),
            gpu.frames,
            gpu.resets,
            usage.0,
            usage.1,
            usage.2,
            usage.3
        );
    } else if !need_scaler && gpu.scaler != 0 {
        scaler_destroy(gpu.scaler);
        gpu.scaler = 0;
        gpu.scaler_key = None;
        gpu.prev = None;
        gpu.first = true;
        gpu.real_ready = false;
        gpu.interp_ready = false;
        gpu.real_output = None;
        gpu.interp_1080 = None;
        info!(
            "framegen: native-resolution path {}x{} -> {}x{}: temporal scaler released (no upscaling; the TV upscales)",
            key.0.x, key.0.y, key.1.x, key.1.y
        );
    }
    gpu.upscale = upscale;
    if fi {
        if gpu.interp == 0 || gpu.interp_key != Some(sizes.scene) {
            if gpu.interp != 0 {
                interp_destroy(gpu.interp);
                gpu.interp = 0;
                gpu.interp_key = None;
            }
            let interp = interp_create(device_ptr, sizes.scene);
            if interp == 0 {
                if !*warned_interp {
                    *warned_interp = true;
                    warn!(
                        "framegen: MTLFXFrameInterpolator creation failed for {}x{}; falling back to the temporal scaler mode",
                        sizes.scene.x, sizes.scene.y
                    );
                }
                if let Some(support) = support.as_ref() {
                    support.fail_interpolator();
                }
            } else {
                gpu.interp = interp;
                gpu.interp_key = Some(sizes.scene);
                gpu.interp_ready = false;
                gpu.real_ready = false;
                gpu.prev = None;
                info!(
                    "framegen: frame interpolator created {}x{} -> {}x{} (upscaling: {}; frame {}; resets {})",
                    sizes.scene.x,
                    sizes.scene.y,
                    sizes.scene.x,
                    sizes.scene.y,
                    upscale,
                    gpu.frames,
                    gpu.resets
                );
            }
        }
        if upscale {
            if gpu.spatial == 0 || gpu.spatial_key != Some(key) {
                if gpu.spatial != 0 {
                    spatial_destroy(gpu.spatial);
                    gpu.spatial = 0;
                    gpu.spatial_key = None;
                }
                let spatial = spatial_create(device_ptr, key.0, key.1);
                if spatial == 0 {
                    if !*warned_interp {
                        *warned_interp = true;
                        warn!(
                            "framegen: MTLFXSpatialScaler creation failed for {}x{} -> {}x{}; falling back to the temporal scaler mode",
                            key.0.x, key.0.y, key.1.x, key.1.y
                        );
                    }
                    if let Some(support) = support.as_ref() {
                        support.fail_interpolator();
                    }
                } else {
                    gpu.spatial = spatial;
                    gpu.spatial_key = Some(key);
                    info!(
                        "framegen: spatial scaler created {}x{} -> {}x{} (linear, interpolated-frame upscale; frame {}; resets {})",
                        key.0.x, key.0.y, key.1.x, key.1.y, gpu.frames, gpu.resets
                    );
                }
            }
        } else if gpu.spatial != 0 {
            spatial_destroy(gpu.spatial);
            gpu.spatial = 0;
            gpu.spatial_key = None;
            info!("framegen: spatial scaler released (native resolution interpolation)");
        }
        if gpu.interp != 0 && (!upscale || gpu.spatial != 0) {
            if gpu.real_output.as_ref().is_none_or(|o| o.size != sizes.output) {
                gpu.real_output = OutputTarget::new(&device, sizes.output);
                gpu.real_ready = false;
                gpu.interp_ready = false;
                info!(
                    "framegen: real-frame {}x{} target (ready {})",
                    sizes.output.x,
                    sizes.output.y,
                    gpu.real_output.is_some()
                );
            }
            if gpu.interp_1080.as_ref().is_none_or(|o| o.size != sizes.scene) {
                gpu.interp_1080 = OutputTarget::new(&device, sizes.scene);
                gpu.interp_ready = false;
                info!(
                    "framegen: interpolated-frame {}x{} target (ready {})",
                    sizes.scene.x,
                    sizes.scene.y,
                    gpu.interp_1080.is_some()
                );
            }
        }
    } else {
        if gpu.interp != 0 {
            interp_destroy(gpu.interp);
            gpu.interp = 0;
            gpu.interp_key = None;
            gpu.interp_ready = false;
            info!("framegen: frame interpolator released (temporal scaler mode)");
        }
        if gpu.spatial != 0 {
            spatial_destroy(gpu.spatial);
            gpu.spatial = 0;
            gpu.spatial_key = None;
            info!("framegen: spatial scaler released (temporal scaler mode)");
        }
        if gpu.real_output.take().is_some() || gpu.interp_1080.take().is_some() {
            info!("framegen: frame interpolation targets released (temporal scaler mode)");
        }
        gpu.real_ready = false;
        gpu.interp_ready = false;
        gpu.skipped_slow = false;
    }
}
fn encode(
    mode: Option<Res<UpscaleMode>>,
    queue: Res<RenderQueue>,
    mut gpu: ResMut<MetalFxGpu>,
    pending: Res<MetalFxPendingJob>,
    mut profile: Option<ResMut<FrameGenProfile>>,
    mut warned: Local<bool>,
) {
    let started = Instant::now();
    let Some(mut job) = pending.take() else { return };
    let mode = mode.as_deref().copied().unwrap_or_default();
    if !mode.is_metalfx() {
        return;
    }
    let mut prof = profile.as_deref_mut();
    if mode.is_interpolated() {
        encode_interpolated(&mut gpu, job, &queue, &mut warned, prof.as_deref_mut());
        if let Some(p) = prof.as_deref_mut() {
            p.encode_ms = started.elapsed().as_secs_f32() * 1000.0;
        }
        return;
    }
    if gpu.scaler == 0 {
        if !*warned {
            *warned = true;
            warn!("framegen: MetalFX encode skipped: the temporal scaler is not created");
        }
        return;
    }
    let output_size = gpu.output.as_ref().filter(|o| o.size == job.output_size).map(|o| o.size);
    let Some(output_size) = output_size else {
        if !*warned {
            *warned = true;
            warn!(
                "framegen: MetalFX encode skipped: output target missing or {}x{} differs from the job's {}x{}",
                gpu.output.as_ref().map_or(UVec2::ZERO, |o| o.size).x,
                gpu.output.as_ref().map_or(UVec2::ZERO, |o| o.size).y,
                job.output_size.x,
                job.output_size.y
            );
        }
        return;
    };
    let queue_ptr = raw_queue(&queue);
    if queue_ptr.is_null() {
        if !*warned {
            *warned = true;
            warn!("framegen: MetalFX encode skipped: no raw MTLCommandQueue from wgpu-hal");
        }
        return;
    }
    let (Some(color), Some(depth), Some(motion)) = (job.color.take(), job.depth.take(), job.motion.take()) else {
        if !*warned {
            *warned = true;
            warn!("framegen: MetalFX encode skipped: the job has no color/depth/motion texture");
        }
        return;
    };
    let (color_ptr, depth_ptr, motion_ptr, output_ptr) = (
        raw_texture(&color),
        raw_texture(&depth),
        raw_texture(&motion),
        gpu.output.as_ref().map_or(core::ptr::null_mut(), |o| raw_texture(&o.texture)),
    );
    if color_ptr.is_null() || depth_ptr.is_null() || motion_ptr.is_null() || output_ptr.is_null() {
        if !*warned {
            *warned = true;
            warn!(
                "framegen: MetalFX encode skipped: raw MTLTexture pointer missing (color {}, depth {}, motion {}, output {})",
                color_ptr.is_null(),
                depth_ptr.is_null(),
                motion_ptr.is_null(),
                output_ptr.is_null()
            );
        }
        return;
    }
    let mut reasons: Vec<&'static str> = Vec::new();
    if job.reset {
        reasons.push("requested");
    }
    if gpu.first {
        reasons.push("first frame");
    } else if let Some(prev) = gpu.prev.as_ref() {
        if let Some(reason) = prev.discontinuity_reason(&job.view) {
            reasons.push(reason);
        }
    } else {
        reasons.push("no previous view");
    }
    let reset = !reasons.is_empty();
    gpu.first = false;
    gpu.frames += 1;
    let log_now = reset || gpu.frames <= 3 || gpu.frames.is_multiple_of(300);
    let profiling = prof.is_some();
    let (scaler_cmds, scaler_sum_ns, scaler_max_ns) =
        if log_now || profiling { scaler_gpu_stats() } else { (0, 0, 0) };
    let scaler_avg_ms = if scaler_cmds > 0 { scaler_sum_ns as f64 / scaler_cmds as f64 * 1e-6 } else { 0.0 };
    let scaler_max_ms = scaler_max_ns as f64 * 1e-6;
    if let Some(p) = prof.as_deref_mut() {
        p.reset = reasons.join(" + ");
        p.raw_gpu_ms = scaler_max_ms as f32;
        let stages = stage_gpu_stats();
        for (i, (_, _, max_ns)) in stages.iter().enumerate() {
            p.stage_ms[i] = *max_ns as f32 * 1e-6;
        }
    }
    if reset {
        gpu.resets += 1;
        info!(
            "framegen: temporal reset #{} on frame {} ({}): input {}x{} -> {}x{}, jitter ({:.2}, {:.2}), motion scale ({:.0}, {:.0}); MetalFX GPU {} cmds, avg {:.2} ms, max {:.2} ms",
            gpu.resets,
            gpu.frames,
            reasons.join(" + "),
            job.input_size.x,
            job.input_size.y,
            output_size.x,
            output_size.y,
            job.jitter.x,
            job.jitter.y,
            -(job.input_size.x as f32),
            -(job.input_size.y as f32),
            scaler_cmds,
            scaler_avg_ms,
            scaler_max_ms
        );
    } else if log_now {
        info!(
            "framegen: temporal encode frame {} ({} resets so far): input {}x{} -> {}x{}, jitter ({:.2}, {:.2}); MetalFX GPU {} cmds, avg {:.2} ms, max {:.2} ms",
            gpu.frames,
            gpu.resets,
            job.input_size.x,
            job.input_size.y,
            output_size.x,
            output_size.y,
            job.jitter.x,
            job.jitter.y,
            scaler_cmds,
            scaler_avg_ms,
            scaler_max_ms
        );
    }
    // Bevy's motion vectors are `(current - previous)` in UV space (y down); MetalFX wants the offset to the
    // previous pixel in input pixels, so the sign flips and the UV delta scales by the input size.
    let scale = Vec2::new(-(job.input_size.x as f32), -(job.input_size.y as f32));
    scaler_submit(
        queue_ptr, gpu.scaler, color_ptr, depth_ptr, motion_ptr, output_ptr, job.jitter, reset, scale,
    );
    gpu.prev = Some(job.view);
    gpu.keep = vec![color, depth, motion];
    gpu.ready = true;
}

fn encode_interpolated(
    gpu: &mut MetalFxGpu,
    mut job: MetalFxJob,
    queue: &RenderQueue,
    warned: &mut bool,
    mut profile: Option<&mut FrameGenProfile>,
) {
    let need_upscale = gpu.upscale;
    if gpu.interp == 0 || (need_upscale && (gpu.spatial == 0 || gpu.scaler == 0)) {
        if !*warned {
            *warned = true;
            warn!(
                "framegen: frame interpolation encode skipped: interpolator missing or upscaler unavailable (upscale {})",
                need_upscale
            );
        }
        return;
    }
    let output_size = gpu.output.as_ref().filter(|o| o.size == job.output_size).map(|o| o.size);
    let Some(output_size) = output_size else {
        if !*warned {
            *warned = true;
            warn!("framegen: frame interpolation encode skipped: the output target is missing or resized");
        }
        return;
    };
    let input_size = job.input_size;
    let targets_ready = gpu.real_output.as_ref().is_some_and(|o| o.size == output_size)
        && gpu.interp_1080.as_ref().is_some_and(|o| o.size == input_size);
    if !targets_ready {
        if !*warned {
            *warned = true;
            warn!(
                "framegen: frame interpolation encode skipped: targets missing or resized (real {}, interp {}, input {}x{}, output {}x{})",
                gpu.real_output.as_ref().is_some_and(|o| o.size == output_size),
                gpu.interp_1080.as_ref().is_some_and(|o| o.size == input_size),
                input_size.x,
                input_size.y,
                output_size.x,
                output_size.y
            );
        }
        return;
    }
    let queue_ptr = raw_queue(queue);
    if queue_ptr.is_null() {
        if !*warned {
            *warned = true;
            warn!("framegen: frame interpolation encode skipped: no raw MTLCommandQueue from wgpu-hal");
        }
        return;
    }
    let (Some(color), Some(depth), Some(motion)) = (job.color.take(), job.depth.take(), job.motion.take()) else {
        if !*warned {
            *warned = true;
            warn!("framegen: frame interpolation encode skipped: the job has no color/depth/motion texture");
        }
        return;
    };
    let real_out_ptr =
        gpu.real_output.as_ref().map_or(core::ptr::null_mut(), |o| raw_texture(&o.texture));
    let interp_1080_ptr =
        gpu.interp_1080.as_ref().map_or(core::ptr::null_mut(), |o| raw_texture(&o.texture));
    let spatial_out_ptr = if need_upscale {
        gpu.output.as_ref().map_or(core::ptr::null_mut(), |o| raw_texture(&o.texture))
    } else {
        core::ptr::null_mut()
    };
    let color_ptr = raw_texture(&color);
    let depth_ptr = raw_texture(&depth);
    let motion_ptr = raw_texture(&motion);
    if color_ptr.is_null()
        || depth_ptr.is_null()
        || motion_ptr.is_null()
        || real_out_ptr.is_null()
        || interp_1080_ptr.is_null()
        || (need_upscale && spatial_out_ptr.is_null())
    {
        if !*warned {
            *warned = true;
            warn!(
                "framegen: frame interpolation encode skipped: raw MTLTexture pointer missing (color {}, depth {}, motion {}, real {}, interp {}, output {})",
                color_ptr.is_null(),
                depth_ptr.is_null(),
                motion_ptr.is_null(),
                real_out_ptr.is_null(),
                interp_1080_ptr.is_null(),
                spatial_out_ptr.is_null()
            );
        }
        return;
    }
    let scale = Vec2::new(-(input_size.x as f32), -(input_size.y as f32));
    let mut real_reasons: Vec<&'static str> = Vec::new();
    if job.reset {
        real_reasons.push("requested");
    }
    if gpu.first {
        real_reasons.push("first frame");
    }
    if let Some(previous) = gpu.prev.as_ref() {
        if let Some(reason) = previous.discontinuity_reason(&job.view) {
            real_reasons.push(reason);
        }
    } else if !gpu.first {
        real_reasons.push("no previous view");
    }
    let real_reset = !real_reasons.is_empty();
    let submit_real_only = |gpu: &MetalFxGpu| {
        if need_upscale {
            scaler_submit(
                queue_ptr,
                gpu.scaler,
                color_ptr,
                depth_ptr,
                motion_ptr,
                real_out_ptr,
                job.jitter,
                real_reset,
                scale,
            );
        } else {
            frame_submit(
                queue_ptr,
                0,
                0,
                0,
                color_ptr,
                depth_ptr,
                motion_ptr,
                real_out_ptr,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                job.delta_secs,
                &job.view,
                job.jitter,
                scale,
                real_reset,
                false,
            );
        }
    };
    if !gpu.real_ready {
        submit_real_only(gpu);
        gpu.real_ready = true;
        gpu.interp_ready = false;
        gpu.skipped_slow = false;
        gpu.first = false;
        gpu.ready = false;
        gpu.prev = Some(job.view);
        gpu.keep = vec![color, depth, motion];
        info!(
            "framegen: frame interpolation first heavy frame: real {}x{} -> {}x{} (upscale {}; reset {}); no interpolated frame yet",
            input_size.x, input_size.y, output_size.x, output_size.y, need_upscale, real_reset
        );
        return;
    }
    if job.delta_secs > 0.05 {
        submit_real_only(gpu);
        gpu.real_ready = true;
        gpu.interp_ready = false;
        gpu.first = false;
        gpu.ready = false;
        gpu.prev = Some(job.view);
        gpu.keep = vec![color, depth, motion];
        if !gpu.skipped_slow {
            gpu.skipped_slow = true;
            info!(
                "framegen: frame interpolation skipped on a slow frame (dt {:.4} s > 0.05 s): real {}x{} -> {}x{} only (upscale {})",
                job.delta_secs, input_size.x, input_size.y, output_size.x, output_size.y, need_upscale
            );
        }
        return;
    }
    gpu.skipped_slow = false;
    let mut reasons = real_reasons;
    if !gpu.interp_ready {
        reasons.push("first interpolation");
    }
    let reset = !reasons.is_empty();
    gpu.first = false;
    gpu.frames += 1;
    let log_now = reset || gpu.frames <= 3 || gpu.frames.is_multiple_of(300);
    let profiling = profile.is_some();
    let (raw_cmds, raw_sum_ns, raw_max_ns) =
        if log_now || profiling { frame_gpu_stats() } else { (0, 0, 0) };
    let raw_avg_ms = if raw_cmds > 0 { raw_sum_ns as f64 / raw_cmds as f64 * 1e-6 } else { 0.0 };
    let raw_max_ms = raw_max_ns as f64 * 1e-6;
    if let Some(p) = profile.as_deref_mut() {
        p.reset = reasons.join(" + ");
        p.raw_gpu_ms = raw_max_ms as f32;
        let stages = stage_gpu_stats();
        for (i, (_, _, max_ns)) in stages.iter().enumerate() {
            p.stage_ms[i] = *max_ns as f32 * 1e-6;
        }
    }
    if reset {
        gpu.resets += 1;
        info!(
            "framegen: interpolated reset #{} on frame {} ({}): real {}x{} -> {}x{} + interpolated {}x{} -> {}x{} (upscale {}), dt {:.4} s, jitter ({:.2}, {:.2}), motion scale ({:.0}, {:.0}); raw MetalFX GPU {} cmds avg {:.2} max {:.2} ms",
            gpu.resets,
            gpu.frames,
            reasons.join(" + "),
            input_size.x,
            input_size.y,
            output_size.x,
            output_size.y,
            input_size.x,
            input_size.y,
            output_size.x,
            output_size.y,
            need_upscale,
            job.delta_secs,
            job.jitter.x,
            job.jitter.y,
            scale.x,
            scale.y,
            raw_cmds,
            raw_avg_ms,
            raw_max_ms
        );
    } else if log_now {
        info!(
            "framegen: interpolated encode frame {} ({} resets so far): real {}x{} -> {}x{} + interpolated {}x{} -> {}x{} (upscale {}), dt {:.4} s, jitter ({:.2}, {:.2}); raw MetalFX GPU {} cmds avg {:.2} max {:.2} ms",
            gpu.frames,
            gpu.resets,
            input_size.x,
            input_size.y,
            output_size.x,
            output_size.y,
            input_size.x,
            input_size.y,
            output_size.x,
            output_size.y,
            need_upscale,
            job.delta_secs,
            job.jitter.x,
            job.jitter.y,
            raw_cmds,
            raw_avg_ms,
            raw_max_ms
        );
    }
    frame_submit(
        queue_ptr,
        if need_upscale { gpu.scaler } else { 0 },
        gpu.interp,
        if need_upscale { gpu.spatial } else { 0 },
        color_ptr,
        depth_ptr,
        motion_ptr,
        real_out_ptr,
        interp_1080_ptr,
        spatial_out_ptr,
        job.delta_secs,
        &job.view,
        job.jitter,
        scale,
        real_reset,
        reset,
    );
    gpu.real_ready = true;
    gpu.interp_ready = true;
    gpu.ready = false;
    gpu.prev = Some(job.view);
    gpu.keep = vec![color, depth, motion];
}
#[derive(SystemParam)]
struct PresentProfile<'w> {
    sizes: Option<Res<'w, MetalFxSizes>>,
    profile: Option<ResMut<'w, FrameGenProfile>>,
}

#[derive(Default)]
struct PresentLog {
    waiting: bool,
    ts_logged: bool,
    real_logged: bool,
    interp_logged: bool,
    warned_ui: bool,
    warned_format: bool,
}

#[allow(clippy::too_many_arguments)]
fn present(
    view: ViewQuery<&ViewTarget, With<MetalFxPresentCamera>>,
    mode: Option<Res<UpscaleMode>>,
    cadence: Option<Res<crate::render::framegen::FrameCadence>>,
    mut report: PresentProfile,
    gpu: Option<Res<MetalFxGpu>>,
    ui: Option<Res<crate::ui::gpu::UiGpu>>,
    edr: Option<Res<EdrConfig>>,
    fade: Option<Res<ScreenFade>>,
    pipelines: Option<Res<MetalFxPresentPipelines>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    cache: Res<PipelineCache>,
    mut uniform: ResMut<MetalFxPresentUniform>,
    mut binds: Local<BindGroupCache>,
    mut log: Local<PresentLog>,
    mut ctx: RenderContext,
) {
    let started = Instant::now();
    let mode = mode.as_deref().copied().unwrap_or_default();
    if !mode.is_metalfx() {
        return;
    }
    let (Some(gpu), Some(pipelines)) = (gpu, pipelines) else { return };
    let fi = mode.is_interpolated();
    let cadence = cadence.as_deref().copied().unwrap_or_default();
    let (scene_view, scene_size, source) = if fi {
        if cadence.heavy {
            match gpu.real_output.as_ref().filter(|_| gpu.real_ready) {
                Some(real) => (&real.view, real.size, "real heavy"),
                None => {
                    if !log.waiting {
                        log.waiting = true;
                        info!(
                            "framegen: FI present waiting on a heavy tick for the previous 4K real frame (real {}, interp {}, frame {})",
                            gpu.real_ready,
                            gpu.interp_ready,
                            gpu.frames
                        );
                    }
                    return;
                }
            }
        } else if gpu.interp_ready {
            let interpolated = if gpu.upscale { gpu.output.as_ref() } else { gpu.interp_1080.as_ref() };
            match interpolated {
                Some(output) => (&output.view, output.size, "interpolated light"),
                None => return,
            }
        } else if gpu.real_ready {
            match gpu.real_output.as_ref() {
                Some(real) => (&real.view, real.size, "real light fallback"),
                None => return,
            }
        } else {
            if !log.waiting {
                log.waiting = true;
                info!(
                    "framegen: FI present waiting on a light tick for the first 4K frame (real {}, interp {}, frame {})",
                    gpu.real_ready,
                    gpu.interp_ready,
                    gpu.frames
                );
            }
            return;
        }
    } else {
        if gpu.scaler == 0 || !gpu.ready {
            if !log.waiting {
                log.waiting = true;
                info!(
                    "framegen: MetalFX present waiting (scaler {}, output {}, ready {})",
                    gpu.scaler != 0,
                    gpu.output.as_ref().is_some_and(|o| o.size != UVec2::ZERO),
                    gpu.ready
                );
            }
            return;
        }
        match gpu.output.as_ref() {
            Some(output) => (&output.view, output.size, "temporal scaler"),
            None => return,
        }
    };
    let Some((ui_view, ui_size)) = ui.as_ref().and_then(|u| u.target_color()) else {
        if !log.warned_ui {
            log.warned_ui = true;
            warn!("framegen: MetalFX present skipped: no isolated UI target from UiGpu");
        }
        return;
    };
    let Some(pipeline) = cache.get_render_pipeline(pipelines.pipeline).cloned() else { return };
    let target = view.into_inner();
    if target.main_texture_format() != TextureFormat::Rgba16Float {
        if !log.warned_format {
            log.warned_format = true;
            warn!(
                "framegen: MetalFX present skipped: target format {:?} is not Rgba16Float",
                target.main_texture_format()
            );
        }
        return;
    }
    let cfg = edr.as_deref().copied().unwrap_or_default();
    let params = cfg.params(crate::render::edr::headroom());
    let fade = fade.as_deref().copied().unwrap_or_default();
    log.waiting = false;
    let newly = match source {
        "temporal scaler" => {
            let first = !log.ts_logged;
            log.ts_logged = true;
            first
        }
        "interpolated light" => {
            let first = !log.interp_logged;
            log.interp_logged = true;
            first
        }
        _ => {
            let first = !log.real_logged;
            log.real_logged = true;
            first
        }
    };
    if newly {
        info!(
            "framegen: MetalFX present drawing {} ({}x{}) + isolated UI {}x{} (heavy {}, frame {}, paper_white {:.2}, headroom {:.2}, fade {:.2} grey {:.2})",
            source,
            scene_size.x,
            scene_size.y,
            ui_size.x,
            ui_size.y,
            cadence.heavy,
            gpu.frames,
            params.paper_white,
            params.headroom,
            fade.alpha,
            fade.grey
        );
    }
    if trace_enabled() {
        info!(
            "framegen trace: present source={source} heavy={} cadence_frame={} encode_frames={} real_ready={} interp_ready={} scene={}x{}",
            cadence.heavy,
            cadence.count,
            gpu.frames,
            gpu.real_ready,
            gpu.interp_ready,
            scene_size.x,
            scene_size.y
        );
    }
    uniform.0.write(
        &device,
        &queue,
        "ssx_metalfx_present",
        &MetalFxPresentParams {
            paper_white: params.paper_white,
            headroom: params.headroom,
            fade_alpha: fade.alpha,
            fade_grey: fade.grey,
        },
    );
    let layout = cache.get_bind_group_layout(&pipelines.layout);
    binds.next_frame();
    let group = binds.get(
        &device,
        "ssx_metalfx_present",
        &layout,
        &BindGroupEntries::sequential((scene_view, &pipelines.sampler, ui_view, &uniform.0)),
    );
    let post = target.post_process_write();
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("ssx_metalfx_present"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations { load: LoadOp::Clear(LinearRgba::BLACK.into()), store: StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&pipeline);
    pass.set_bind_group(0, &group, &[]);
    pass.draw(0..3, 0..1);
    if let Some(p) = report.profile.as_deref_mut() {
        let now = Instant::now();
        let interval = p
            .last_present
            .map_or(0.0, |last| now.duration_since(last).as_secs_f32() * 1000.0);
        p.last_present = Some(now);
        p.frame += 1;
        p.present_ms = started.elapsed().as_secs_f32() * 1000.0;
        let t = CLOCK.get_or_init(Instant::now).elapsed().as_secs_f32();
        let drawable = report.sizes.as_ref().map_or(scene_size, |s| s.output);
        let render = report.sizes.as_ref().map_or(scene_size, |s| s.scene);
        let reset = if p.reset.is_empty() { "-".to_string() } else { p.reset.clone() };
        let _ = writeln!(
            p.out,
            "{t:.3}\t{}\t{source}\t{}\t{}\t{}\t{}\t{}\t{interval:.3}\t{:.3}\t{:.3}\t{:.3}\t{:.3}\t{:.3}\t{reset}\t{:.3}\t{:.3}\t{:.3}",
            p.frame,
            cadence.heavy,
            drawable.x,
            drawable.y,
            render.x,
            render.y,
            last_acquire_ms(),
            p.encode_ms,
            p.present_ms,
            crate::render::thermal::gpu_ms(),
            p.raw_gpu_ms,
            p.stage_ms[0],
            p.stage_ms[1],
            p.stage_ms[2]
        );
        let _ = p.out.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_cut_resets_temporal_history_and_small_motion_does_not() {
        let mut a = ViewState { fov: 58.0, near: 0.5, far: 8000.0, aspect: 16.0 / 9.0, ..Default::default() };
        a.world_from_view = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0));
        let mut b = a;
        b.world_from_view = Mat4::from_translation(Vec3::new(1.1, 2.0, 3.0));
        assert!(!a.discontinuity(&b));
        b.world_from_view = Mat4::from_translation(Vec3::new(100.0, 2.0, 3.0));
        assert!(a.discontinuity(&b));
        let mut c = a;
        c.fov = 68.0;
        assert!(!a.discontinuity(&c), "a smooth FOV animation does not reset history");
        c.fov = 90.0;
        assert!(a.discontinuity(&c));
    }
}
