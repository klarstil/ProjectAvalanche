//! Project Avalanche Apple EDR/HDR support: the display-mapper configuration, the host-bridge state and the shader
//! uniform of `render/post/edr.wesl`.

use std::sync::atomic::{AtomicU32, Ordering};

use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_resource::ShaderType;

static HEADROOM_MILLI: AtomicU32 = AtomicU32::new(1000);

fn env_off(key: &str) -> bool {
    std::env::var(key).is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false"))
}

/// Whether the EDR/HDR output path is enabled: Apple platforms (tvOS unless `SSX_EDR=0`; macOS unless `SSX_EDR=0`).
pub fn enabled() -> bool {
    cfg!(any(target_os = "macos", target_os = "tvos")) && !env_off("SSX_EDR")
}

/// Whether the isolated linear-premultiplied `Rgba16Float` UI texture is used on HDR/EDR views (`SSX_HDR_UI=0`
/// keeps the legacy `Rgba8Unorm` UI path).
pub fn hdr_ui_enabled() -> bool {
    enabled() && !env_off("SSX_HDR_UI")
}

/// The current display EDR headroom (1.0 = SDR white), updated by the main-thread host bridge.
pub fn headroom() -> f32 {
    HEADROOM_MILLI.load(Ordering::Relaxed) as f32 / 1000.0
}

fn srgb_channel_to_linear(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// An sRGB code colour in linear Display P3 (the same matrix as `render/post/edr.wesl`'s `linear_srgb_to_p3`).
pub fn code_to_linear_p3(rgb: [f32; 3]) -> [f32; 3] {
    let (r, g, b) = (srgb_channel_to_linear(rgb[0]), srgb_channel_to_linear(rgb[1]), srgb_channel_to_linear(rgb[2]));
    [0.82246197 * r + 0.03319410 * g + 0.01708263 * b, 0.17753803 * r + 0.96680590 * g + 0.07239744 * b, 0.91051993 * b]
}

/// Project Avalanche patch T56/T61 bridge: set the EDR headroom from the host shell's display headroom poller
/// (`UIScreen.currentEDRHeadroom` on tvOS, `NSScreen` on macOS).
pub fn set_edr_headroom(headroom: f32) {
    if headroom.is_finite() && headroom > 0.0 {
        let milli = (headroom * 1000.0).round().clamp(1.0, 100_000.0);
        HEADROOM_MILLI.store(milli as u32, Ordering::Relaxed);
    }
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
    wgpu::hal::metal::set_edr_headroom(headroom);
}

/// Project Avalanche patch T56 bridge: pause surface acquisition during a display-mode switch.
pub fn set_display_switching(switching: bool) {
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
    wgpu::hal::metal::set_display_switch_paused(switching);
}

/// The EDR display-mapper configuration (`SSX_EDR`, `SSX_EDR_PAPER_WHITE`, `SSX_EDR_KNEE`).
#[derive(Resource, Clone, Copy, Debug, ExtractResource)]
#[extract_app(RenderApp)]
pub struct EdrConfig {
    pub enabled: bool,
    pub paper_white: f32,
    pub knee_start: f32,
}

impl Default for EdrConfig {
    fn default() -> Self {
        let num = |key: &str, default: f32| {
            std::env::var(key)
                .ok()
                .and_then(|v| v.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(default)
        };
        Self {
            enabled: enabled(),
            paper_white: num("SSX_EDR_PAPER_WHITE", 1.15),
            knee_start: num("SSX_EDR_KNEE", 0.80).clamp(0.05, 0.95),
        }
    }
}

impl EdrConfig {
    pub fn params(self, headroom: f32) -> EdrParams {
        if self.enabled {
            let headroom = headroom.max(1.0);
            EdrParams {
                headroom,
                paper_white: self.paper_white.min(headroom),
                knee_start: self.knee_start,
                enabled: 1.0,
            }
        } else {
            EdrParams { headroom: 1.0, paper_white: 1.0, knee_start: self.knee_start, enabled: 0.0 }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, ShaderType)]
pub struct EdrParams {
    pub headroom: f32,
    pub paper_white: f32,
    pub knee_start: f32,
    pub enabled: f32,
}

impl Default for EdrParams {
    fn default() -> Self {
        EdrParams { headroom: 1.0, paper_white: 1.0, knee_start: 0.8, enabled: 0.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_edr_params_follow_the_config() {
        let cfg = EdrConfig { enabled: true, paper_white: 1.15, knee_start: 0.8 };
        let p = cfg.params(2.5);
        assert_eq!((p.headroom, p.paper_white, p.knee_start, p.enabled), (2.5, 1.15, 0.8, 1.0));
        let off = EdrConfig { enabled: false, ..cfg };
        let p = off.params(2.5);
        assert_eq!((p.headroom, p.paper_white, p.enabled), (1.0, 1.0, 0.0));
        let sdr = cfg.params(1.0);
        assert_eq!((sdr.headroom, sdr.paper_white), (1.0, 1.0));
    }
}
