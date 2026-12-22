//! Project Avalanche tvOS MetalFX frame-generation configuration and capability probe (PR-3).
//!
//! The bridge (`Engine/platform/tvos/src/framegen.m`) wraps `MTLFXFrameInterpolator` and `MTLFXTemporalScaler`
//! (tvOS 27.2+). This module probes support at render startup, chooses the frame-generation configuration from the
//! environment (`SSX_FRAMEGEN=0|1`, `SSX_FRAMEGEN_RENDER_HEIGHT`), and exposes the state the render path will use.
//! Everything is behind a runtime capability with the SDR 60 Hz path as the fallback; on a fixed clock (recording,
//! benchmark, screenshots) frame generation is off.

use std::sync::{Arc, OnceLock};

use bevy::prelude::*;
#[cfg(target_os = "tvos")]
use bevy::render::renderer::RenderDevice;
use bevy::render::{RenderApp, RenderStartup};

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
}

impl FrameGenState {
    pub fn support(&self) -> FrameGenSupport {
        self.support.get().copied().unwrap_or_default()
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled(self.support())
    }
}

pub struct FrameGenPlugin {
    pub fixed_clock: bool,
}

impl Plugin for FrameGenPlugin {
    fn build(&self, app: &mut App) {
        let mut config = FrameGenConfig::default();
        config.fixed_clock = self.fixed_clock;
        let state = FrameGenState { config, support: Arc::new(OnceLock::new()) };
        let render_support = state.support.clone();
        app.init_resource::<FrameGenState>();
        app.insert_resource(state);
        let Some(render) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render.insert_resource(FrameGenSupportState(render_support)).add_systems(RenderStartup, probe_support);
    }
}

#[derive(Resource)]
struct FrameGenSupportState(Arc<OnceLock<FrameGenSupport>>);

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
    let _ = state.0.set(support);
    info!(
        "framegen: MetalFX temporal scaler {}, frame interpolator {}, Metal 4 FX {}",
        support.temporal_scaler, support.frame_interpolator, support.metal4_fx
    );
}

#[cfg(not(target_os = "tvos"))]
fn probe_support(state: Res<FrameGenSupportState>) {
    let _ = state.0.set(FrameGenSupport::default());
}

#[cfg(target_os = "tvos")]
mod ffi {
    #[repr(C)]
    pub struct AvalancheMetalFxSupport {
        pub temporal_scaler: i32,
        pub frame_interpolator: i32,
        pub metal4_fx: i32,
    }

    unsafe extern "C" {
        pub fn avalanche_framegen_supports(device: *mut core::ffi::c_void) -> AvalancheMetalFxSupport;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
