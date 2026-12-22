//! Project Avalanche tvOS thermal bridge and governor.
//!
//! The app shell (`Engine/platform/tvos/src/main.m`) observes `NSProcessInfoThermalStateDidChangeNotification` and calls
//! [`note_thermal_state`]; the Rust entry point (`apps/game/src/tvos.rs`) forwards it. The governor logs transitions by
//! default (`SSX_THERMAL=log`), or sheds resolution (`SSX_THERMAL=govern`) when the A19 runs `Serious`/`Critical` or a
//! rolling whole-frame GPU completion time exceeds 14.5 ms.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use bevy::prelude::*;

static THERMAL_STATE: AtomicU8 = AtomicU8::new(0);
static GPU_MS_MILLI: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ThermalState {
    #[default]
    Nominal,
    Fair,
    Serious,
    Critical,
}

impl ThermalState {
    pub fn from_raw(raw: u8) -> ThermalState {
        match raw {
            0 => ThermalState::Nominal,
            1 => ThermalState::Fair,
            2 => ThermalState::Serious,
            _ => ThermalState::Critical,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ThermalState::Nominal => "nominal",
            ThermalState::Fair => "fair",
            ThermalState::Serious => "serious",
            ThermalState::Critical => "critical",
        }
    }
}

/// Project Avalanche patch: the main-thread shell's thermal state (0 nominal … 3 critical), safe from any thread.
pub fn note_thermal_state(raw: u8) {
    THERMAL_STATE.store(raw.min(3), Ordering::Release);
}

/// The last reported thermal state.
pub fn thermal_state() -> ThermalState {
    ThermalState::from_raw(THERMAL_STATE.load(Ordering::Acquire))
}

/// Project Avalanche patch T55 consumer: a whole-frame GPU completion time from the timing systems (ms × 1000).
pub fn note_gpu_ms(ms: f32) {
    if ms.is_finite() && ms >= 0.0 {
        GPU_MS_MILLI.store((ms * 1000.0) as u64, Ordering::Relaxed);
    }
}

pub fn gpu_ms() -> f32 {
    GPU_MS_MILLI.load(Ordering::Relaxed) as f32 / 1000.0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThermalMode {
    Off,
    #[default]
    Log,
    Govern,
}

impl ThermalMode {
    fn from_env() -> ThermalMode {
        match std::env::var("SSX_THERMAL").as_deref().map(str::trim) {
            Ok("off") | Ok("0") | Ok("false") => ThermalMode::Off,
            Ok("govern") | Ok("g") => ThermalMode::Govern,
            _ => ThermalMode::Log,
        }
    }
}

#[derive(Resource, Clone, Copy, Debug)]
pub struct ThermalGovernor {
    pub mode: ThermalMode,
    pub state: ThermalState,
    pub scale_step: u8,
    pub gpu_ms: f32,
}

impl Default for ThermalGovernor {
    fn default() -> Self {
        ThermalGovernor {
            mode: ThermalMode::from_env(),
            state: thermal_state(),
            scale_step: 0,
            gpu_ms: 0.0,
        }
    }
}

impl ThermalGovernor {
    /// The render resolution step: 0 = 1080p, 1 = 900p, 2 = 810p.
    pub fn render_height(self) -> u32 {
        match self.scale_step {
            0 => 1080,
            1 => 900,
            _ => 810,
        }
    }
}

pub struct ThermalPlugin;

impl Plugin for ThermalPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ThermalGovernor>().add_systems(Update, governor);
    }
}

const GPU_LIMIT_MS: f32 = 14.5;
const HYSTERESIS_MS: f32 = 12.5;
const HYSTERESIS_UP: f32 = 15.5;

fn governor(mut gov: ResMut<ThermalGovernor>) {
    if gov.mode == ThermalMode::Off {
        return;
    }
    let state = thermal_state();
    let gpu = gpu_ms();
    gov.gpu_ms = gpu;
    let before = (gov.state, gov.scale_step);
    let hot = state >= ThermalState::Serious || (gov.mode == ThermalMode::Govern && gpu > GPU_LIMIT_MS);
    let cool = state == ThermalState::Nominal && gpu < HYSTERESIS_MS;
    if hot && gov.mode == ThermalMode::Govern {
        if gpu > HYSTERESIS_UP || state >= ThermalState::Critical {
            gov.scale_step = 2;
        } else {
            gov.scale_step = gov.scale_step.max(1);
        }
    } else if cool && gov.mode == ThermalMode::Govern {
        gov.scale_step = gov.scale_step.saturating_sub(1);
    }
    gov.state = state;
    if before != (gov.state, gov.scale_step) {
        info!(
            "thermal: state {} (was {}), GPU {:.2} ms, render height {} (step {}), EDR headroom {:.2}",
            state.name(),
            before.0.name(),
            gpu,
            gov.render_height(),
            gov.scale_step,
            crate::render::edr::headroom()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thermal_state_reads_its_raw_value() {
        assert_eq!(ThermalState::from_raw(0), ThermalState::Nominal);
        assert_eq!(ThermalState::from_raw(1), ThermalState::Fair);
        assert_eq!(ThermalState::from_raw(2), ThermalState::Serious);
        assert_eq!(ThermalState::from_raw(3), ThermalState::Critical);
        assert_eq!(ThermalState::from_raw(9), ThermalState::Critical);
        let g = ThermalGovernor {
            mode: ThermalMode::Govern,
            state: ThermalState::Nominal,
            scale_step: 2,
            gpu_ms: 0.0,
        };
        assert_eq!(g.render_height(), 810);
    }
}
