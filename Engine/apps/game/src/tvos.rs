//! The tvOS entry point: the app shell (`Engine/platform/tvos/src/main.m`) calls [`avalanche_tvos_main`].
//!
//! What tvOS has no equivalent of, and what this does instead (plan D9):
//! - No current directory with the checkout: the data are inside the app bundle (`<App>.app/GameData`, staged by
//!   `tvos-bundler`), passed as `--big-root`. For the fast device loop (`tvos-bundler dev`), a dev-data URL
//!   (`SSX_DEV_DATA` or the bundle's `devdata.json`) makes the app mirror `Stage/GameData` from the Mac's
//!   `tvos-bundler dev-data` server into `Library/Caches/ProjectAvalanche/DevData` instead and pass that as the root.
//! - No writable home: `Library/Caches/ProjectAvalanche` is the writable folder (settings and saves). The game reads
//!   `PROJECT_AVALANCHE_HOME` before anything else, so it is set here first; `ssx_assets::setup::app_dir()` has the same
//!   tvOS branch for a caller that arrives without it.
//! - No terminal: the arguments come from `<App>.app/launch.json` (an array of strings the bundler writes) plus the
//!   process's own arguments, so `simctl launch -- --boot-movie skip …` still adds the game's test flags.
//! - The DLC the bundler staged into `<App>.app/GameData/DLC` is mounted as the game's base content (plan S9); a title
//!   update inside it is mounted too. `SSX_DLC=off` / `SSX_TU=off` skip them for an A/B run.
//! - Saves live in Caches, which tvOS purges while the app is closed: every successful save is mirrored into
//!   `NSUserDefaults` (plan D9/S8) and, when the app carries the iCloud key-value entitlement, into
//!   `NSUbiquitousKeyValueStore` (profile, ghosts and achievements; `cloud_sync.rs` owns both). The profile and ghost
//!   copies are last-writer-wins by their saved-at timestamp; achievements merge as a union.
//! - Achievements are reported to Game Center through the app shell (`main.m` owns `GKLocalPlayer` and
//!   `GKAchievement`), gated on the app's `com.apple.developer.game-center` entitlement.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Parser;
use objc2_foundation::{NSBundle, NSSearchPathDirectory, NSSearchPathDomainMask, NSSearchPathForDirectoriesInDomains};

use crate::cloud_sync::{self, MirrorPaths};
use crate::{Cli, run};

/// The exported entry point the app shell calls.
///
/// # Safety
/// Called once, from the app's main thread, before the run loop starts.
#[unsafe(no_mangle)]
pub extern "C" fn avalanche_tvos_main() {
    ssx_core::eprintln!("boot: entry");
    if let Err(e) = run_from_bundle() {
        ssx_core::eprintln!("error: {e:#}");
    }
}

/// The app shell's memory-warning hook: both `applicationDidReceiveMemoryWarning:` and the
/// `UIApplicationDidReceiveMemoryWarningNotification` observer call it on the main thread.
///
/// # Safety
/// Called from the main thread at any time after the app starts; touches only lock-free atomics.
#[unsafe(no_mangle)]
pub extern "C" fn avalanche_tvos_memory_warning() {
    ssx_bevy::memory::note_warning();
}

unsafe extern "C" {
    fn avalanche_tvos_request_hdr_display();
    fn avalanche_tvos_thermal_state() -> i32;
}

/// Project Avalanche patch (thermal governor): the app shell's `NSProcessInfoThermalStateDidChangeNotification` observer
/// (`main.m`) forwards the state here.
///
/// # Safety
/// Called from the main thread at any time; writes only an atomic.
#[unsafe(no_mangle)]
pub extern "C" fn avalanche_tvos_thermal_state_changed(state: i32) {
    ssx_bevy::thermal::note_thermal_state(state.clamp(0, 3) as u8);
}

/// Project Avalanche patch T56: the tvOS shell's main-thread headroom poller (`hdr.m`) forwards
/// `UIScreen.currentEDRHeadroom` here; `ssx_bevy::edr` stores it for the display mapper and wgpu-hal.
///
/// # Safety
/// Called from the main thread at any time; writes only atomics.
#[unsafe(no_mangle)]
pub extern "C" fn avalanche_tvos_set_edr_headroom(headroom: f32) {
    ssx_bevy::edr::set_edr_headroom(headroom);
}

/// Project Avalanche patch T56: `AVDisplayManager.isDisplayModeSwitchInProgress` from `hdr.m`.
///
/// # Safety
/// Called from the main thread at any time; writes only an atomic.
#[unsafe(no_mangle)]
pub extern "C" fn avalanche_tvos_set_display_switching(switching: i32) {
    ssx_bevy::edr::set_display_switching(switching != 0);
}

fn run_from_bundle() -> Result<()> {
    // Project Avalanche tvOS patch (HDR/EDR): ask the Apple TV for an HDR display mode (`SSX_EDR=0` keeps the SDR
    // 8-bit path).
    if ssx_bevy::edr::enabled() {
        unsafe { avalanche_tvos_request_hdr_display() };
    }
    ssx_bevy::thermal::note_thermal_state(unsafe { avalanche_tvos_thermal_state().clamp(0, 3) as u8 });
    let resources = resources()?;
    let home = caches()?.join("ProjectAvalanche");
    std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
    // SAFETY: single-threaded here (before Bevy starts any thread), and `app_dir()` reads this variable first.
    unsafe { std::env::set_var("PROJECT_AVALANCHE_HOME", &home) };

    cloud_sync::configure("tvos", true);
    let paths = MirrorPaths::new(home.join("Saves/ssxvprofile"));
    cloud_sync::set_paths(paths.clone());

    // Plan D9/S8: every successful save is mirrored into `NSUserDefaults`, which survives a purge of Caches, and into
    // iCloud when the app carries the iCloud capability; a missing save is restored from either before the game reads
    // one.
    ssx_bevy::game_mode::on_saved(cloud_sync::on_profile_saved);
    if let Err(e) = cloud_sync::restore(&paths) {
        ssx_core::eprintln!("tvos: the save could not be restored: {e:#}");
    }
    cloud_sync::watch_cloud_changes();
    cloud_sync::report_achievements_file(&paths);

    let data = data_root(&resources, &home)?;
    let mut args = vec![
        "avalanche-game".to_string(),
        "--big-root".to_string(),
        data.join("big").to_string_lossy().into_owned(),
        "--save".to_string(),
        paths.save.to_string_lossy().into_owned(),
        "--no-mods".to_string(),
        "--discord-presence".to_string(),
        "off".to_string(),
    ];
    // The bundler installs the user's DLC dump into `GameData/DLC`; mount it as the game's base content. The title
    // update, when the same dump had one, is the folder `DLC/Title Updates`.
    let dlc = data.join("DLC");
    if dlc.is_dir() && !cloud_sync::env_off("SSX_DLC") {
        args.push("--dlc-root".into());
        args.push(dlc.to_string_lossy().into_owned());
        let tu = dlc.join(ssx_assets::content::title_update::TU_DIR);
        if tu.is_dir() && !cloud_sync::env_off("SSX_TU") {
            args.push("--tu-root".into());
            args.push(tu.to_string_lossy().into_owned());
        }
    }
    let odr = data.join("Odr/index.tsv");
    if odr.is_file() && !cloud_sync::env_off("SSX_ODR") {
        args.push("--odr-index".into());
        args.push(odr.to_string_lossy().into_owned());
    }
    let launch = resources.join("launch.json");
    if launch.is_file() {
        let text = std::fs::read_to_string(&launch).with_context(|| format!("reading {}", launch.display()))?;
        let extra: Vec<String> = serde_json::from_str(&text)
            .with_context(|| format!("{} is not a JSON array of strings", launch.display()))?;
        args.extend(extra);
    }
    // The demo flags of `simctl launch -- …`.
    args.extend(std::env::args().skip(1));
    let cli = Cli::try_parse_from(&args).map_err(|e| anyhow::anyhow!("{e}"))?;
    run(cli)?;
    Ok(())
}

/// The game data folder: the dev-data mirror in Caches when `SSX_DEV_DATA` or the bundle's `devdata.json` names a
/// server, else the bundle's `GameData`. A failed sync uses the bundle when it carries data; a dev build (no bundle
/// data) fails with the sync's error.
fn data_root(resources: &Path, home: &Path) -> Result<PathBuf> {
    let Some(url) = crate::devdata::configured_url(resources)? else {
        return Ok(resources.join("GameData"));
    };
    let root = home.join("DevData");
    match crate::devdata::sync(&url, &root) {
        Ok(report) => {
            ssx_core::eprintln!(
                "tvos: dev data {}: {} file(s), {} downloaded ({}), {} kept, {} removed",
                report.generation,
                report.checked,
                report.downloaded,
                report.downloaded_bytes,
                report.kept,
                report.removed
            );
            Ok(root)
        }
        Err(e) if resources.join("GameData/big").is_dir() => {
            ssx_core::eprintln!("tvos: dev data sync failed; using the bundle's GameData: {e:#}");
            Ok(resources.join("GameData"))
        }
        Err(e) => Err(e),
    }
}

/// The app bundle's resource folder: `<App>.app`, where the stage put `GameData/`, `fonts/` and `launch.json`.
fn resources() -> Result<PathBuf> {
    let bundle = NSBundle::mainBundle();
    let path = bundle.resourcePath().context("the app bundle has no resource path")?;
    Ok(PathBuf::from(path.to_string()))
}

/// `Library/Caches` of the app's container.
fn caches() -> Result<PathBuf> {
    let paths = NSSearchPathForDirectoriesInDomains(
        NSSearchPathDirectory::CachesDirectory,
        NSSearchPathDomainMask::UserDomainMask,
        true,
    );
    // SAFETY: `paths` is a live array with at least the one Caches entry on tvOS.
    let first = unsafe { paths.firstObject_unchecked() }.context("no Caches directory")?;
    Ok(PathBuf::from(first.to_string()))
}
