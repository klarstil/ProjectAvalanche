//! Project Avalanche tvOS thermal bridge and governor.
//!
//! The app shell (`Engine/platform/tvos/src/main.m`) observes `NSProcessInfoThermalStateDidChangeNotification` and calls
//! [`note_thermal_state`]; the Rust entry point (`apps/game/src/tvos.rs`) forwards it. The governor logs transitions by
//! The frame is rendered at 1080p by default and presented at 1080p (the TV upscales to 4K). The governor defaults to
//! `govern`: it sheds particle emission and, only if pacing still misses 60 Hz, drops the render to 900p and lets the
//! MetalFX upscaler bring it back to 1080p. `SSX_THERMAL=log` only logs; `off` disables.

use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use bevy::prelude::*;

static THERMAL_STATE: AtomicU8 = AtomicU8::new(0);
static GPU_MS_MILLI: AtomicU64 = AtomicU64::new(0);
static EMISSION_MILLI: AtomicU32 = AtomicU32::new(1000);

/// The render height the display path actually renders at (1080p native, or the 900p MetalFX fallback). Written by
/// the display's render-scale system and read by `perf.tsv`, so the table records the real height rather than the
/// governor's requested one.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActiveRenderHeight(pub u32);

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
    Log,
    #[default]
    Govern,
}

impl ThermalMode {
    fn from_env() -> ThermalMode {
        match std::env::var("SSX_THERMAL").as_deref().map(str::trim) {
            Ok("off") | Ok("0") | Ok("false") => ThermalMode::Off,
            Ok("log") | Ok("l") => ThermalMode::Log,
            _ => ThermalMode::Govern,
        }
    }
}

#[derive(Resource, Clone, Copy, Debug)]
pub struct ThermalGovernor {
    pub mode: ThermalMode,
    pub state: ThermalState,
    /// Shed stage: 0 full, 1 particles shed, 2/3 the 900p MetalFX render fallback.
    pub shed: u8,
    pub gpu_ms: f32,
    pub frame_ms: f32,
    /// Remaining warmup grace after a level load, during which the load hitch is ignored.
    pub warmup: f32,
    /// Diagnostics: `SSX_THERMAL_FORCE=900` forces the 900p fallback while the MetalFX scaler is available.
    pub force_900: bool,
    last_run: Option<u32>,
    hot_secs: f32,
    cool_secs: f32,
    /// Recent frames that missed a present interval; a few in the last 2 s count as sustained missed pacing.
    missed: [bool; MISSED_WINDOW],
    missed_next: usize,
    missed_count: u16,
}

impl Default for ThermalGovernor {
    fn default() -> Self {
        ThermalGovernor {
            mode: ThermalMode::from_env(),
            state: thermal_state(),
            shed: 0,
            gpu_ms: 0.0,
            frame_ms: 0.0,
            warmup: WARMUP_SECS,
            force_900: matches!(
                std::env::var("SSX_THERMAL_FORCE").as_deref().map(str::trim),
                Ok("900") | Ok("1") | Ok("true")
            ),
            last_run: None,
            hot_secs: 0.0,
            cool_secs: 0.0,
            missed: [false; MISSED_WINDOW],
            missed_next: 0,
            missed_count: 0,
        }
    }
}

impl ThermalGovernor {
    /// Render height: 1080p normally, 900p only when shedding (upscaled back to 1080p for presentation).
    pub fn render_height(self) -> u32 {
        match self.shed {
            0 | 1 => 1080,
            _ => 900,
        }
    }

    pub fn scale_step(self) -> u8 {
        match self.shed {
            0 | 1 => 0,
            _ => 1,
        }
    }

    pub fn emission_scale(self) -> f32 {
        emission_for_shed(self.shed)
    }

    /// Advance the governor's shed stage by `dt` seconds: particles first, then the 900p MetalFX fallback, restoring
    /// in reverse order with hysteresis. `can_downscale` is false when the MetalFX upscaler is unavailable (then only
    /// particles may be shed). Returns the stage/state before the tick when it changed.
    fn tick(
        &mut self,
        state: ThermalState,
        gpu: f32,
        frame: f32,
        dt: f32,
        can_downscale: bool,
        missed: bool,
    ) -> Option<(ThermalState, u8)> {
        let before = (self.state, self.shed);
        self.state = state;
        self.gpu_ms = gpu;
        self.frame_ms = frame;
        if self.mode != ThermalMode::Govern {
            self.shed = 0;
            self.hot_secs = 0.0;
            self.cool_secs = 0.0;
            self.missed = [false; MISSED_WINDOW];
            self.missed_next = 0;
            self.missed_count = 0;
            return (before != (self.state, self.shed)).then_some(before);
        }
        if !can_downscale && self.shed > 1 {
            self.shed = 1;
        }
        let max_shed = if can_downscale { 3 } else { 1 };
        if self.force_900 {
            self.shed = if can_downscale { self.shed.max(2) } else { self.shed.min(1) };
            self.hot_secs = 0.0;
            self.cool_secs = 0.0;
            return (before != (self.state, self.shed)).then_some(before);
        }
        if self.warmup > 0.0 {
            self.warmup = (self.warmup - dt.max(0.0)).max(0.0);
            self.hot_secs = 0.0;
            self.cool_secs = 0.0;
            self.missed = [false; MISSED_WINDOW];
            self.missed_next = 0;
            self.missed_count = 0;
            return (before != (self.state, self.shed)).then_some(before);
        }
        if self.missed[self.missed_next] {
            self.missed_count = self.missed_count.saturating_sub(1);
        }
        if missed {
            self.missed_count += 1;
        }
        self.missed[self.missed_next] = missed;
        self.missed_next = (self.missed_next + 1) % MISSED_WINDOW;
        let hot = state >= ThermalState::Serious
            || frame > FRAME_LIMIT_MS
            || gpu > GPU_LIMIT_MS
            || self.missed_count >= MISSED_LIMIT;
        let cool = state == ThermalState::Nominal && frame < FRAME_COOL_MS && gpu < GPU_COOL_MS;
        if hot {
            self.cool_secs = 0.0;
            self.hot_secs += dt.max(0.0);
            if self.hot_secs >= SHED_SECS {
                self.hot_secs = 0.0;
                let target = if state >= ThermalState::Critical || frame > FRAME_JUMP_MS || gpu > GPU_JUMP_MS {
                    max_shed
                } else {
                    (self.shed + 1).min(max_shed)
                };
                self.shed = self.shed.max(target).min(max_shed);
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
        app.init_resource::<ThermalGovernor>().init_resource::<ActiveRenderHeight>().add_systems(Update, governor);
    }
}

const GPU_LIMIT_MS: f32 = 22.0;
const GPU_COOL_MS: f32 = 18.0;
const GPU_JUMP_MS: f32 = 26.0;
const FRAME_LIMIT_MS: f32 = 18.0;
const FRAME_COOL_MS: f32 = 16.8;
const FRAME_JUMP_MS: f32 = 24.0;
const SHED_SECS: f32 = 1.0;
const RECOVER_SECS: f32 = 3.0;
const WARMUP_SECS: f32 = 3.0;
const FRAME_MISS_MS: f32 = 20.0;
const MISSED_WINDOW: usize = 120;
const MISSED_LIMIT: u16 = 3;

fn governor(
    real: Option<Res<Time<Real>>>,
    ride: Option<Res<crate::ride::Ride>>,
    metalfx: Option<Res<crate::render::framegen::FrameGenState>>,
    mut gov: ResMut<ThermalGovernor>,
) {
    let run = ride.as_ref().map(|r| r.run());
    if gov.last_run != run {
        gov.last_run = run;
        gov.warmup = WARMUP_SECS;
        gov.frame_ms = 0.0;
        gov.hot_secs = 0.0;
        gov.cool_secs = 0.0;
        gov.missed = [false; MISSED_WINDOW];
        gov.missed_next = 0;
        gov.missed_count = 0;
    }
    let state = thermal_state();
    let gpu = gpu_ms();
    let mut dt = 0.0;
    let mut frame = gov.frame_ms;
    let mut missed = false;
    if let Some(real) = real {
        let d = real.delta_secs();
        if d > 0.0 && d < 0.5 {
            let now_ms = d * 1000.0;
            frame = if gov.frame_ms == 0.0 { now_ms } else { gov.frame_ms + 0.15 * (now_ms - gov.frame_ms) };
            dt = d;
            missed = now_ms > FRAME_MISS_MS;
        }
    }
    let can_downscale = metalfx
        .as_ref()
        .is_some_and(|s| s.resolved() && !s.failed() && s.support().temporal_scaler && crate::render::edr::enabled());
    let changed = gov.tick(state, gpu, frame, dt, can_downscale, missed);
    EMISSION_MILLI.store((gov.emission_scale() * 1000.0).round() as u32, Ordering::Relaxed);
    if let Some((was_state, was_shed)) = changed {
        info!(
            "thermal: state {} (was {}), GPU {:.2} ms, frame {:.2} ms, render height {} (step {}; was {}), emission {:.2}, EDR headroom {:.2}, downscale {}",
            state.name(),
            was_state.name(),
            gpu,
            frame,
            gov.render_height(),
            gov.scale_step(),
            was_shed,
            gov.emission_scale(),
            crate::render::edr::headroom(),
            can_downscale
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
            frame_ms: 0.0,
            warmup: 0.0,
            force_900: false,
            last_run: None,
            hot_secs: 0.0,
            cool_secs: 0.0,
            missed: [false; MISSED_WINDOW],
            missed_next: 0,
            missed_count: 0,
        }
    }

    #[test]
    fn the_thermal_state_reads_its_raw_value() {
        assert_eq!(ThermalState::from_raw(0), ThermalState::Nominal);
        assert_eq!(ThermalState::from_raw(1), ThermalState::Fair);
        assert_eq!(ThermalState::from_raw(2), ThermalState::Serious);
        assert_eq!(ThermalState::from_raw(3), ThermalState::Critical);
        assert_eq!(ThermalState::from_raw(9), ThermalState::Critical);
        assert_eq!(governor(ThermalMode::Govern, ThermalState::Nominal, 3).render_height(), 900);
        assert_eq!(governor(ThermalMode::Govern, ThermalState::Nominal, 2).render_height(), 900);
        assert_eq!(governor(ThermalMode::Govern, ThermalState::Nominal, 1).render_height(), 1080);
        assert_eq!(governor(ThermalMode::Govern, ThermalState::Nominal, 3).scale_step(), 1);
    }

    #[test]
    fn the_forced_900_step_requires_the_metal_fx_scaler() {
        let mut g = governor(ThermalMode::Govern, ThermalState::Nominal, 0);
        g.force_900 = true;
        assert!(g.tick(ThermalState::Nominal, 10.0, 16.5, 1.0, true, false).is_some());
        assert_eq!(g.render_height(), 900);
        assert_eq!(g.scale_step(), 1);
        assert!(g.tick(ThermalState::Nominal, 10.0, 16.5, 5.0, true, false).is_none(), "forced 900 does not recover while cool");
        assert!(g.tick(ThermalState::Nominal, 10.0, 16.5, 1.0, false, false).is_some());
        assert_eq!(g.render_height(), 1080, "without the scaler the fallback is not allowed");
    }

    #[test]
    fn the_governor_sheds_particles_before_resolution_and_recovers_in_reverse() {
        let mut g = governor(ThermalMode::Govern, ThermalState::Nominal, 0);
        assert!(g.tick(ThermalState::Nominal, 10.0, 16.5, 5.0, true, false).is_none(), "cool and nominal: no shed");
        let mut changes = Vec::new();
        for _ in 0..4 {
            for _ in 0..10 {
                let shed_before = g.shed;
                g.tick(ThermalState::Serious, 11.0, 16.5, 0.11, true, false);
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
                (ThermalState::Serious, 3, 900, 0.5),
            ],
            "particles shed first at 1080p, then the render drops to 900p"
        );
        let mut recovered = Vec::new();
        for _ in 0..4 {
            for _ in 0..30 {
                let shed_before = g.shed;
                g.tick(ThermalState::Nominal, 10.0, 16.5, 0.11, true, false);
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
    fn missed_frame_pacing_sheds_to_900p() {
        let mut g = governor(ThermalMode::Govern, ThermalState::Nominal, 0);
        for _ in 0..10 {
            g.tick(ThermalState::Nominal, 16.5, 16.68, 0.11, true, false);
        }
        assert_eq!(g.shed, 0, "a steady 60 Hz frame never sheds");
        let mut g = governor(ThermalMode::Govern, ThermalState::Nominal, 0);
        for _ in 0..12 {
            g.tick(ThermalState::Nominal, 12.0, 30.0, 0.1, true, false);
        }
        assert_eq!((g.shed, g.render_height()), (3, 900), "a 33 ms frame drops to 900p");
    }

    #[test]
    fn log_mode_never_sheds() {
        let mut g = governor(ThermalMode::Log, ThermalState::Serious, 0);
        assert!(g.tick(ThermalState::Critical, 20.0, 33.0, 10.0, true, false).is_some());
        assert_eq!((g.shed, g.render_height(), g.emission_scale()), (0, 1080, 1.0));
    }

    #[test]
    fn the_level_load_warmup_ignores_the_initial_hitch() {
        let mut g = governor(ThermalMode::Govern, ThermalState::Nominal, 0);
        g.warmup = WARMUP_SECS;
        for _ in 0..15 {
            g.tick(ThermalState::Nominal, 12.0, 145.0, 0.1, true, false);
        }
        assert_eq!(g.shed, 0, "the load hitch during the warmup grace does not shed");
        for _ in 0..30 {
            g.tick(ThermalState::Nominal, 12.0, 30.0, 0.1, true, false);
        }
        assert_eq!(g.shed, 3, "sustained missed frames after the warmup shed to 900p");
    }

    #[test]
    fn the_fallback_is_capped_at_particles_without_a_metal_upscaler() {
        let mut g = governor(ThermalMode::Govern, ThermalState::Critical, 0);
        for _ in 0..40 {
            g.tick(ThermalState::Critical, 30.0, 33.0, 0.1, false, false);
        }
        assert_eq!((g.shed, g.render_height()), (1, 1080), "no 900p render without MetalFX");
    }

    #[test]
    fn a_single_slow_frame_does_not_shed() {
        let mut g = governor(ThermalMode::Govern, ThermalState::Nominal, 0);
        for i in 0..60 {
            g.tick(ThermalState::Nominal, 12.0, if i == 30 { 60.0 } else { 16.5 }, 1.0 / 60.0, true, false);
        }
        assert_eq!(g.shed, 0, "one outlier frame is not sustained missed pacing");
    }

    #[test]
    fn repeated_missed_vsync_frames_shed_even_when_the_smoothed_frame_time_is_low() {
        let mut g = governor(ThermalMode::Govern, ThermalState::Nominal, 0);
        let mut shed = 0;
        for i in 0..240 {
            let missed = i % 30 == 29;
            g.tick(ThermalState::Nominal, 16.0, 17.0, 1.0 / 60.0, true, missed);
            shed = shed.max(g.shed);
        }
        assert!(shed >= 1, "repeated 33 ms frames trigger the shed even with smoothed frame < 18 ms");
    }

    #[test]
    fn one_missed_vsync_frame_is_ignored() {
        let mut g = governor(ThermalMode::Govern, ThermalState::Nominal, 0);
        for i in 0..240 {
            g.tick(ThermalState::Nominal, 16.0, 17.0, 1.0 / 60.0, true, i == 30);
        }
        assert_eq!(g.shed, 0, "a single missed frame is an outlier, not missed pacing");
    }
}
