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
pub(crate) struct Retarget;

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
    let interpolated = mode.as_ref().is_some_and(|m| m.is_interpolated());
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
            active: metalfx_mode && !level.is_empty() && (interpolated || size.is_some()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::change_detection::DetectChanges;
    use bevy::window::PrimaryWindow;

    fn display_state(render_height: Option<u32>) -> DisplayState {
        let settings = DisplaySettings { render_height, ..default() };
        DisplayState {
            settings: settings.clone(),
            kept: settings,
            keeper: None,
            physical: false,
            follow_focus: false,
            notes: Vec::new(),
            applied: None,
            waited: 0,
            backend: None,
            suspended: false,
            changed_at: 0.0,
            requests: Vec::new(),
            steps: super::super::surface::SurfaceSteps::default(),
            surface_wait: 0,
        }
    }

    #[test]
    fn a_retargeted_camera_refreshes_its_projection_while_the_metal_fx_ui_camera_stays_on_the_window() {
        let mut app = App::new();
        app.insert_resource(Assets::<Image>::default())
            .insert_resource(RenderScale::off())
            .insert_resource(display_state(None))
            .add_systems(Update, follow);
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        let level = app
            .world_mut()
            .spawn((Camera3d::default(), crate::render::post::GamePostCamera, Projection::default()))
            .id();
        let ui = app
            .world_mut()
            .spawn((Camera2d, crate::render::framegen::MetalFxUiCamera, Projection::default()))
            .id();

        app.update();
        let before_level = app.world().entity(level).get_ref::<Projection>().unwrap().last_changed();
        let before_ui = app.world().entity(ui).get_ref::<Projection>().unwrap().last_changed();

        app.world_mut().resource_mut::<DisplayState>().settings.render_height = Some(480);
        app.update();

        let w = app.world();
        let level_target = w.entity(level).get::<RenderTarget>();
        assert!(matches!(level_target, Some(RenderTarget::Image(_))), "the level camera follows the scaled image");
        assert_ne!(w.entity(level).get_ref::<Projection>().unwrap().last_changed(), before_level);
        let ui_target = w.entity(ui).get::<RenderTarget>();
        assert!(
            matches!(ui_target, Some(RenderTarget::Window(WindowRef::Primary))),
            "the MetalFX UI camera stays on the 1080p window"
        );
        assert_eq!(w.entity(ui).get_ref::<Projection>().unwrap().last_changed(), before_ui);
        let scale = w.resource::<RenderScale>();
        assert_eq!(scale.size, UVec2::new(853, 480));
        assert_eq!(w.resource::<Assets<Image>>().get(&scale.image).map(Image::size), Some(UVec2::new(853, 480)));
    }

    #[test]
    fn metalfx_activates_only_for_a_downscale_or_frame_interpolation() {
        let mut app = App::new();
        app.insert_resource(Assets::<Image>::default())
            .insert_resource(RenderScale::off())
            .insert_resource(display_state(None))
            .insert_resource(crate::render::post::UpscaleMode::MetalFxTemporal)
            .insert_resource(crate::render::framegen::MetalFxSizes::default())
            .add_systems(Update, follow);
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        app.world_mut().spawn((Camera3d::default(), crate::render::post::GamePostCamera, Projection::default()));

        app.update();
        let sizes = *app.world().resource::<crate::render::framegen::MetalFxSizes>();
        assert!(!sizes.active, "native 1080p temporal-scaler mode presents directly, without the MetalFX path");
        assert_eq!(sizes.scene, UVec2::new(1280, 720));
        assert_eq!(sizes.output, UVec2::new(1280, 720));

        app.world_mut().resource_mut::<DisplayState>().settings.render_height = Some(480);
        app.update();
        let sizes = *app.world().resource::<crate::render::framegen::MetalFxSizes>();
        assert!(sizes.active, "a downscale activates the temporal-scaler path");
        assert_eq!(sizes.scene, UVec2::new(853, 480));
        assert_eq!(sizes.output, UVec2::new(1280, 720));

        app.world_mut().resource_mut::<DisplayState>().settings.render_height = None;
        *app.world_mut().resource_mut::<crate::render::post::UpscaleMode>()
            = crate::render::post::UpscaleMode::MetalFxTemporalInterpolated;
        app.update();
        let sizes = *app.world().resource::<crate::render::framegen::MetalFxSizes>();
        assert!(sizes.active, "frame interpolation runs the MetalFX path even without upscaling");
        assert_eq!(sizes.scene, sizes.output);
    }
}
