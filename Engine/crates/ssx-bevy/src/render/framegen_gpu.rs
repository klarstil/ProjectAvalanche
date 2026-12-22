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

use bevy::app::SubApp;
use bevy::core_pipeline::tonemapping::tonemapping;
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
    output: Option<OutputTarget>,
    prev: Option<ViewState>,
    first: bool,
    ready: bool,
    keep: Option<(Texture, Texture, Texture)>,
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
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_SRC,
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

    fn discontinuity(&self, other: &ViewState) -> bool {
        let (_, q0, t0) = self.world_from_view.to_scale_rotation_translation();
        let (_, q1, t1) = other.world_from_view.to_scale_rotation_translation();
        t0.distance(t1) > 25.0
            || q0.angle_between(q1) > 30.0_f32.to_radians()
            || (self.fov - other.fov).abs() > 1.0
            || (self.near - other.near).abs() > self.near.max(1.0) * 0.25
            || (self.far - other.far).abs() > self.far.max(1.0) * 0.25
            || (self.aspect - other.aspect).abs() > 0.01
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
        reset,
    });
}

pub(crate) fn build(render: &mut SubApp) {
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
) {
    let active = mode.as_deref().is_some_and(|m| m.is_metalfx()) && sizes.as_ref().is_some_and(|s| s.active);
    if !active {
        gpu.ready = false;
        return;
    }
    let Some(sizes) = sizes else { return };
    if sizes.scene.min_element() == 0 || sizes.output.min_element() == 0 {
        return;
    }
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
        if let Some(support) = support {
            support.fail();
        }
        return;
    }
    if gpu.output.as_ref().is_none_or(|o| o.size != sizes.output) {
        gpu.output = OutputTarget::new(&device, sizes.output);
        gpu.ready = false;
        gpu.prev = None;
    }
    let key = (sizes.scene, sizes.output);
    if gpu.scaler == 0 || gpu.scaler_key != Some(key) {
        if gpu.scaler != 0 {
            scaler_destroy(gpu.scaler);
            gpu.scaler = 0;
        }
        let scaler = scaler_create(device_ptr, key.0, key.1);
        if scaler == 0 {
            if !*warned {
                *warned = true;
                warn!("framegen: MTLFXTemporalScaler creation failed; falling back to the SDR path");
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
        gpu.prev = None;
        gpu.keep = None;
        let usage = scaler_usage(gpu.scaler);
        info!(
            "framegen: temporal scaler {}x{} -> {}x{} (usage color {:#x}, depth {:#x}, motion {:#x}, output {:#x})",
            key.0.x, key.0.y, key.1.x, key.1.y, usage.0, usage.1, usage.2, usage.3
        );
    }
}

fn encode(
    mode: Option<Res<UpscaleMode>>,
    queue: Res<RenderQueue>,
    mut gpu: ResMut<MetalFxGpu>,
    pending: Res<MetalFxPendingJob>,
) {
    let Some(mut job) = pending.take() else { return };
    if !mode.is_some_and(|m| m.is_metalfx()) || gpu.scaler == 0 {
        return;
    }
    let Some(output) = gpu.output.as_ref().filter(|o| o.size == job.output_size) else { return };
    let queue_ptr = raw_queue(&queue);
    if queue_ptr.is_null() {
        return;
    }
    let (Some(color), Some(depth), Some(motion)) = (job.color.take(), job.depth.take(), job.motion.take()) else {
        return;
    };
    let (color_ptr, depth_ptr, motion_ptr, output_ptr) = (
        raw_texture(&color),
        raw_texture(&depth),
        raw_texture(&motion),
        raw_texture(&output.texture),
    );
    if color_ptr.is_null() || depth_ptr.is_null() || motion_ptr.is_null() || output_ptr.is_null() {
        return;
    }
    let cut = gpu.prev.as_ref().is_none_or(|p| p.discontinuity(&job.view));
    let reset = job.reset || gpu.first || cut;
    gpu.first = false;
    // Bevy's motion vectors are `(current - previous)` in UV space (y down); MetalFX wants the offset to the
    // previous pixel in input pixels, so the sign flips and the UV delta scales by the input size.
    let scale = Vec2::new(-(job.input_size.x as f32), -(job.input_size.y as f32));
    scaler_submit(
        queue_ptr, gpu.scaler, color_ptr, depth_ptr, motion_ptr, output_ptr, job.jitter, reset, scale,
    );
    gpu.prev = Some(job.view);
    gpu.keep = Some((color, depth, motion));
    gpu.ready = true;
}

#[allow(clippy::too_many_arguments)]
fn present(
    view: ViewQuery<&ViewTarget, With<MetalFxPresentCamera>>,
    mode: Option<Res<UpscaleMode>>,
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
    mut ctx: RenderContext,
) {
    if !mode.is_some_and(|m| m.is_metalfx()) {
        return;
    }
    let (Some(gpu), Some(pipelines)) = (gpu, pipelines) else { return };
    if gpu.scaler == 0 || !gpu.ready {
        return;
    }
    let Some(output) = gpu.output.as_ref() else { return };
    let Some((ui_view, _)) = ui.as_ref().and_then(|u| u.target_color()) else { return };
    let Some(pipeline) = cache.get_render_pipeline(pipelines.pipeline).cloned() else { return };
    let target = view.into_inner();
    if target.main_texture_format() != TextureFormat::Rgba16Float {
        return;
    }
    let cfg = edr.as_deref().copied().unwrap_or_default();
    let params = cfg.params(crate::render::edr::headroom());
    let fade = fade.as_deref().copied().unwrap_or_default();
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
        &BindGroupEntries::sequential((&output.view, &pipelines.sampler, ui_view, &uniform.0)),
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
        c.fov = 70.0;
        assert!(a.discontinuity(&c));
    }
}
