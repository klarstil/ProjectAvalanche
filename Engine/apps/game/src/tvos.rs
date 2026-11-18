//! The tvOS entry point: the app shell (`Engine/platform/tvos/src/main.m`) calls [`avalanche_tvos_main`].
//!
//! What tvOS has no equivalent of, and what this does instead (plan D9):
//! - No current directory with the checkout: the data are inside the app bundle (`<App>.app/GameData`, staged by
//!   `tvos-bundler`), passed as `--big-root`.
//! - No writable home: `Library/Caches/ProjectAvalanche` is the writable folder (settings and saves). The game reads
//!   `PROJECT_AVALANCHE_HOME` before anything else, so it is set here first; `ssx_assets::setup::app_dir()` has the same
//!   tvOS branch for a caller that arrives without it.
//! - No terminal: the arguments come from `<App>.app/launch.json` (an array of strings the bundler writes) plus the
//!   process's own arguments, so `simctl launch -- --boot-movie skip …` still adds the game's test flags.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;
use objc2_foundation::{NSBundle, NSSearchPathDirectory, NSSearchPathDomainMask, NSSearchPathForDirectoriesInDomains};

use crate::{Cli, run};

/// The exported entry point the app shell calls.
///
/// # Safety
/// Called once, from the app's main thread, before the run loop starts.
#[unsafe(no_mangle)]
pub extern "C" fn avalanche_tvos_main() {
    if let Err(e) = run_from_bundle() {
        ssx_core::eprintln!("error: {e:#}");
    }
}

fn run_from_bundle() -> Result<()> {
    let resources = resources()?;
    let home = caches()?.join("ProjectAvalanche");
    std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
    // SAFETY: single-threaded here (before Bevy starts any thread), and `app_dir()` reads this variable first.
    unsafe { std::env::set_var("PROJECT_AVALANCHE_HOME", &home) };

    let mut args = vec![
        "avalanche-game".to_string(),
        "--big-root".to_string(),
        resources.join("GameData/big").to_string_lossy().into_owned(),
        "--save".to_string(),
        home.join("Saves/ssxvprofile").to_string_lossy().into_owned(),
        "--no-mods".to_string(),
        "--discord-presence".to_string(),
        "off".to_string(),
    ];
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
