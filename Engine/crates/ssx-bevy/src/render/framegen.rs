//! Project Avalanche tvOS MetalFX frame-generation configuration and capability probe (PR-3).
//!
//! The bridge (`Engine/platform/tvos/src/framegen.m`) wraps `MTLFXFrameInterpolator` and `MTLFXTemporalScaler`
//! (tvOS 27.2+). This module probes support at render startup, chooses the frame-generation configuration from the
//! environment (`SSX_FRAMEGEN=0|1`, `SSX_FRAMEGEN_RENDER_HEIGHT`), and exposes the state the render path will use.
//! Everything is behind a runtime capability with the SDR 60 Hz path as the fallback; on a fixed clock (recording,
//! benchmark, screenshots) frame generation is off.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use bevy::prelude::*;
use bevy::render::camera::TemporalJitter;
#[cfg(target_os = "tvos")]
use bevy::render::renderer::RenderDevice;
use bevy::render::render_resource::ShaderType;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::{RenderApp, RenderStartup};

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
    /// The frame generator runs only when supported, permitted and on a free-running clock. The automatic mode stays
    /// off until the PR-3 device verification gate passes; `SSX_FRAMEGEN=1` opts in.
    pub fn enabled(self, support: FrameGenSupport) -> bool {
        if self.fixed_clock || !support.frame_interpolator && !support.temporal_scaler {
            return false;
        }
        match self.setting {
            FrameGenSetting::On => support.any(),
            FrameGenSetting::Off | FrameGenSetting::Auto => false,
        }
    }
}

#[derive(Resource, Clone, Debug, Default)]
pub struct FrameGenState {
    pub config: FrameGenConfig,
    support: Arc<OnceLock<FrameGenSupport>>,
    failure: Arc<AtomicBool>,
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

    /// The upscale mode the render path runs: the requested mode when MetalFX is available, otherwise the
    /// fallback (`off`, or `fsr` when requested). MetalFX is an EDR-path feature (linear Display P3 `Rgba16Float`).
    pub fn active_upscale(&self, requested: UpscaleMode, edr_enabled: bool) -> UpscaleMode {
        match requested {
            UpscaleMode::Off => UpscaleMode::Off,
            UpscaleMode::Fsr => UpscaleMode::Fsr,
            UpscaleMode::MetalFxTemporal | UpscaleMode::MetalFxTemporalInterpolated => {
                if !self.resolved() || self.failed() || !edr_enabled {
                    return UpscaleMode::Off;
                }
                let support = self.support();
                if !support.temporal_scaler {
                    return UpscaleMode::Off;
                }
                match requested {
                    UpscaleMode::MetalFxTemporalInterpolated
                        if support.frame_interpolator && self.config.enabled(support) =>
                    {
                        UpscaleMode::MetalFxTemporalInterpolated
                    }
                    _ => UpscaleMode::MetalFxTemporal,
                }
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

/// A one-frame request to reset MetalFX temporal history (camera cut, stage change, resize, display switch).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct FrameGenReset(pub bool);

/// The 60 Hz 4K present camera of the MetalFX path (`framegen_gpu::present` draws the scaled scene, UI and fade).
#[derive(Component, Clone, Copy, Default, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct MetalFxPresentCamera;

/// The frame interpolator's 4K output/UI present uses the same camera (`MetalFxTemporalInterpolated`).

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
        let state = FrameGenState {
            config,
            support: Arc::clone(&support),
            failure: Arc::clone(&failure),
        };
        let render_support = support;
        let requested = app
            .world()
            .get_resource::<UpscaleMode>()
            .copied()
            .unwrap_or_else(UpscaleMode::from_env);
        app.init_resource::<FrameGenState>();
        app.insert_resource(state);
        app.insert_resource(UpscaleRequest(requested));
        app.insert_resource(FrameGenReset::default());
        app.insert_resource(MetalFxSizes::default());
        if requested.is_metalfx() {
            app.insert_resource(UpscaleMode::Off);
        }
        app.add_plugins((
            ExtractResourcePlugin::<MetalFxSizes>::default(),
            ExtractResourcePlugin::<FrameGenReset>::default(),
            ExtractComponentPlugin::<MetalFxPresentCamera>::default(),
        ));
        app.add_systems(Startup, spawn_metalfx_present_camera)
            .add_systems(PreUpdate, (resolve_upscale, follow_jitter).chain())
            .add_systems(Update, follow_present_camera);
        let Some(render) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render
            .insert_resource(FrameGenSupportState { support: render_support, failure })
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

fn follow_jitter(
    mode: Option<Res<UpscaleMode>>,
    mut cameras: Query<(Entity, Option<&mut TemporalJitter>), With<GamePostCamera>>,
    mut commands: Commands,
    mut count: Local<u32>,
) {
    let active = mode.is_some_and(|m| m.is_metalfx());
    if active {
        *count = count.wrapping_add(1).max(1);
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

fn follow_present_camera(
    mode: Option<Res<UpscaleMode>>,
    level: Query<(), With<GamePostCamera>>,
    mut cameras: Query<&mut Camera, With<MetalFxPresentCamera>>,
) {
    let active = mode.is_some_and(|m| m.is_metalfx()) && !level.is_empty();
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

#[derive(Resource)]
pub(crate) struct FrameGenSupportState {
    support: Arc<OnceLock<FrameGenSupport>>,
    failure: Arc<AtomicBool>,
}

impl FrameGenSupportState {
    /// The render path could not create or use the MetalFX objects: the main world drops the MetalFX mode back to the
    /// fallback (`active_upscale` reads `failed`).
    pub(crate) fn fail(&self) {
        self.failure.store(true, Ordering::Release);
    }
}

#[cfg(target_os = "tvos")]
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

#[cfg(not(target_os = "tvos"))]
fn probe_support(state: Res<FrameGenSupportState>) {
    let _ = state.support.set(FrameGenSupport::default());
}

#[cfg(target_os = "tvos")]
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
        }
    }

    #[test]
    fn frame_generation_waits_for_the_capability_and_the_opt_in() {
        let support = FrameGenSupport { temporal_scaler: true, frame_interpolator: true, metal4_fx: false };
        let mut cfg = FrameGenConfig { setting: FrameGenSetting::On, render_height: 1080, fixed_clock: false };
        assert!(cfg.enabled(support));
        cfg.fixed_clock = true;
        assert!(!cfg.enabled(support));
        cfg.fixed_clock = false;
        cfg.setting = FrameGenSetting::Auto;
        assert!(!cfg.enabled(support), "auto stays off until the device verification gate passes");
        cfg.setting = FrameGenSetting::On;
        assert!(!cfg.enabled(FrameGenSupport::default()));
    }

    #[test]
    fn the_active_upscale_falls_back_without_the_probe_or_edr() {
        let temporal_only = FrameGenSupport { temporal_scaler: true, frame_interpolator: false, metal4_fx: true };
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
            state(Some(both), FrameGenSetting::On, false)
                .active_upscale(UpscaleMode::MetalFxTemporalInterpolated, true),
            UpscaleMode::MetalFxTemporalInterpolated
        );
        assert_eq!(
            state(Some(both), FrameGenSetting::Off, false)
                .active_upscale(UpscaleMode::MetalFxTemporalInterpolated, true),
            UpscaleMode::MetalFxTemporal,
            "frame generation stays opt-in"
        );
        let failed = state(Some(both), FrameGenSetting::On, false);
        failed.failure.store(true, Ordering::Release);
        assert_eq!(failed.active_upscale(UpscaleMode::MetalFxTemporal, true), UpscaleMode::Off);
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
    }
}
