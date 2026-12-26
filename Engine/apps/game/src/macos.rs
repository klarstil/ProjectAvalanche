//! The macOS entry point: the app shell (`Engine/platform/macos/src/main.m`) calls [`avalanche_macos_main`].
//!
//! The standalone `.app` mirrors the tvOS bundle entry:
//! - The game data are inside the app bundle (`<App>.app/Contents/Resources/GameData`, staged by `macos-bundler`),
//!   passed as `--big-root`. A dev-data URL (`SSX_DEV_DATA` or `Contents/Resources/devdata.json`) mirrors
//!   `Stage/GameData` into `<Application Support>/Project Avalanche/DevData` instead.
//! - The writable home is `~/Library/Application Support/Project Avalanche` (persistent, unlike tvOS's Caches): the
//!   game reads `PROJECT_AVALANCHE_HOME` before anything else, so it is set here first.
//! - The arguments come from `<App>.app/Contents/Resources/launch.json` plus the process's own arguments, so a
//!   command-line run can still add the game's test flags.
//! - The DLC the bundler staged into `GameData/DLC` is mounted as base content; a title update inside it is mounted
//!   too (`SSX_DLC=off` / `SSX_TU=off` skip them for an A/B run).
//! - Saves live in Application Support (no Caches mirror); when the app carries the iCloud key-value entitlement, the
//!   profile, ghosts and achievements sync through `NSUbiquitousKeyValueStore` (`cloud_sync.rs`).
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
pub extern "C" fn avalanche_macos_main() {
    ssx_core::eprintln!("boot: entry");
    if let Err(e) = run_from_bundle() {
        ssx_core::eprintln!("error: {e:#}");
    }
}

/// The app shell's memory-pressure hook (`DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` in `main.m`).
///
/// # Safety
/// Called from the main queue at any time after the app starts; touches only lock-free atomics.
#[unsafe(no_mangle)]
pub extern "C" fn avalanche_macos_memory_warning() {
    ssx_bevy::memory::note_warning();
}

/// Project Avalanche patch (thermal governor): the app shell's `NSProcessInfoThermalStateDidChangeNotification`
/// observer (`main.m`) forwards the state here.
///
/// # Safety
/// Called from the main thread at any time; writes only an atomic.
#[unsafe(no_mangle)]
pub extern "C" fn avalanche_macos_thermal_state_changed(state: i32) {
    ssx_bevy::thermal::note_thermal_state(state.clamp(0, 3) as u8);
}

/// Project Avalanche patch T56/T61: the macOS shell's main-thread headroom poller (`edr.m`) forwards the current
/// screen's EDR headroom here; `ssx_bevy::edr` stores it for the display mapper and wgpu-hal.
///
/// # Safety
/// Called from the main thread at any time; writes only atomics.
#[unsafe(no_mangle)]
pub extern "C" fn avalanche_macos_set_edr_headroom(headroom: f32) {
    ssx_bevy::edr::set_edr_headroom(headroom);
}

fn run_from_bundle() -> Result<()> {
    let resources = resources()?;
    let home = app_support()?.join("Project Avalanche");
    std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
    // SAFETY: single-threaded here (before Bevy starts any thread), and `app_dir()` reads this variable first.
    unsafe { std::env::set_var("PROJECT_AVALANCHE_HOME", &home) };

    cloud_sync::configure("macos", false);
    let paths = MirrorPaths::new(home.join("Saves/ssxvprofile"));
    cloud_sync::set_paths(paths.clone());

    ssx_bevy::game_mode::on_saved(cloud_sync::on_profile_saved);
    if let Err(e) = cloud_sync::restore(&paths) {
        ssx_core::eprintln!("macos: the save could not be restored: {e:#}");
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
        "--discord-presence".to_string(),
        "on".to_string(),
    ];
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
    args.extend(std::env::args().skip(1));
    let cli = Cli::try_parse_from(&args).map_err(|e| anyhow::anyhow!("{e}"))?;
    run(cli)?;
    Ok(())
}

/// The game data folder: the dev-data mirror in Application Support when `SSX_DEV_DATA` or the bundle's
/// `devdata.json` names a server, else the bundle's `GameData`.
fn data_root(resources: &Path, home: &Path) -> Result<PathBuf> {
    let Some(url) = crate::devdata::configured_url(resources)? else {
        return Ok(resources.join("GameData"));
    };
    let root = home.join("DevData");
    match crate::devdata::sync(&url, &root) {
        Ok(report) => {
            ssx_core::eprintln!(
                "macos: dev data {}: {} file(s), {} downloaded ({}), {} kept, {} removed",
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
            ssx_core::eprintln!("macos: dev data sync failed; using the bundle's GameData: {e:#}");
            Ok(resources.join("GameData"))
        }
        Err(e) => Err(e),
    }
}

/// The app bundle's resource folder: `<App>.app/Contents/Resources`, where the stage put `GameData/` and
/// `launch.json`.
fn resources() -> Result<PathBuf> {
    let bundle = NSBundle::mainBundle();
    let path = bundle.resourcePath().context("the app bundle has no resource path")?;
    Ok(PathBuf::from(path.to_string()))
}

/// `~/Library/Application Support`, the persistent home of settings, profiles and saves.
fn app_support() -> Result<PathBuf> {
    let paths = NSSearchPathForDirectoriesInDomains(
        NSSearchPathDirectory::ApplicationSupportDirectory,
        NSSearchPathDomainMask::UserDomainMask,
        true,
    );
    // SAFETY: `paths` is a live array with at least the one Application Support entry on macOS.
    let first = unsafe { paths.firstObject_unchecked() }.context("no Application Support directory")?;
    Ok(PathBuf::from(first.to_string()))
}
