//! The 2D front-end `edr_encode` pass: converts the code-space destination (front end, globe, movie camera) to linear
//! Display P3 scaled by `paper_white`, so the isolated linear `Rgba16Float` UI composite sits on a linear base.

use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::core_pipeline::{Core2d, Core2dSystems, FullscreenShader};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::render_resource::binding_types::{texture_2d, uniform_buffer};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::ViewTarget;
use bevy::render::{RenderApp, RenderStartup};
use bevy::shader::Shader;

use crate::render::buffers::QueuedUniform;
use crate::render::edr::{EdrConfig, EdrParams};

#[derive(Component, Clone, Copy, Default, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct EdrSource;

#[derive(Resource)]
struct EdrEncodeGpu {
    layout: BindGroupLayoutDescriptor,
    pipeline: CachedRenderPipelineId,
    uniform: QueuedUniform<EdrParams>,
}

pub(super) fn build(app: &mut App) {
    app.add_plugins(ExtractComponentPlugin::<EdrSource>::default());
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app
        .add_systems(RenderStartup, init)
        .add_systems(
            Core2d,
            edr_encode
                .in_set(Core2dSystems::PostProcess)
                .after(tonemapping)
                .after(bevy::ui_render::render_pass::ui_pass)
                .after(crate::ui::globe::GlobeSystems)
                .before(crate::ui::UiPassSystems),
        );
}

fn init(
    mut commands: Commands,
    assets: Res<AssetServer>,
    fullscreen: Res<FullscreenShader>,
    cache: Res<PipelineCache>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "ssx_edr_encode",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                uniform_buffer::<EdrParams>(false),
            ),
        ),
    );
    let shader = assets.load::<Shader>("embedded://ssx_bevy/render/post/edr_encode.wesl");
    let pipeline = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("ssx_edr_encode".into()),
        layout: vec![layout.clone()],
        vertex: fullscreen.to_vertex_state(),
        fragment: Some(FragmentState {
            shader,
            entry_point: Some("edr_encode_pass".into()),
            targets: vec![Some(ColorTargetState {
                format: TextureFormat::Rgba16Float,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        ..default()
    });
    commands.insert_resource(EdrEncodeGpu { layout, pipeline, uniform: QueuedUniform::default() });
}

fn edr_encode(
    view: ViewQuery<&ViewTarget, With<EdrSource>>,
    gpu: Option<ResMut<EdrEncodeGpu>>,
    edr: Option<Res<EdrConfig>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let Some(mut gpu) = gpu else { return };
    if !crate::render::edr::enabled() {
        return;
    }
    let target = view.into_inner();
    if target.main_texture_format() != TextureFormat::Rgba16Float {
        return;
    }
    let Some(pipeline) = cache.get_render_pipeline(gpu.pipeline).cloned() else { return };
    let cfg = edr.as_deref().copied().unwrap_or_default();
    let params = cfg.params(crate::render::edr::headroom());
    gpu.uniform.write(&device, &queue, "ssx_edr_encode", &params);
    let post = target.post_process_write();
    let layout = cache.get_bind_group_layout(&gpu.layout);
    let bind = device.create_bind_group(
        "ssx_edr_encode",
        &layout,
        &BindGroupEntries::sequential((post.source, &gpu.uniform)),
    );
    super::render::fullscreen_pass(&mut ctx, "ssx_edr_encode", post.destination, &pipeline, &bind);
}

impl Default for EdrEncodeGpu {
    fn default() -> Self {
        EdrEncodeGpu {
            layout: BindGroupLayoutDescriptor::new("ssx_edr_encode", &[]),
            pipeline: CachedRenderPipelineId::INVALID,
            uniform: QueuedUniform::default(),
        }
    }
}
