//! The upscale mode resource (`SSX_UPSCALE=fsr|metalfx|metalfx-fg|off`): exactly one low-resolution upscaler runs.

use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;

#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq, ExtractResource)]
#[extract_app(RenderApp)]
pub enum UpscaleMode {
    Off,
    Fsr,
    MetalFxTemporal,
    MetalFxTemporalInterpolated,
}

impl UpscaleMode {
    pub fn parse(value: &str) -> Option<UpscaleMode> {
        match value.trim().to_ascii_lowercase().as_str() {
            "fsr" => Some(UpscaleMode::Fsr),
            "metalfx" => Some(UpscaleMode::MetalFxTemporal),
            "metalfx-fg" => Some(UpscaleMode::MetalFxTemporalInterpolated),
            "off" => Some(UpscaleMode::Off),
            _ => None,
        }
    }

    pub fn from_env() -> UpscaleMode {
        std::env::var("SSX_UPSCALE").ok().and_then(|v| UpscaleMode::parse(&v)).unwrap_or(UpscaleMode::Off)
    }

    pub fn is_fsr(self) -> bool {
        self == UpscaleMode::Fsr
    }

    pub fn is_metalfx(self) -> bool {
        matches!(self, UpscaleMode::MetalFxTemporal | UpscaleMode::MetalFxTemporalInterpolated)
    }

    pub fn is_interpolated(self) -> bool {
        self == UpscaleMode::MetalFxTemporalInterpolated
    }

    pub fn name(self) -> &'static str {
        match self {
            UpscaleMode::Off => "off",
            UpscaleMode::Fsr => "fsr",
            UpscaleMode::MetalFxTemporal => "metalfx",
            UpscaleMode::MetalFxTemporalInterpolated => "metalfx-fg",
        }
    }
}

impl Default for UpscaleMode {
    fn default() -> Self {
        UpscaleMode::from_env()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_upscale_modes_parse_and_never_overlap() {
        assert_eq!(UpscaleMode::parse("fsr"), Some(UpscaleMode::Fsr));
        assert_eq!(UpscaleMode::parse("MetalFX"), Some(UpscaleMode::MetalFxTemporal));
        assert_eq!(UpscaleMode::parse("metalfx-fg"), Some(UpscaleMode::MetalFxTemporalInterpolated));
        assert_eq!(UpscaleMode::parse("off"), Some(UpscaleMode::Off));
        assert_eq!(UpscaleMode::parse("wat"), None);
        for mode in [UpscaleMode::Fsr, UpscaleMode::MetalFxTemporal, UpscaleMode::MetalFxTemporalInterpolated] {
            assert!(!(mode.is_fsr() && mode.is_metalfx()));
        }
    }
}
