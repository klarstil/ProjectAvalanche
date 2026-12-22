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
//! - The DLC the bundler staged into `<App>.app/GameData/DLC` is mounted as the game's base content (plan S9); a title
//!   update inside it is mounted too. `SSX_DLC=off` / `SSX_TU=off` skip them for an A/B run.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use bevy::log::{info, warn};
use clap::Parser;
use objc2_foundation::{
    NSBundle, NSData, NSSearchPathDirectory, NSSearchPathDomainMask, NSSearchPathForDirectoriesInDomains, NSString,
    NSUserDefaults,
};

use crate::{Cli, run};

/// The `NSUserDefaults` keys of the mirrored save (the `.v1` is the format version).
const SAVE_KEY: &str = "ProjectAvalanche.Save.v1";
const GHOSTS_KEY: &str = "ProjectAvalanche.Ghosts.v1";
const ACHIEVEMENTS_KEY: &str = "ProjectAvalanche.Achievements.v1";
/// tvOS keeps about 1 MB of preferences; the plan's limit leaves headroom.
const MIRROR_LIMIT: usize = 900 * 1024;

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

fn run_from_bundle() -> Result<()> {
    let resources = resources()?;
    let home = caches()?.join("ProjectAvalanche");
    std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
    // SAFETY: single-threaded here (before Bevy starts any thread), and `app_dir()` reads this variable first.
    unsafe { std::env::set_var("PROJECT_AVALANCHE_HOME", &home) };

    // Plan D9/S8: every successful save is mirrored into `NSUserDefaults`, which survives a purge of Caches; a missing
    // save is restored from it before the game reads one.
    ssx_bevy::game_mode::on_saved(mirror_save);
    if let Err(e) = restore(&home) {
        warn!("tvos: the save could not be restored from NSUserDefaults: {e:#}");
    }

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
    // The bundler installs the user's DLC dump into `GameData/DLC`; mount it as the game's base content. The title
    // update, when the same dump had one, is the folder `DLC/Title Updates`.
    let dlc = resources.join("GameData/DLC");
    if dlc.is_dir() && !env_off("SSX_DLC") {
        args.push("--dlc-root".into());
        args.push(dlc.to_string_lossy().into_owned());
        let tu = dlc.join(ssx_assets::content::title_update::TU_DIR);
        if tu.is_dir() && !env_off("SSX_TU") {
            args.push("--tu-root".into());
            args.push(tu.to_string_lossy().into_owned());
        }
    }
    let odr = resources.join("GameData/Odr/index.tsv");
    if odr.is_file() && !env_off("SSX_ODR") {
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

/// Whether `key` is set to a value that means off (`off`, `0`, `false`), like the game's other `SSX_*` switches.
fn env_off(key: &str) -> bool {
    std::env::var(key).is_ok_and(|v| matches!(v.as_str(), "off" | "0" | "false"))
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

/// Mirrors the profile and its ghost file into `NSUserDefaults` (called on the save writer's thread after each write).
fn mirror_save(path: &Path) {
    let defaults = NSUserDefaults::standardUserDefaults();
    mirror_one(&defaults, SAVE_KEY, path);
    mirror_one(&defaults, GHOSTS_KEY, &ssx_bevy::game_mode::ghosts_path(path));
    mirror_one(&defaults, ACHIEVEMENTS_KEY, &ssx_assets::career::profile::achievements::achievements_path(path));
    defaults.synchronize();
}

fn mirror_one(defaults: &NSUserDefaults, key: &str, path: &Path) {
    let Ok(bytes) = std::fs::read(path) else { return };
    let blob = match compress(&bytes) {
        Ok(blob) => blob,
        Err(e) => {
            warn!("tvos: {} is not mirrored: {e:#}", path.display());
            return;
        }
    };
    if blob.len() > MIRROR_LIMIT {
        warn!(
            "tvos: {} compresses to {} bytes, over the {} bytes NSUserDefaults keeps: not mirrored",
            path.display(),
            blob.len(),
            MIRROR_LIMIT
        );
        return;
    }
    let data = NSData::with_bytes(&blob);
    let key = NSString::from_str(key);
    // SAFETY: `data` and `key` live across the call; NSUserDefaults is thread-safe.
    unsafe { defaults.setObject_forKey(Some(&data), &key) };
    info!("tvos: {} mirrored ({} bytes, {} compressed) under {key}", path.display(), bytes.len(), blob.len());
}

/// Puts the mirrored save and ghost file back when the Caches copy is gone (a fresh install, or a purge).
fn restore(home: &Path) -> Result<()> {
    let defaults = NSUserDefaults::standardUserDefaults();
    let save = home.join("Saves/ssxvprofile");
    restore_one(&defaults, SAVE_KEY, &save)?;
    restore_one(&defaults, GHOSTS_KEY, &ssx_bevy::game_mode::ghosts_path(&save))?;
    restore_one(&defaults, ACHIEVEMENTS_KEY, &ssx_assets::career::profile::achievements::achievements_path(&save))
}

fn restore_one(defaults: &NSUserDefaults, key: &str, path: &Path) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    let Some(data) = defaults.dataForKey(&NSString::from_str(key)) else {
        return Ok(());
    };
    let bytes = decompress(&data.to_vec()).with_context(|| format!("restoring {key}"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(path, &bytes).with_context(|| format!("writing {}", path.display()))?;
    info!("tvos: {} restored from NSUserDefaults ({} bytes)", path.display(), bytes.len());
    Ok(())
}

// LZFSE (libcompression, a system library the app project links): lossless, fast, and no extra crate.
const COMPRESSION_LZFSE: u32 = 0x801;

#[link(name = "compression")]
unsafe extern "C" {
    fn compression_encode_buffer(
        dst_buffer: *mut u8,
        dst_size: usize,
        src_buffer: *const u8,
        src_size: usize,
        scratch_buffer: *mut u8,
        algorithm: u32,
    ) -> usize;
    fn compression_decode_buffer(
        dst_buffer: *mut u8,
        dst_size: usize,
        src_buffer: *const u8,
        src_size: usize,
        scratch_buffer: *mut u8,
        algorithm: u32,
    ) -> usize;
}

/// Compresses `bytes` and prefixes the original length (LZFSE does not record it).
fn compress(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![0u8; bytes.len() + bytes.len() / 8 + 4096];
    // SAFETY: `out` is `out.len()` bytes and `bytes` is `bytes.len()` bytes, both alive across the call; a null
    // scratch buffer makes libcompression use its own.
    let n = unsafe {
        compression_encode_buffer(
            out.as_mut_ptr(),
            out.len(),
            bytes.as_ptr(),
            bytes.len(),
            std::ptr::null_mut(),
            COMPRESSION_LZFSE,
        )
    };
    if n == 0 {
        anyhow::bail!("LZFSE did not compress {} bytes", bytes.len());
    }
    out.truncate(n);
    let mut blob = (bytes.len() as u64).to_le_bytes().to_vec();
    blob.extend_from_slice(&out);
    Ok(blob)
}

fn decompress(blob: &[u8]) -> Result<Vec<u8>> {
    let (head, body) = blob.split_at_checked(8).context("the mirrored save is shorter than its length prefix")?;
    let size = u64::from_le_bytes(head.try_into().expect("8 bytes")) as usize;
    let mut out = vec![0u8; size];
    // SAFETY: `out` is `size` bytes and `body` is `body.len()` bytes, both alive across the call.
    let n = unsafe {
        compression_decode_buffer(
            out.as_mut_ptr(),
            out.len(),
            body.as_ptr(),
            body.len(),
            std::ptr::null_mut(),
            COMPRESSION_LZFSE,
        )
    };
    if n != size {
        anyhow::bail!("LZFSE decoded {n} of {size} bytes");
    }
    Ok(out)
}
