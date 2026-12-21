//! Memory warnings and the conservative budgets they tighten.
//!
//! The tvOS app shell (`Engine/platform/tvos/src/main.m`) routes both UIKit entry points —
//! `applicationDidReceiveMemoryWarning:` and `UIApplicationDidReceiveMemoryWarningNotification` — through the C hook
//! `avalanche_tvos_memory_warning()` into [`note_warning`]. The callbacks run on the main thread and only touch
//! atomics, so the next frame and any background decode thread see the tighter budget. `PreUpdate` drains the count
//! into one [`MemoryWarning`] message per turn, coalescing the two callbacks UIKit sends for a single warning.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use bevy::prelude::*;

use crate::shell::level;

/// How long after launch `SSX_TEST_MEMORY_WARNING=1` triggers its one warning.
const TEST_WARNING_DELAY: f64 = 5.0;

/// The cap a memory warning lowers the active texture cap to.
const TIGHT_CAP_SIDE: u32 = 256;

static WARNINGS: AtomicU64 = AtomicU64::new(0);
static PENDING: AtomicBool = AtomicBool::new(false);
static PRESSURE: AtomicBool = AtomicBool::new(false);

/// A coalesced memory warning, written once per warning for the response systems.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryWarning {
    /// 1 for the first warning this process handled.
    pub number: u64,
}

/// The C hook behind a memory warning: tightens the lock-free budgets at once and counts the warning. Callbacks of
/// one warning that arrive before the next frame's poll coalesce on one count.
pub fn note_warning() {
    count_warning();
    PRESSURE.store(true, Ordering::Release);
    tighten();
}

/// Counts a warning unless one is already pending in this turn (the delegate and notification callbacks coalesce).
fn count_warning() {
    if !PENDING.swap(true, Ordering::AcqRel) {
        WARNINGS.fetch_add(1, Ordering::AcqRel);
    }
}

/// Immediately lowers the budgets that background work reads without waiting for a frame.
fn tighten() {
    ssx_content::texture::tighten_cap(TIGHT_CAP_SIDE);
    crate::render::uploads::tighten();
    crate::render::terrain::textures::tighten();
}

/// Whether a memory warning has been received and the conservative budgets are in force.
pub fn pressure() -> bool {
    PRESSURE.load(Ordering::Acquire)
}

/// Takes the warning count when it moved past `last_seen`, clearing the coalescing flag for the next turn.
fn take_warning(last_seen: u64) -> Option<u64> {
    let total = WARNINGS.load(Ordering::Acquire);
    if total <= last_seen {
        return None;
    }
    PENDING.store(false, Ordering::Release);
    Some(total)
}

#[derive(Default)]
struct Poll {
    last: u64,
    start: Option<Instant>,
    at: Option<f64>,
    fired: bool,
    env: bool,
}

fn poll_warnings(mut warnings: MessageWriter<MemoryWarning>, mut poll: Local<Poll>) {
    if !poll.env {
        poll.env = true;
        poll.at = test_warning_seconds();
        poll.start = Some(Instant::now());
    }
    if let Some(at) = poll.at.filter(|_| !poll.fired)
        && poll.start.is_some_and(|s| s.elapsed().as_secs_f64() >= at)
    {
        poll.fired = true;
        info!("memory: the test warning fires after {at:.1} s");
        note_warning();
    }
    if let Some(total) = take_warning(poll.last) {
        poll.last = total;
        info!("memory: warning #{total}: {}", level::footprint());
        warnings.write(MemoryWarning { number: total });
    }
}

/// Registers the message, the once-a-frame poll and the UI's reclaim response. Call once on the game app.
pub fn register(app: &mut App) {
    app.add_message::<MemoryWarning>().add_systems(PreUpdate, poll_warnings).add_systems(Update, respond_warnings);
}

/// Releases the UI library's decoded images and work-ahead results; the next frame decodes only the images it draws.
/// Releases the UI library's decoded images and work-ahead results; the next frame decodes only the images it draws.
/// Also drops the decoded RAM sound cache on the mixer thread (sounds decode again on demand when next started).
fn respond_warnings(
    mut warnings: MessageReader<MemoryWarning>,
    scene: Option<ResMut<crate::ui::UiScene>>,
    audio: Option<Res<crate::music::GameAudio>>,
) {
    if warnings.read().count() == 0 {
        return;
    }
    if let Some(mut scene) = scene
        && let Some(state) = scene.state()
    {
        let (ahead_n, ahead_bytes) = state.lib.clear_ahead();
        let (images, image_bytes) = state.lib.release_images();
        let bytes = ahead_bytes + image_bytes;
        info!(
            "memory: ui released {:.1} MiB ({images} images, {ahead_n} work-ahead entries)",
            bytes as f64 / 1048576.0
        );
    }
    if let Some(audio) = audio {
        let _ = audio.post(|m, back| {
            if let Some(sfx) = m.sfx.as_mut() {
                let (n, bytes) = sfx.release_ram_sounds();
                if n > 0 {
                    back.reply(move |_| {
                        info!(
                            "memory: audio released {:.1} MiB ({n} RAM sounds; decoded again on demand)",
                            bytes as f64 / 1048576.0
                        );
                    });
                }
            }
        });
    }
}

/// `SSX_TEST_MEMORY_WARNING_AT=<seconds>` triggers a warning that many seconds after launch;
/// `SSX_TEST_MEMORY_WARNING=1` (or `on`/`true`) triggers one after [`TEST_WARNING_DELAY`] seconds. For the Simulator
/// and the Apple TV, where the system's memory pressure cannot be made on demand. A numeric value on
/// `SSX_TEST_MEMORY_WARNING` is also read as seconds.
fn test_warning_seconds() -> Option<f64> {
    if let Ok(raw) = std::env::var("SSX_TEST_MEMORY_WARNING_AT") {
        let parsed = parse_seconds(&raw);
        if parsed.is_none() {
            ssx_core::eprintln!("warning: SSX_TEST_MEMORY_WARNING_AT {raw:?}: a number of seconds; ignored");
        }
        return parsed;
    }
    let raw = std::env::var("SSX_TEST_MEMORY_WARNING").ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" | "false" | "no" => None,
        "1" | "on" | "true" | "yes" => Some(TEST_WARNING_DELAY),
        _ => parse_seconds(&raw),
    }
}

fn parse_seconds(raw: &str) -> Option<f64> {
    raw.trim().parse::<f64>().ok().filter(|s| s.is_finite() && *s >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset() {
        WARNINGS.store(0, Ordering::SeqCst);
        PENDING.store(false, Ordering::SeqCst);
        PRESSURE.store(false, Ordering::SeqCst);
    }

    #[test]
    fn callbacks_in_one_turn_coalesce_and_each_turn_counts() {
        reset();
        assert!(!pressure());
        count_warning();
        count_warning();
        PRESSURE.store(true, Ordering::SeqCst);
        assert!(pressure());
        assert_eq!(take_warning(0), Some(1));
        assert_eq!(take_warning(1), None);
        count_warning();
        assert_eq!(take_warning(1), Some(2));
        assert_eq!(take_warning(2), None);
        reset();
    }

    #[test]
    fn test_warning_seconds_parse() {
        assert_eq!(parse_seconds("0"), Some(0.0));
        assert_eq!(parse_seconds(" 12.5 "), Some(12.5));
        assert_eq!(parse_seconds("-1"), None);
        assert_eq!(parse_seconds("x"), None);
        assert_eq!(parse_seconds("inf"), None);
    }

    #[test]
    fn no_env_means_no_test_warning() {
        // SAFETY: this test is the only one reading these variables, and it restores them below.
        let (at, flag) = (std::env::var_os("SSX_TEST_MEMORY_WARNING_AT"), std::env::var_os("SSX_TEST_MEMORY_WARNING"));
        unsafe {
            std::env::remove_var("SSX_TEST_MEMORY_WARNING_AT");
            std::env::remove_var("SSX_TEST_MEMORY_WARNING");
        }
        assert_eq!(test_warning_seconds(), None);
        unsafe {
            std::env::set_var("SSX_TEST_MEMORY_WARNING", "0");
        }
        assert_eq!(test_warning_seconds(), None);
        unsafe {
            std::env::set_var("SSX_TEST_MEMORY_WARNING", "1");
        }
        assert_eq!(test_warning_seconds(), Some(TEST_WARNING_DELAY));
        unsafe {
            std::env::set_var("SSX_TEST_MEMORY_WARNING", "7");
        }
        assert_eq!(test_warning_seconds(), Some(7.0));
        unsafe {
            std::env::set_var("SSX_TEST_MEMORY_WARNING_AT", "2.5");
        }
        assert_eq!(test_warning_seconds(), Some(2.5));
        unsafe {
            match at {
                Some(v) => std::env::set_var("SSX_TEST_MEMORY_WARNING_AT", v),
                None => std::env::remove_var("SSX_TEST_MEMORY_WARNING_AT"),
            }
            match flag {
                Some(v) => std::env::set_var("SSX_TEST_MEMORY_WARNING", v),
                None => std::env::remove_var("SSX_TEST_MEMORY_WARNING"),
            }
        }
    }
}
