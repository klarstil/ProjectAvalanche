//! Project Avalanche tvOS MetalFX frame-generation configuration and capability probe (PR-3).
//!
//! The bridge (`Engine/platform/tvos/src/framegen.m`) wraps `MTLFXFrameInterpolator` and `MTLFXTemporalScaler`
//! (tvOS 27.2+). This module probes support at render startup, chooses the frame-generation configuration from the
//! environment (`SSX_FRAMEGEN=0|1`, `SSX_FRAMEGEN_RENDER_HEIGHT`), and exposes the state the render path will use.
//! Everything is behind a runtime capability with the SDR 60 Hz path as the fallback; on a fixed clock (recording,
//! benchmark, screenshots) frame generation is off.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use bevy::camera::CameraOutputMode;
use bevy::prelude::*;
use bevy::render::camera::TemporalJitter;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::ShaderType;
#[cfg(any(target_os = "macos", target_os = "tvos"))]
use bevy::render::renderer::RenderDevice;
use bevy::render::{RenderApp, RenderStartup};
use bevy::time::{Real, Virtual};

use crate::render::post::{GamePostCamera, UpscaleMode};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameGenSupport {
    pub temporal_scaler: bool,
    pub frame_interpolator: bool,
    pub metal4_fx: bool,
}

impl FrameGenSupport {
    pub fn any(self) -> bool {
        self.temporal_scaler || self.frame_interpolator
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameGenSetting {
    Off,
    Auto,
    On,
}

#[derive(Resource, Clone, Copy, Debug)]
pub struct FrameGenConfig {
    pub setting: FrameGenSetting,
    pub render_height: u32,
    pub fixed_clock: bool,
}

impl Default for FrameGenConfig {
    fn default() -> Self {
        let setting = match std::env::var("SSX_FRAMEGEN").ok().map(|v| v.trim().to_ascii_lowercase()) {
            Some(v) if matches!(v.as_str(), "0" | "off" | "false") => FrameGenSetting::Off,
            Some(v) if matches!(v.as_str(), "1" | "on" | "true") => FrameGenSetting::On,
            _ => FrameGenSetting::Auto,
        };
        let render_height = std::env::var("SSX_FRAMEGEN_RENDER_HEIGHT")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|h| (540..=2160).contains(h))
            .unwrap_or(1080);
        FrameGenConfig { setting, render_height, fixed_clock: false }
    }
}

impl FrameGenConfig {
    /// The frame generator runs when supported, permitted and on a free-running clock. In `auto` (the default),
    /// frame interpolation is enabled whenever the interpolator is supported; `SSX_FRAMEGEN=0` disables it and
    /// `SSX_FRAMEGEN=1` forces the supported path.
    pub fn enabled(self, support: FrameGenSupport) -> bool {
        if self.fixed_clock || !support.frame_interpolator {
            return false;
        }
        match self.setting {
            FrameGenSetting::On | FrameGenSetting::Auto => support.any(),
            FrameGenSetting::Off => false,
        }
    }
}

#[derive(Resource, Clone, Debug, Default)]
pub struct FrameGenState {
    pub config: FrameGenConfig,
    support: Arc<OnceLock<FrameGenSupport>>,
    failure: Arc<AtomicBool>,
    interp_failure: Arc<AtomicBool>,
}

impl FrameGenState {
    pub fn support(&self) -> FrameGenSupport {
        self.support.get().copied().unwrap_or_default()
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled(self.support())
    }

    pub fn resolved(&self) -> bool {
        self.support.get().is_some()
    }

    pub fn failed(&self) -> bool {
        self.failure.load(Ordering::Acquire)
    }

    pub fn interp_failed(&self) -> bool {
        self.interp_failure.load(Ordering::Acquire)
    }

    /// The active mode of the MetalFX path. Output is capped at 1080p (the TV upscales to 4K); at native 1080p the
    /// render path skips the temporal/spatial scalers, while a 900p fallback upscales to 1080p. FSR is unchanged.
    pub fn active_upscale(&self, requested: UpscaleMode, edr_enabled: bool) -> UpscaleMode {
        match requested {
            UpscaleMode::Off => UpscaleMode::Off,
            UpscaleMode::Fsr => UpscaleMode::Fsr,
            UpscaleMode::MetalFxTemporal => {
                if !self.resolved() || self.failed() || !edr_enabled || !self.support().temporal_scaler {
                    return UpscaleMode::Off;
                }
                UpscaleMode::MetalFxTemporal
            }
            UpscaleMode::MetalFxTemporalInterpolated => {
                let support = self.support();
                if !self.resolved() || self.failed() || !edr_enabled {
                    return UpscaleMode::Off;
                }
                if support.frame_interpolator && self.config.enabled(support) && !self.interp_failed() {
                    return UpscaleMode::MetalFxTemporalInterpolated;
                }
                if support.temporal_scaler { UpscaleMode::MetalFxTemporal } else { UpscaleMode::Off }
            }
        }
    }
}

/// The upscale mode named by `SSX_UPSCALE`, before runtime fallback.
#[derive(Resource, Clone, Copy, Debug)]
pub struct UpscaleRequest(pub UpscaleMode);

/// The render sizes of the MetalFX path: the scene target (render height) and the present output (the window).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct MetalFxSizes {
    pub scene: UVec2,
    pub output: UVec2,
    pub active: bool,
}

impl MetalFxSizes {
    /// Whether the MetalFX path is actually driving this frame (not merely selected): at the native output size it
    /// is inactive and the ordinary scene/present cameras and UI compositing stay in charge.
    pub(crate) fn active(mode: Option<&UpscaleMode>, sizes: Option<&MetalFxSizes>) -> bool {
        mode.is_some_and(|m| m.is_metalfx()) && sizes.is_some_and(|s| s.active)
    }
}

/// A one-frame request to reset MetalFX temporal history (camera cut, stage change, resize, display switch).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct FrameGenReset(pub bool);

/// The 60 Hz 4K present camera of the MetalFX path (`framegen_gpu::present` draws the scaled scene, UI and fade).
#[derive(Component, Clone, Copy, Default, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct MetalFxPresentCamera;

/// The 60 Hz 2-D UI camera of the MetalFX path: it owns `ui::UiCamera` while a level is active, draws the isolated
/// UI texture every tick (also on frame-generation light ticks) and writes no scene.
#[derive(Component, Clone, Copy, Default, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct MetalFxUiCamera;

/// The deterministic 30 Hz render / 60 Hz presentation cadence. `heavy` alternates every update (the level camera
/// renders a new scene on heavy ticks and the interpolated frame is presented on light ticks), independent of Bevy's
/// fixed-step accumulation so a hitch cannot produce consecutive heavy frames. `interpolate` is false while the game
/// is paused (`heavy` is then true every tick). Outside frame interpolation `heavy` is always true.
#[derive(Resource, Clone, Copy, Debug, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct FrameCadence {
    pub heavy: bool,
    pub count: u64,
    pub delta_secs: f32,
    pub active: bool,
    pub interpolate: bool,
    phase: u8,
    since_heavy: f32,
}

impl Default for FrameCadence {
    fn default() -> Self {
        FrameCadence {
            heavy: true,
            count: 0,
            delta_secs: 1.0 / 30.0,
            active: false,
            interpolate: false,
            phase: 0,
            since_heavy: 0.0,
        }
    }
}

/// MetalFX present uniform (`render/post/metalfx_present.wgsl`).
#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
pub struct MetalFxPresentParams {
    pub paper_white: f32,
    pub headroom: f32,
    pub fade_alpha: f32,
    pub fade_grey: f32,
}

pub struct FrameGenPlugin {
    pub fixed_clock: bool,
}

impl Plugin for FrameGenPlugin {
    fn build(&self, app: &mut App) {
        let mut config = FrameGenConfig::default();
        config.fixed_clock = self.fixed_clock;
        let support = Arc::new(OnceLock::new());
        let failure = Arc::new(AtomicBool::new(false));
        let interp_failure = Arc::new(AtomicBool::new(false));
        let state = FrameGenState {
            config,
            support: Arc::clone(&support),
            failure: Arc::clone(&failure),
            interp_failure: Arc::clone(&interp_failure),
        };
        let render_support = support;
        let render_interp_failure = interp_failure.clone();
        let requested = app.world().get_resource::<UpscaleMode>().copied().unwrap_or_else(UpscaleMode::from_env);
        app.init_resource::<FrameGenState>();
        app.insert_resource(state);
        app.insert_resource(UpscaleRequest(requested));
        app.insert_resource(FrameGenReset::default());
        app.insert_resource(MetalFxSizes::default());
        app.insert_resource(FrameCadence::default());
        if requested.is_metalfx() {
            app.insert_resource(UpscaleMode::Off);
        }
        app.add_plugins((
            ExtractResourcePlugin::<MetalFxSizes>::default(),
            ExtractResourcePlugin::<FrameGenReset>::default(),
            ExtractResourcePlugin::<FrameCadence>::default(),
            ExtractComponentPlugin::<MetalFxPresentCamera>::default(),
            ExtractComponentPlugin::<MetalFxUiCamera>::default(),
        ));
        app.add_systems(Startup, (spawn_metalfx_present_camera, spawn_metalfx_ui_camera))
            .add_systems(PreUpdate, resolve_upscale)
            .add_systems(
                Update,
                (follow_cadence, follow_fi_camera, follow_jitter, follow_ui_camera, follow_present_camera)
                    .chain()
                    .after(crate::shell::game_mode::Retarget),
            );
        let Some(render) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render
            .insert_resource(FrameGenSupportState {
                support: render_support,
                failure,
                interp_failure: render_interp_failure,
            })
            .add_systems(RenderStartup, probe_support);
        crate::render::framegen_gpu::build(render);
    }
}

fn resolve_upscale(
    mut mode: ResMut<UpscaleMode>,
    request: Res<UpscaleRequest>,
    state: Res<FrameGenState>,
    mut reported: Local<Option<(UpscaleMode, UpscaleMode)>>,
) {
    if !state.resolved() {
        return;
    }
    let wanted = state.active_upscale(request.0, crate::render::edr::enabled());
    if *mode != wanted {
        *mode = wanted;
    }
    let report = (request.0, wanted);
    if *reported != Some(report) {
        *reported = Some(report);
        if request.0.is_metalfx() || wanted.is_metalfx() {
            info!(
                "framegen: upscale requested {} -> active {} (MetalFX scaler {}, interpolator {}, Metal 4 FX {})",
                request.0.name(),
                wanted.name(),
                state.support().temporal_scaler,
                state.support().frame_interpolator,
                state.support().metal4_fx
            );
        }
    }
}

fn halton(index: u32, base: u32) -> f32 {
    let (mut f, mut r, mut i) = (1.0f32, 0.0f32, index);
    while i > 0 {
        f /= base as f32;
        r += f * (i % base) as f32;
        i /= base;
    }
    r
}

/// The MetalFX subpixel jitter for frame `index` (1-based), in input pixels, in `[-0.5, 0.5)` (Halton 2, 3).
pub fn jitter_offset(index: u32) -> Vec2 {
    Vec2::new(halton(index, 2) - 0.5, halton(index, 3) - 0.5)
}

/// MetalFX's `jitterOffsetX/Y` is the image-space pixel shift applied to the rendered frame, while Bevy's
/// `TemporalJitter::offset` shifts the projection frustum (the image moves the opposite way).
pub fn metal_jitter(offset: Vec2) -> Vec2 {
    -offset
}

fn follow_jitter(
    mode: Option<Res<UpscaleMode>>,
    sizes: Option<Res<MetalFxSizes>>,
    cadence: Option<Res<FrameCadence>>,
    mut cameras: Query<(Entity, Option<&mut TemporalJitter>), With<GamePostCamera>>,
    mut commands: Commands,
    mut count: Local<u32>,
) {
    let active = mode.is_some_and(|m| m.is_metalfx()) && sizes.as_ref().is_some_and(|s| s.active);
    if active {
        if cadence.as_ref().is_none_or(|c| c.heavy) {
            *count = count.wrapping_add(1).max(1);
        }
        let offset = jitter_offset(*count);
        for (entity, jitter) in &mut cameras {
            match jitter {
                Some(mut jitter) => jitter.offset = offset,
                None => {
                    commands.entity(entity).insert(TemporalJitter { offset });
                }
            }
        }
    } else {
        *count = 0;
        for (entity, jitter) in &mut cameras {
            if jitter.is_some() {
                commands.entity(entity).remove::<TemporalJitter>();
            }
        }
    }
}

fn step_cadence(cadence: FrameCadence, fi: bool, paused: bool, dt: f32) -> FrameCadence {
    if !fi {
        return FrameCadence {
            heavy: true,
            count: cadence.count + 1,
            delta_secs: 1.0 / 60.0,
            active: false,
            interpolate: false,
            phase: 0,
            since_heavy: 0.0,
        };
    }
    let started = !cadence.active;
    let heavy = paused || cadence.phase % 2 == 0;
    let mut since_heavy = cadence.since_heavy + dt;
    let delta_secs =
        if heavy { if started || since_heavy <= 0.0 { 1.0 / 30.0 } else { since_heavy } } else { cadence.delta_secs };
    if heavy {
        since_heavy = 0.0;
    }
    FrameCadence {
        heavy,
        count: cadence.count + 1,
        delta_secs,
        active: true,
        interpolate: !paused,
        phase: if paused { 0 } else { cadence.phase.wrapping_add(1) },
        since_heavy,
    }
}

fn follow_cadence(
    mode: Option<Res<UpscaleMode>>,
    real: Option<Res<Time<Real>>>,
    virtual_time: Option<Res<Time<Virtual>>>,
    mut cadence: ResMut<FrameCadence>,
) {
    let fi = mode.is_some_and(|m| m.is_interpolated());
    let paused = virtual_time.as_ref().is_some_and(|v| v.is_paused() || v.relative_speed() == 0.0);
    let dt = real.as_ref().map_or(1.0 / 60.0, |t| t.delta_secs()).clamp(0.0, 0.5);
    let next = step_cadence(*cadence, fi, paused, dt);
    if *cadence != next {
        *cadence = next;
    }
}

fn follow_fi_camera(
    mode: Option<Res<UpscaleMode>>,
    cadence: Res<FrameCadence>,
    mut cameras: Query<&mut Camera, With<GamePostCamera>>,
) {
    let light = mode.is_some_and(|m| m.is_interpolated()) && !cadence.heavy;
    for mut camera in &mut cameras {
        if camera.is_active != !light {
            camera.is_active = !light;
        }
    }
}

fn follow_ui_camera(
    mut commands: Commands,
    mode: Option<Res<UpscaleMode>>,
    sizes: Option<Res<MetalFxSizes>>,
    levels: Query<(Entity, Has<crate::ui::UiCamera>), With<GamePostCamera>>,
    mut ui_cams: Query<(Entity, &mut Camera, Has<crate::ui::UiCamera>), With<MetalFxUiCamera>>,
) {
    let active = mode.is_some_and(|m| m.is_metalfx())
        && sizes.as_ref().is_some_and(|s| s.active)
        && !levels.is_empty();
    let level = levels.iter().next();
    for (ui_entity, mut camera, ui_has) in &mut ui_cams {
        if camera.is_active != active {
            camera.is_active = active;
        }
        match (active, level) {
            (true, Some((level_entity, level_ui))) => {
                if !ui_has {
                    commands.entity(ui_entity).insert(crate::ui::UiCamera);
                }
                if level_ui {
                    commands.entity(level_entity).remove::<crate::ui::UiCamera>();
                }
            }
            (false, level) => {
                if ui_has {
                    commands.entity(ui_entity).remove::<crate::ui::UiCamera>();
                }
                if let Some((level_entity, level_ui)) = level
                    && !level_ui
                {
                    commands.entity(level_entity).insert(crate::ui::UiCamera);
                }
            }
            (true, None) => {}
        }
    }
}

fn follow_present_camera(
    mode: Option<Res<UpscaleMode>>,
    sizes: Option<Res<MetalFxSizes>>,
    level: Query<(), With<GamePostCamera>>,
    mut cameras: Query<&mut Camera, With<MetalFxPresentCamera>>,
    mut logged: Local<Option<bool>>,
) {
    let active = mode.is_some_and(|m| m.is_metalfx())
        && sizes.as_ref().is_some_and(|s| s.active)
        && !level.is_empty();
    if *logged != Some(active) {
        let previous = *logged;
        *logged = Some(active);
        if active {
            info!("framegen: MetalFX present camera active (level camera present)");
        } else if previous == Some(true) {
            info!("framegen: MetalFX present camera inactive (no level camera)");
        }
    }
    for mut camera in &mut cameras {
        if camera.is_active != active {
            camera.is_active = active;
        }
    }
}

fn spawn_metalfx_present_camera(mut commands: Commands, existing: Query<(), With<MetalFxPresentCamera>>) {
    if !existing.is_empty() {
        return;
    }
    commands.spawn((
        Camera2d,
        Camera {
            order: 1001,
            clear_color: bevy::camera::ClearColorConfig::Custom(Color::BLACK),
            is_active: false,
            ..default()
        },
        bevy::core_pipeline::tonemapping::Tonemapping::None,
        Msaa::Off,
        MetalFxPresentCamera,
    ));
}

fn spawn_metalfx_ui_camera(mut commands: Commands, existing: Query<(), With<MetalFxUiCamera>>) {
    if !existing.is_empty() {
        return;
    }
    commands.spawn((
        Camera2d,
        Camera {
            order: 100,
            clear_color: bevy::camera::ClearColorConfig::None,
            output_mode: CameraOutputMode::Skip,
            is_active: false,
            ..default()
        },
        bevy::core_pipeline::tonemapping::Tonemapping::None,
        Msaa::Off,
        MetalFxUiCamera,
    ));
}

#[derive(Resource)]
pub(crate) struct FrameGenSupportState {
    support: Arc<OnceLock<FrameGenSupport>>,
    failure: Arc<AtomicBool>,
    interp_failure: Arc<AtomicBool>,
}

impl FrameGenSupportState {
    /// The render path could not create or use the MetalFX objects: the main world drops the MetalFX mode back to the
    /// fallback (`active_upscale` reads `failed`).
    pub(crate) fn fail(&self) {
        self.failure.store(true, Ordering::Release);
    }

    /// The frame interpolator could not be created or used: the main world falls back from interpolated to the
    /// temporal-scaler-only mode.
    pub(crate) fn fail_interpolator(&self) {
        self.interp_failure.store(true, Ordering::Release);
    }
}

#[cfg(any(target_os = "macos", target_os = "tvos"))]
fn probe_support(device: Res<RenderDevice>, state: Res<FrameGenSupportState>) {
    // SAFETY: `as_hal` is Metal on tvOS; `raw_device_ptr` is the live MTLDevice object pointer.
    let support = unsafe {
        device
            .wgpu_device()
            .as_hal::<wgpu::hal::api::Metal>()
            .map(|device| {
                let raw = ffi::avalanche_framegen_supports(device.raw_device_ptr());
                FrameGenSupport {
                    temporal_scaler: raw.temporal_scaler != 0,
                    frame_interpolator: raw.frame_interpolator != 0,
                    metal4_fx: raw.metal4_fx != 0,
                }
            })
            .unwrap_or_default()
    };
    let _ = state.support.set(support);
    info!(
        "framegen: MetalFX temporal scaler {}, frame interpolator {}, Metal 4 FX {}",
        support.temporal_scaler, support.frame_interpolator, support.metal4_fx
    );
}

#[cfg(not(any(target_os = "macos", target_os = "tvos")))]
fn probe_support(state: Res<FrameGenSupportState>) {
    let _ = state.support.set(FrameGenSupport::default());
}

#[cfg(any(target_os = "macos", target_os = "tvos"))]
pub(crate) mod ffi {
    use core::ffi::c_void;

    #[repr(C)]
    pub struct AvalancheMetalFxSupport {
        pub temporal_scaler: i32,
        pub frame_interpolator: i32,
        pub metal4_fx: i32,
    }

    unsafe extern "C" {
        pub fn avalanche_framegen_supports(device: *mut c_void) -> AvalancheMetalFxSupport;
        pub fn avalanche_framegen_temporal_scaler_create(
            device: *mut c_void,
            input_width: i32,
            input_height: i32,
            output_width: i32,
            output_height: i32,
            color_format: i32,
            depth_format: i32,
            motion_format: i32,
        ) -> *mut c_void;
        pub fn avalanche_framegen_temporal_scaler_destroy(scaler: *mut c_void);
        pub fn avalanche_framegen_temporal_scaler_submit(
            queue: *mut c_void,
            scaler: *mut c_void,
            color: *mut c_void,
            depth: *mut c_void,
            motion: *mut c_void,
            output: *mut c_void,
            jitter_x: f32,
            jitter_y: f32,
            reset: i32,
            motion_scale_x: f32,
            motion_scale_y: f32,
        );
        pub fn avalanche_framegen_temporal_scaler_usage(
            scaler: *mut c_void,
            color: *mut u64,
            depth: *mut u64,
            motion: *mut u64,
            output: *mut u64,
        );
        pub fn avalanche_framegen_temporal_scaler_take_gpu_stats(count: *mut u64, sum_ns: *mut u64, max_ns: *mut u64);
        pub fn avalanche_framegen_interpolator_create(
            device: *mut c_void,
            input_width: i32,
            input_height: i32,
            output_width: i32,
            output_height: i32,
            color_format: i32,
            output_format: i32,
            depth_format: i32,
            motion_format: i32,
            ui_format: i32,
            requires_prev_color: i32,
        ) -> *mut c_void;
        pub fn avalanche_framegen_interpolator_destroy(interp: *mut c_void);
        #[allow(clippy::too_many_arguments)]
        pub fn avalanche_framegen_frame_submit(
            queue: *mut c_void,
            temporal: *mut c_void,
            color: *mut c_void,
            prev_color: *mut c_void,
            depth: *mut c_void,
            motion: *mut c_void,
            real_output: *mut c_void,
            jitter_x: f32,
            jitter_y: f32,
            temporal_reset: i32,
            motion_scale_x: f32,
            motion_scale_y: f32,
            interp: *mut c_void,
            interp_output: *mut c_void,
            delta_time: f32,
            near_plane: f32,
            far_plane: f32,
            fov_degrees: f32,
            aspect: f32,
            interp_reset: i32,
            spatial: *mut c_void,
            spatial_output: *mut c_void,
        );
        pub fn avalanche_framegen_frame_take_gpu_stats(count: *mut u64, sum_ns: *mut u64, max_ns: *mut u64);
        pub fn avalanche_framegen_take_stage_gpu_stats(counts: *mut u64, sums: *mut u64, maxes: *mut u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(support: Option<FrameGenSupport>, setting: FrameGenSetting, fixed_clock: bool) -> FrameGenState {
        let support_cell = Arc::new(OnceLock::new());
        if let Some(s) = support {
            let _ = support_cell.set(s);
        }
        FrameGenState {
            config: FrameGenConfig { setting, render_height: 1080, fixed_clock },
            support: support_cell,
            failure: Arc::new(AtomicBool::new(false)),
            interp_failure: Arc::new(AtomicBool::new(false)),
        }
    }

    #[test]
    fn frame_generation_follows_the_capability_and_the_clock() {
        let support = FrameGenSupport { temporal_scaler: true, frame_interpolator: true, metal4_fx: false };
        let temporal_only = FrameGenSupport { temporal_scaler: true, frame_interpolator: false, metal4_fx: false };
        let mut cfg = FrameGenConfig { setting: FrameGenSetting::On, render_height: 1080, fixed_clock: false };
        assert!(cfg.enabled(support));
        cfg.fixed_clock = true;
        assert!(!cfg.enabled(support));
        cfg.fixed_clock = false;
        cfg.setting = FrameGenSetting::Auto;
        assert!(cfg.enabled(support), "auto enables frame generation when the interpolator is supported");
        assert!(!cfg.enabled(temporal_only), "frame interpolation still needs the interpolator");
        cfg.setting = FrameGenSetting::Off;
        assert!(!cfg.enabled(support));
        cfg.setting = FrameGenSetting::On;
        assert!(!cfg.enabled(FrameGenSupport::default()));
    }

    #[test]
    fn the_active_upscale_falls_back_without_the_probe_or_edr() {
        let temporal_only = FrameGenSupport { temporal_scaler: true, frame_interpolator: false, metal4_fx: true };
        let interp_only = FrameGenSupport { temporal_scaler: false, frame_interpolator: true, metal4_fx: true };
        let both = FrameGenSupport { temporal_scaler: true, frame_interpolator: true, metal4_fx: true };
        for requested in [UpscaleMode::MetalFxTemporal, UpscaleMode::MetalFxTemporalInterpolated] {
            assert_eq!(state(None, FrameGenSetting::On, false).active_upscale(requested, true), UpscaleMode::Off);
        }
        let unresolved = state(None, FrameGenSetting::On, false);
        assert_eq!(unresolved.active_upscale(UpscaleMode::Off, true), UpscaleMode::Off);
        assert_eq!(unresolved.active_upscale(UpscaleMode::Fsr, true), UpscaleMode::Fsr);
        assert_eq!(
            state(Some(temporal_only), FrameGenSetting::On, false).active_upscale(UpscaleMode::MetalFxTemporal, true),
            UpscaleMode::MetalFxTemporal
        );
        assert_eq!(
            state(Some(temporal_only), FrameGenSetting::On, false).active_upscale(UpscaleMode::MetalFxTemporal, false),
            UpscaleMode::Off
        );
        assert_eq!(
            state(Some(temporal_only), FrameGenSetting::On, false)
                .active_upscale(UpscaleMode::MetalFxTemporalInterpolated, true),
            UpscaleMode::MetalFxTemporal,
            "no interpolator: temporal scaler only"
        );
        assert_eq!(
            state(Some(interp_only), FrameGenSetting::On, false)
                .active_upscale(UpscaleMode::MetalFxTemporalInterpolated, true),
            UpscaleMode::MetalFxTemporalInterpolated,
            "native 1080p interpolation needs no temporal scaler"
        );
        assert_eq!(
            state(Some(both), FrameGenSetting::On, false)
                .active_upscale(UpscaleMode::MetalFxTemporalInterpolated, true),
            UpscaleMode::MetalFxTemporalInterpolated
        );
        assert_eq!(
            state(Some(both), FrameGenSetting::Auto, false)
                .active_upscale(UpscaleMode::MetalFxTemporalInterpolated, true),
            UpscaleMode::MetalFxTemporalInterpolated,
            "the default auto setting enables frame interpolation when supported"
        );
        assert_eq!(
            state(Some(both), FrameGenSetting::Off, false)
                .active_upscale(UpscaleMode::MetalFxTemporalInterpolated, true),
            UpscaleMode::MetalFxTemporal,
            "SSX_FRAMEGEN=0 disables frame interpolation"
        );
        let failed = state(Some(both), FrameGenSetting::On, false);
        failed.failure.store(true, Ordering::Release);
        assert_eq!(failed.active_upscale(UpscaleMode::MetalFxTemporal, true), UpscaleMode::Off);
        let interp_failed = state(Some(both), FrameGenSetting::On, false);
        interp_failed.interp_failure.store(true, Ordering::Release);
        assert_eq!(
            interp_failed.active_upscale(UpscaleMode::MetalFxTemporalInterpolated, true),
            UpscaleMode::MetalFxTemporal,
            "a failed interpolator falls back to the temporal scaler"
        );
    }

    #[test]
    fn the_metalfx_output_is_active_only_while_the_scaler_path_runs() {
        let inactive = MetalFxSizes { scene: UVec2::new(1920, 1080), output: UVec2::new(1920, 1080), active: false };
        let active = MetalFxSizes { scene: UVec2::new(1600, 900), output: UVec2::new(1920, 1080), active: true };
        assert!(!MetalFxSizes::active(Some(&UpscaleMode::MetalFxTemporal), None));
        assert!(!MetalFxSizes::active(Some(&UpscaleMode::MetalFxTemporal), Some(&inactive)));
        assert!(!MetalFxSizes::active(Some(&UpscaleMode::Off), Some(&active)));
        assert!(MetalFxSizes::active(Some(&UpscaleMode::MetalFxTemporal), Some(&active)));
        assert!(MetalFxSizes::active(Some(&UpscaleMode::MetalFxTemporalInterpolated), Some(&active)));
    }

    #[test]
    fn the_jitter_is_a_subpixel_halton_sequence() {
        let first = jitter_offset(1);
        let second = jitter_offset(2);
        assert_ne!(first, second);
        for i in 1..=16 {
            let j = jitter_offset(i);
            assert!((-0.5..0.5).contains(&j.x) && (-0.5..0.5).contains(&j.y), "{i}: {j}");
        }
        // Halton(1, 2) = 0.5 → 0.0; Halton(1, 3) = 1/3 → -1/6.
        assert!((first.x).abs() < 1e-6 && (first.y + 1.0 / 6.0).abs() < 1e-6);
        assert_eq!(metal_jitter(first), -first);
    }

    #[test]
    fn the_cadence_alternates_heavy_and_light_independent_of_frame_time() {
        let mut cadence = FrameCadence::default();
        let mut heavies = Vec::new();
        for i in 0..10 {
            cadence = step_cadence(cadence, true, false, if i == 5 { 0.09 } else { 1.0 / 60.0 });
            heavies.push(cadence.heavy);
            assert!(cadence.interpolate);
        }
        assert_eq!(
            heavies,
            vec![true, false, true, false, true, false, true, false, true, false],
            "a slow frame does not produce consecutive heavy frames"
        );
        let mut cadence = FrameCadence::default();
        for _ in 0..6 {
            cadence = step_cadence(cadence, false, false, 1.0 / 60.0);
            assert!(cadence.heavy && !cadence.interpolate && !cadence.active);
        }
        let mut cadence = FrameCadence::default();
        for _ in 0..4 {
            cadence = step_cadence(cadence, true, true, 1.0 / 60.0);
            assert!(cadence.heavy && !cadence.interpolate, "a paused game renders real frames");
        }
    }
}
