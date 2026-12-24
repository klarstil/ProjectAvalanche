use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{Camera, Camera2d, ClearColorConfig, RenderTarget};
use bevy::image::{Image, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::view::Tonemapping;
use bevy::window::{PrimaryWindow, WindowRef};
use ssx_assets::display::{DisplaySettings, render_size};

use super::DisplayState;
use crate::render::post::fsr::ScaledScene;

const PRESENT_LAYER: usize = 9;
const PRESENT_ORDER: isize = 1000;

#[derive(Resource)]
pub struct RenderScale {
    pub image: Handle<Image>,
    pub size: UVec2,
    pub enabled: bool,
    logged: Option<(Option<UVec2>, UVec2)>,
}

#[cfg(test)]
impl RenderScale {
    pub(super) fn off() -> RenderScale {
        RenderScale { image: Handle::default(), size: UVec2::ONE, enabled: false, logged: None }
    }
}

#[derive(Component)]
struct PresentCamera;

#[derive(Component)]
struct PresentSprite;

#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Retarget;

pub(super) fn register(app: &mut App, display: &DisplaySettings, window: (u32, u32)) {
    let size = render_size(window, display.render_height).map_or(UVec2::ONE, |(w, h)| UVec2::new(w, h));
    let image = app.world_mut().resource_mut::<Assets<Image>>().add(target_image(size));
    app.world_mut().spawn((
        Sprite { image: image.clone(), custom_size: Some(Vec2::ONE), ..default() },
        Visibility::Hidden,
        RenderLayers::layer(PRESENT_LAYER),
        PresentSprite,
    ));
    app.world_mut().spawn((
        Camera2d,
        Camera {
            order: PRESENT_ORDER,
            clear_color: ClearColorConfig::Custom(Color::BLACK),
            is_active: false,
            ..default()
        },
        Tonemapping::None,
        Msaa::Off,
        RenderLayers::layer(PRESENT_LAYER),
        PresentCamera,
    ));
    app.insert_resource(RenderScale { image, size, enabled: false, logged: None })
        .add_systems(Update, follow.in_set(Retarget));
}

fn target_image(size: UVec2) -> Image {
    let extent = Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 };
    let format = if crate::render::edr::enabled() { TextureFormat::Rgba16Float } else { TextureFormat::Rgba8UnormSrgb };
    let mut image = Image::new_uninit(extent, TextureDimension::D2, format, RenderAssetUsages::RENDER_WORLD);
    image.texture_descriptor.usage =
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_SRC;
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        ..default()
    });
    image
}

type FollowingTargets = (
    Without<PresentCamera>,
    Without<ScaledScene>,
    Without<crate::model_view::ModelViewCamera>,
    Without<crate::render::framegen::MetalFxPresentCamera>,
    // The MetalFX isolated UI camera renders the 60 Hz UI texture at the 1080p output, not the 900p scene height.
    Without<crate::render::framegen::MetalFxUiCamera>,
);

fn follow(
    windows: Query<&Window, With<PrimaryWindow>>,
    display: Res<DisplayState>,
    thermal: Option<Res<crate::render::thermal::ThermalGovernor>>,
    mode: Option<Res<crate::render::post::UpscaleMode>>,
    level: Query<(), With<crate::render::post::GamePostCamera>>,
    sizes: Option<ResMut<crate::render::framegen::MetalFxSizes>>,
    mut scale: ResMut<RenderScale>,
    mut images: ResMut<Assets<Image>>,
    mut targets: Query<(&mut RenderTarget, &mut Projection), FollowingTargets>,
    mut present: Query<&mut Camera, With<PresentCamera>>,
    mut sprites: Query<(&mut Sprite, &mut Visibility), With<PresentSprite>>,
    mut active_height: Option<ResMut<crate::render::thermal::ActiveRenderHeight>>,
    mut logged_window: Local<bool>,
) {
    let Ok(window) = windows.single() else { return };
    let physical = window.physical_size();
    if !*logged_window {
        *logged_window = true;
        let logical = window.size();
        info!(
            "display: window physical {}x{}, logical {}x{}, scale factor {:.2}",
            physical.x,
            physical.y,
            logical.x,
            logical.y,
            window.scale_factor()
        );
    }
    // tvOS renders and presents at 1080p and lets the TV upscale to 4K; only the MetalFX path may drop to 900p and
    // upscale back to 1080p under the thermal governor while still pacing at 60 Hz. Desktop keeps its configured
    // render height.
    let metalfx_mode = mode.as_ref().is_some_and(|m| m.is_metalfx());
    let render_height = if cfg!(target_os = "tvos") {
        let native_cap = (physical.y != 1080).then_some(1080u32);
        if metalfx_mode {
            match thermal.as_ref() {
                Some(t) if t.scale_step() > 0 => Some(t.render_height().min(1080)),
                _ => native_cap,
            }
        } else {
            native_cap
        }
    } else {
        match thermal.as_ref() {
            Some(t) if t.scale_step() > 0 => {
                Some(display.settings.render_height.unwrap_or(1080).min(t.render_height()))
            }
            _ => display.settings.render_height,
        }
    };
    let size = render_size((physical.x, physical.y), render_height).map(|(w, h)| UVec2::new(w, h));
    if let Some(a) = active_height.as_deref_mut() {
        let actual = size.map_or(physical.y, |s| s.y);
        if a.0 != actual {
            a.0 = actual;
        }
    }
    let mut replaced = None;
    if let Some(size) = size
        && size != scale.size
    {
        replaced = Some(std::mem::replace(&mut scale.image, images.add(target_image(size))));
        scale.size = size;
    }
    let enabled = size.is_some();
    if scale.logged != Some((size, physical)) {
        scale.logged = Some((size, physical));
        match (size, render_height) {
            (Some(s), Some(h)) => info!(
                "display: the frame is rendered at {}x{} and scaled to the window's {}x{} (render height {h})",
                s.x, s.y, physical.x, physical.y
            ),
            _ => info!("display: the frame is rendered at the window's own resolution ({}x{})", physical.x, physical.y),
        }
    }
    scale.enabled = enabled;
    let metalfx = enabled && mode.as_ref().is_some_and(|m| m.is_metalfx()) && !level.is_empty();
    if let Some(mut sizes) = sizes {
        let next = crate::render::framegen::MetalFxSizes {
            scene: size.unwrap_or(UVec2::new(physical.x, physical.y)),
            output: UVec2::new(physical.x, physical.y),
            active: mode.as_ref().is_some_and(|m| m.is_metalfx()) && !level.is_empty(),
        };
        if *sizes != next {
            *sizes = next;
        }
    }
    let target = if enabled {
        RenderTarget::Image(scale.image.clone().into())
    } else {
        RenderTarget::Window(WindowRef::Primary)
    };
    for (mut current, mut projection) in &mut targets {
        if !same_target(&current, &target) {
            *current = target.clone();
            // Bevy's camera_system only refreshes a camera's target size when its projection looks changed (or the
            // new image's asset event is seen). Touch the projection so every retargeted camera picks up the new
            // RenderScale image this frame; otherwise the UI camera keeps the old target size while its view target
            // is shared with the level camera, and a 3-D pass pairs a 900p color target with a 1080p depth target.
            projection.set_changed();
        }
    }
    let present_active = enabled && !metalfx;
    if let Ok(mut camera) = present.single_mut()
        && camera.is_active != present_active
    {
        camera.is_active = present_active;
    }
    if let Ok((mut sprite, mut visibility)) = sprites.single_mut() {
        if replaced.is_some() {
            sprite.image = scale.image.clone();
        }
        let wanted = if present_active { Visibility::Visible } else { Visibility::Hidden };
        if *visibility != wanted {
            *visibility = wanted;
        }
        if enabled {
            let whole = Some(window.size());
            if sprite.custom_size != whole {
                sprite.custom_size = whole;
            }
        }
    }
    if let Some(old) = replaced {
        images.remove(&old);
    }
}

fn same_target(a: &RenderTarget, b: &RenderTarget) -> bool {
    match (a, b) {
        (RenderTarget::Window(WindowRef::Primary), RenderTarget::Window(WindowRef::Primary)) => true,
        (RenderTarget::Window(WindowRef::Entity(a)), RenderTarget::Window(WindowRef::Entity(b))) => a == b,
        (RenderTarget::Image(a), RenderTarget::Image(b)) => a == b,
        _ => false,
    }
}
