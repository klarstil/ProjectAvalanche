//! Project Avalanche tvOS thermal bridge and governor.
//!
//! The app shell (`Engine/platform/tvos/src/main.m`) observes `NSProcessInfoThermalStateDidChangeNotification` and calls
//! [`note_thermal_state`]; the Rust entry point (`apps/game/src/tvos.rs`) forwards it. The governor logs transitions by
//! default (`SSX_THERMAL=log`), or sheds resolution (`SSX_THERMAL=govern`) when the A19 runs `Serious`/`Critical` or a
//! rolling whole-frame GPU completion time exceeds 14.5 ms.

use std::sync::atomic::{AtomicU8, AtomicU64, AtomicU32, Ordering};

use bevy::prelude::*;

static THERMAL_STATE: AtomicU8 = AtomicU8::new(0);
static GPU_MS_MILLI: AtomicU64 = AtomicU64::new(0);
static EMISSION_MILLI: AtomicU32 = AtomicU32::new(1000);

/// The particle emission multiplier the governor asks for (1.0 nominal, shed in order with the resolution steps).
pub fn emission_scale() -> f32 {
    EMISSION_MILLI.load(Ordering::Relaxed) as f32 / 1000.0
}

fn emission_for_shed(shed: u8) -> f32 {
    match shed {
        0 => 1.0,
        1 | 2 => 0.65,
        _ => 0.5,
    }
}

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
    /// Shed stage: 0 full, 1 particles shed, 2 render height 900, 3 render height 810.
    pub shed: u8,
    pub gpu_ms: f32,
    hot_secs: f32,
    cool_secs: f32,
}

impl Default for ThermalGovernor {
    fn default() -> Self {
        ThermalGovernor {
            mode: ThermalMode::from_env(),
            state: thermal_state(),
            shed: 0,
            gpu_ms: 0.0,
            hot_secs: 0.0,
            cool_secs: 0.0,
        }
    }
}

impl ThermalGovernor {
    /// The render resolution step: 0 = 1080p, 1 = 900p, 2 = 810p.
    pub fn render_height(self) -> u32 {
        match self.shed {
            0 | 1 => 1080,
            2 => 900,
            _ => 810,
        }
    }

    pub fn scale_step(self) -> u8 {
        match self.shed {
            0 | 1 => 0,
            2 => 1,
            _ => 2,
        }
    }

    pub fn emission_scale(self) -> f32 {
        emission_for_shed(self.shed)
    }

    /// Advance the governor's shed stage by `dt` seconds: particles first, then 1080 → 900 → 810, restoring in
    /// reverse order with hysteresis. Returns the stage/state before the tick when it changed.
    fn tick(&mut self, state: ThermalState, gpu: f32, dt: f32) -> Option<(ThermalState, u8)> {
        let before = (self.state, self.shed);
        self.state = state;
        self.gpu_ms = gpu;
        if self.mode != ThermalMode::Govern {
            self.shed = 0;
            self.hot_secs = 0.0;
            self.cool_secs = 0.0;
            return (before != (self.state, self.shed)).then_some(before);
        }
        let hot = state >= ThermalState::Serious || gpu > GPU_LIMIT_MS;
        let cool = state == ThermalState::Nominal && gpu < HYSTERESIS_MS;
        if hot {
            self.cool_secs = 0.0;
            self.hot_secs += dt.max(0.0);
            if self.hot_secs >= SHED_SECS {
                self.hot_secs = 0.0;
                let target = if state >= ThermalState::Critical || gpu > HYSTERESIS_UP { 3 } else { (self.shed + 1).min(3) };
                self.shed = self.shed.max(target);
            }
        } else if cool {
            self.hot_secs = 0.0;
            self.cool_secs += dt.max(0.0);
            if self.cool_secs >= RECOVER_SECS {
                self.cool_secs = 0.0;
                self.shed = self.shed.saturating_sub(1);
            }
        } else {
            self.hot_secs = 0.0;
            self.cool_secs = 0.0;
        }
        (before != (self.state, self.shed)).then_some(before)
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
const SHED_SECS: f32 = 1.0;
const RECOVER_SECS: f32 = 3.0;

fn governor(time: Option<Res<Time>>, mut gov: ResMut<ThermalGovernor>) {
    let state = thermal_state();
    let gpu = gpu_ms();
    let dt = time.map_or(0.0, |t| t.delta_secs());
    let changed = gov.tick(state, gpu, dt);
    EMISSION_MILLI.store((gov.emission_scale() * 1000.0).round() as u32, Ordering::Relaxed);
    if let Some((was_state, _was_shed)) = changed {
        info!(
            "thermal: state {} (was {}), GPU {:.2} ms, render height {} (step {}), emission {:.2}, EDR headroom {:.2}",
            state.name(),
            was_state.name(),
            gpu,
            gov.render_height(),
            gov.scale_step(),
            gov.emission_scale(),
            crate::render::edr::headroom()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn governor(mode: ThermalMode, state: ThermalState, shed: u8) -> ThermalGovernor {
        ThermalGovernor {
            mode,
            state,
            shed,
            gpu_ms: 0.0,
            hot_secs: 0.0,
            cool_secs: 0.0,
        }
    }

    #[test]
    fn the_thermal_state_reads_its_raw_value() {
        assert_eq!(ThermalState::from_raw(0), ThermalState::Nominal);
        assert_eq!(ThermalState::from_raw(1), ThermalState::Fair);
        assert_eq!(ThermalState::from_raw(2), ThermalState::Serious);
        assert_eq!(ThermalState::from_raw(3), ThermalState::Critical);
        assert_eq!(ThermalState::from_raw(9), ThermalState::Critical);
        assert_eq!(governor(ThermalMode::Govern, ThermalState::Nominal, 3).render_height(), 810);
        assert_eq!(governor(ThermalMode::Govern, ThermalState::Nominal, 2).render_height(), 900);
        assert_eq!(governor(ThermalMode::Govern, ThermalState::Nominal, 1).render_height(), 1080);
        assert_eq!(governor(ThermalMode::Govern, ThermalState::Nominal, 1).scale_step(), 0);
    }

    #[test]
    fn the_governor_sheds_particles_before_resolution_and_recovers_in_reverse() {
        let mut g = governor(ThermalMode::Govern, ThermalState::Nominal, 0);
        assert!(g.tick(ThermalState::Nominal, 10.0, 5.0).is_none(), "cool and nominal: no shed");
        let mut changes = Vec::new();
        for _ in 0..4 {
            for _ in 0..10 {
                let shed_before = g.shed;
                g.tick(ThermalState::Serious, 11.0, 0.11);
                if g.shed != shed_before {
                    changes.push((g.state, g.shed, g.render_height(), g.emission_scale()));
                }
            }
        }
        assert_eq!(
            changes,
            vec![
                (ThermalState::Serious, 1, 1080, 0.65),
                (ThermalState::Serious, 2, 900, 0.65),
                (ThermalState::Serious, 3, 810, 0.5),
            ],
            "particles shed first at 1080p, then 900p, then 810p"
        );
        let mut recovered = Vec::new();
        for _ in 0..4 {
            for _ in 0..30 {
                let shed_before = g.shed;
                g.tick(ThermalState::Nominal, 10.0, 0.11);
                if g.shed != shed_before {
                    recovered.push((g.shed, g.render_height(), g.emission_scale()));
                }
            }
        }
        assert_eq!(
            recovered,
            vec![(2, 900, 0.65), (1, 1080, 0.65), (0, 1080, 1.0)],
            "restores in reverse order with a 3 s hold"
        );
    }

    #[test]
    fn log_mode_never_sheds() {
        let mut g = governor(ThermalMode::Log, ThermalState::Serious, 0);
        assert!(g.tick(ThermalState::Critical, 20.0, 10.0).is_some());
        assert_eq!((g.shed, g.render_height(), g.emission_scale()), (0, 1080, 1.0));
    }
}
