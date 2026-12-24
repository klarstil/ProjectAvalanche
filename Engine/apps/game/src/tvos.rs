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
//!   `NSUbiquitousKeyValueStore` (profile, ghosts and achievements). The profile and ghost copies are last-writer-wins
//!   by their saved-at timestamp; achievements merge as a union.
//! - Achievements are reported to Game Center through the app shell (`main.m` owns `GKLocalPlayer` and
//!   `GKAchievement`), gated on the app's `com.apple.developer.game-center` entitlement.

use std::ffi::{CString, c_char};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Mutex, Once, OnceLock, PoisonError};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use bevy::log::{info, warn};
use clap::Parser;
use objc2_foundation::{
    NSBundle, NSData, NSNotification, NSNotificationCenter, NSSearchPathDirectory, NSSearchPathDomainMask,
    NSSearchPathForDirectoriesInDomains, NSString, NSUbiquitousKeyValueStore,
    NSUbiquitousKeyValueStoreDidChangeExternallyNotification, NSUserDefaults,
};

use crate::tvos_cloud;
use crate::{Cli, run};

/// The `NSUserDefaults` keys of the mirrored save (the `.v1` is the format version; the values are sealed with a
/// saved-at time since the iCloud sync, and legacy unsealed values still restore).
const SAVE_KEY: &str = "ProjectAvalanche.Save.v1";
const GHOSTS_KEY: &str = "ProjectAvalanche.Ghosts.v1";
const ACHIEVEMENTS_KEY: &str = "ProjectAvalanche.Achievements.v1";
/// tvOS keeps about 1 MB of preferences; the plan's limit leaves headroom.
const MIRROR_LIMIT: usize = 900 * 1024;
/// The iCloud key-value store's total quota is 1 MB; keep each sealed value under the same headroom as the mirror.
const CLOUD_LIMIT: usize = 900 * 1024;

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

/// The save files the local mirror and iCloud sync cover, all beside the profile.
#[derive(Clone)]
struct MirrorPaths {
    save: PathBuf,
    ghosts: PathBuf,
    achievements: PathBuf,
}

impl MirrorPaths {
    fn new(save: PathBuf) -> Self {
        let ghosts = ssx_bevy::game_mode::ghosts_path(&save);
        let achievements = ssx_assets::career::profile::achievements::achievements_path(&save);
        Self { save, ghosts, achievements }
    }
}

/// The paths of the running app, for the iCloud change notification (which arrives with no arguments).
static PATHS: OnceLock<MirrorPaths> = OnceLock::new();
/// Serialises the iCloud merge/push and the local writes they make with the save writer's mirror hook.
static SYNC: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct CloudWrites {
    local_changed: bool,
    pushed: bool,
}

impl CloudWrites {
    fn merge(&mut self, other: CloudWrites) {
        self.local_changed |= other.local_changed;
        self.pushed |= other.pushed;
    }
}

unsafe extern "C" {
    fn avalanche_tvos_game_center_report(identifiers: *const *const c_char, count: usize);
    fn avalanche_tvos_icloud_enabled() -> i32;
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

    let paths = MirrorPaths::new(home.join("Saves/ssxvprofile"));
    let _ = PATHS.set(paths.clone());

    // Plan D9/S8: every successful save is mirrored into `NSUserDefaults`, which survives a purge of Caches, and into
    // iCloud when the app carries the iCloud capability; a missing save is restored from either before the game reads
    // one.
    ssx_bevy::game_mode::on_saved(on_profile_saved);
    if let Err(e) = restore(&paths) {
        ssx_core::eprintln!("tvos: the save could not be restored: {e:#}");
    }
    watch_cloud_changes();
    report_achievements_file(&paths);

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
    if dlc.is_dir() && !env_off("SSX_DLC") {
        args.push("--dlc-root".into());
        args.push(dlc.to_string_lossy().into_owned());
        let tu = dlc.join(ssx_assets::content::title_update::TU_DIR);
        if tu.is_dir() && !env_off("SSX_TU") {
            args.push("--tu-root".into());
            args.push(tu.to_string_lossy().into_owned());
        }
    }
    let odr = data.join("Odr/index.tsv");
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

/// Whether the iCloud key-value sync runs: the app must carry the iCloud entitlement (`main.m` reads the generated
/// Info.plist flag), and `SSX_ICLOUD=off` skips it for an A/B run.
fn icloud_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let plist = unsafe { avalanche_tvos_icloud_enabled() } != 0;
        let env = !env_off("SSX_ICLOUD");
        plist && env
    })
}

/// Restores the files `Library/Caches` lost from `NSUserDefaults`, then merges the iCloud copies.
fn restore(paths: &MirrorPaths) -> Result<()> {
    let defaults = NSUserDefaults::standardUserDefaults();
    let save_at = restore_one(&defaults, SAVE_KEY, &paths.save)?;
    let ghosts_at = restore_one(&defaults, GHOSTS_KEY, &paths.ghosts)?;
    let _ = restore_one(&defaults, ACHIEVEMENTS_KEY, &paths.achievements)?;
    if icloud_enabled() {
        let writes = cloud_merge(paths, save_at, ghosts_at)?;
        if writes.local_changed {
            mirror_local(paths, tvos_cloud::now_ms());
        }
    }
    Ok(())
}

/// Puts a mirrored file back when the Caches copy is gone; returns the mirror's saved-at time (`Some(0)` for a
/// legacy mirror without one) when it restored the file.
fn restore_one(defaults: &NSUserDefaults, key: &str, path: &Path) -> Result<Option<u64>> {
    if path.exists() {
        return Ok(None);
    }
    let Some(data) = defaults.dataForKey(&NSString::from_str(key)) else {
        return Ok(None);
    };
    let blob = data.to_vec();
    let opened = tvos_cloud::open(&blob);
    let bytes = decompress(opened.body).with_context(|| format!("restoring {key}"))?;
    write_local(path, &bytes)?;
    info!("tvos: {} restored from NSUserDefaults ({} bytes)", path.display(), bytes.len());
    Ok(Some(opened.timestamp_ms.unwrap_or(0)))
}

/// The save writer's hook: after the profile and its asides are written, merge the achievements with iCloud, mirror
/// the files into `NSUserDefaults`, push the profile and ghosts to iCloud and report the unlocked achievements.
fn on_profile_saved(save: &Path) {
    let _guard = SYNC.lock().unwrap_or_else(PoisonError::into_inner);
    let paths = MirrorPaths::new(save.to_path_buf());
    let at = tvos_cloud::now_ms();
    let achievements = if icloud_enabled() {
        match cloud_push_after_save(&paths, at) {
            Ok(achievements) => achievements,
            Err(e) => {
                ssx_core::eprintln!("tvos: iCloud: {e:#}");
                read_achievements(&paths.achievements)
            }
        }
    } else {
        read_achievements(&paths.achievements)
    };
    mirror_local(&paths, at);
    if let Some(achievements) = &achievements {
        report_achievements(achievements);
    }
}

/// Mirrors the profile, its ghost file and its achievements into `NSUserDefaults` (called on the save writer's
/// thread after each write).
fn mirror_local(paths: &MirrorPaths, at_ms: u64) {
    let defaults = NSUserDefaults::standardUserDefaults();
    mirror_one(&defaults, SAVE_KEY, &paths.save, at_ms);
    mirror_one(&defaults, GHOSTS_KEY, &paths.ghosts, at_ms);
    mirror_one(&defaults, ACHIEVEMENTS_KEY, &paths.achievements, at_ms);
    defaults.synchronize();
}

fn mirror_one(defaults: &NSUserDefaults, key: &str, path: &Path, at_ms: u64) {
    let Ok(bytes) = std::fs::read(path) else { return };
    let body = match compress(&bytes) {
        Ok(blob) => blob,
        Err(e) => {
            warn!("tvos: {} is not mirrored: {e:#}", path.display());
            return;
        }
    };
    let sealed = tvos_cloud::seal(at_ms, &body);
    if sealed.len() > MIRROR_LIMIT {
        warn!(
            "tvos: {} compresses to {} bytes, over the {} bytes NSUserDefaults keeps: not mirrored",
            path.display(),
            body.len(),
            MIRROR_LIMIT
        );
        return;
    }
    let data = NSData::with_bytes(&sealed);
    let key = NSString::from_str(key);
    // SAFETY: `data` and `key` live across the call; NSUserDefaults is thread-safe.
    unsafe { defaults.setObject_forKey(Some(&data), &key) };
    info!("tvos: {} mirrored ({} bytes, {} compressed) under {key}", path.display(), bytes.len(), body.len());
}

/// Registers for iCloud key-value changes so a save from another Apple TV is pulled while the app runs.
fn watch_cloud_changes() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if !icloud_enabled() {
            return;
        }
        let block: block2::RcBlock<dyn Fn(NonNull<NSNotification>)> =
            block2::RcBlock::new(|_note: NonNull<NSNotification>| on_cloud_changed());
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: the observed name is a static Foundation notification name; the block captures nothing and lives
        // for the process's life (forgotten below, as does the observer token).
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSUbiquitousKeyValueStoreDidChangeExternallyNotification),
                None,
                None,
                &block,
            )
        };
        std::mem::forget(token);
        std::mem::forget(block);
    });
}

fn on_cloud_changed() {
    let Some(paths) = PATHS.get() else { return };
    let _guard = SYNC.lock().unwrap_or_else(PoisonError::into_inner);
    if !icloud_enabled() {
        return;
    }
    match cloud_merge(paths, None, None) {
        Ok(writes) => {
            if writes.local_changed {
                mirror_local(paths, tvos_cloud::now_ms());
                ssx_core::eprintln!("tvos: iCloud: changes pulled");
            }
        }
        Err(e) => ssx_core::eprintln!("tvos: iCloud: pull failed: {e:#}"),
    }
    report_achievements_file(paths);
}

/// The iCloud copy of the profile or ghost file and the local one: identical bytes stay; differing bytes go to the
/// newer saved-at time; a missing side restores or uploads the other.
fn cloud_merge(paths: &MirrorPaths, save_at: Option<u64>, ghosts_at: Option<u64>) -> Result<CloudWrites> {
    let store = NSUbiquitousKeyValueStore::defaultStore();
    let mut writes = CloudWrites::default();
    writes.merge(merge_cloud_file(&store, "profile", &paths.save, tvos_cloud::SAVE_KEY, save_at)?);
    writes.merge(merge_cloud_file(&store, "ghosts", &paths.ghosts, tvos_cloud::GHOSTS_KEY, ghosts_at)?);
    let (_, ach) = reconcile_achievements(&store, paths, tvos_cloud::now_ms());
    writes.merge(ach);
    if writes.pushed && !store.synchronize() {
        ssx_core::eprintln!("tvos: iCloud: synchronize reported a failure (quota or account)");
    }
    Ok(writes)
}

fn merge_cloud_file(
    store: &NSUbiquitousKeyValueStore,
    label: &str,
    path: &Path,
    key: &str,
    restored_at: Option<u64>,
) -> Result<CloudWrites> {
    let mut writes = CloudWrites::default();
    let local = match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {label} {}", path.display())),
    };
    let cloud = match read_cloud(store, key) {
        Ok(copy) => copy,
        Err(e) => {
            ssx_core::eprintln!("tvos: iCloud: {e}");
            None
        }
    };
    match (local, cloud) {
        (None, None) => {}
        (Some(bytes), None) => {
            set_cloud(store, key, &bytes, tvos_cloud::now_ms())?;
            writes.pushed = true;
            ssx_core::eprintln!("tvos: iCloud: {label} uploaded (no cloud copy)");
        }
        (None, Some((at, bytes))) => {
            write_local(path, &bytes)?;
            writes.local_changed = true;
            ssx_core::eprintln!("tvos: iCloud: {label} restored ({} bytes, saved at {at} ms)", bytes.len());
        }
        (Some(local), Some((at, cloud))) => {
            if local == cloud {
                return Ok(writes);
            }
            let local_at = restored_at.or_else(|| file_ms(path));
            match tvos_cloud::newer_side(local_at, Some(at)) {
                tvos_cloud::Side::Cloud => {
                    write_local(path, &cloud)?;
                    writes.local_changed = true;
                    ssx_core::eprintln!("tvos: iCloud: {label} replaced from the cloud copy");
                }
                tvos_cloud::Side::Local => {
                    set_cloud(store, key, &local, tvos_cloud::now_ms())?;
                    writes.pushed = true;
                    ssx_core::eprintln!("tvos: iCloud: {label} uploaded (this device's copy is newer)");
                }
            }
        }
    }
    Ok(writes)
}

/// After a local save: union the achievements with the cloud copy (writing the union locally and uploading it), then
/// push the profile and ghost file with `at_ms`.
fn cloud_push_after_save(paths: &MirrorPaths, at_ms: u64) -> Result<Option<ssx_assets::career::profile::Achievements>> {
    let store = NSUbiquitousKeyValueStore::defaultStore();
    let mut writes = CloudWrites::default();
    let (achievements, ach) = reconcile_achievements(&store, paths, at_ms);
    writes.merge(ach);
    writes.merge(push_cloud_file(&store, "profile", &paths.save, tvos_cloud::SAVE_KEY, at_ms)?);
    writes.merge(push_cloud_file(&store, "ghosts", &paths.ghosts, tvos_cloud::GHOSTS_KEY, at_ms)?);
    if writes.pushed && !store.synchronize() {
        ssx_core::eprintln!("tvos: iCloud: synchronize reported a failure (quota or account)");
    }
    Ok(achievements)
}

fn push_cloud_file(
    store: &NSUbiquitousKeyValueStore,
    label: &str,
    path: &Path,
    key: &str,
    at_ms: u64,
) -> Result<CloudWrites> {
    let mut writes = CloudWrites::default();
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(writes),
        Err(e) => return Err(e).with_context(|| format!("reading {label} {}", path.display())),
    };
    set_cloud(store, key, &bytes, at_ms)?;
    writes.pushed = true;
    Ok(writes)
}

/// Achievements are monotonic: the union of the local file and the cloud copy is written locally when it adds any
/// and uploaded when the cloud copy lacks any.
fn reconcile_achievements(
    store: &NSUbiquitousKeyValueStore,
    paths: &MirrorPaths,
    at_ms: u64,
) -> (Option<ssx_assets::career::profile::Achievements>, CloudWrites) {
    let mut writes = CloudWrites::default();
    let local = match ssx_assets::career::profile::Achievements::read_file(&paths.achievements) {
        Ok(achievements) => achievements,
        Err(e) => {
            ssx_core::eprintln!(
                "tvos: iCloud: the local achievements {} are not read ({e})",
                paths.achievements.display()
            );
            return (None, writes);
        }
    };
    let cloud = match read_cloud(store, tvos_cloud::ACHIEVEMENTS_KEY) {
        Ok(copy) => copy,
        Err(e) => {
            ssx_core::eprintln!("tvos: iCloud: {e}");
            None
        }
    };
    let cloud_achievements = match cloud {
        Some((_, bytes)) => match ssx_assets::career::profile::Achievements::parse(&bytes) {
            Ok(achievements) => Some(achievements),
            Err(e) => {
                ssx_core::eprintln!("tvos: iCloud: the cloud achievements are not read ({e})");
                None
            }
        },
        None => None,
    };
    let merged = match (&local, &cloud_achievements) {
        (None, None) => None,
        (Some(local), None) => Some(local.clone()),
        (None, Some(cloud)) => Some(cloud.clone()),
        (Some(local), Some(cloud)) => Some(tvos_cloud::union(local, cloud)),
    };
    let Some(merged) = merged else { return (None, writes) };
    if cloud_achievements.as_ref() != Some(&merged) {
        let text = merged.write();
        match set_cloud(store, tvos_cloud::ACHIEVEMENTS_KEY, text.as_bytes(), at_ms) {
            Ok(()) => {
                writes.pushed = true;
                ssx_core::eprintln!("tvos: iCloud: achievements uploaded ({} unlocked)", merged.unlocked.len());
            }
            Err(e) => ssx_core::eprintln!("tvos: iCloud: achievements upload failed: {e:#}"),
        }
    }
    if local.as_ref() != Some(&merged) {
        let text = merged.write();
        match write_local(&paths.achievements, text.as_bytes()) {
            Ok(()) => {
                writes.local_changed = true;
                ssx_core::eprintln!("tvos: iCloud: achievements merged locally ({} unlocked)", merged.unlocked.len());
            }
            Err(e) => {
                ssx_core::eprintln!(
                    "tvos: iCloud: achievements {} could not be written: {e:#}",
                    paths.achievements.display()
                );
            }
        }
    }
    (Some(merged), writes)
}

/// The iCloud key-value value: the sealed envelope around the compressed mirror body.
fn read_cloud(store: &NSUbiquitousKeyValueStore, key: &str) -> Result<Option<(u64, Vec<u8>)>, String> {
    let Some(data) = store.dataForKey(&NSString::from_str(key)) else {
        return Ok(None);
    };
    let blob = data.to_vec();
    let opened = tvos_cloud::open(&blob);
    let Some(at) = opened.timestamp_ms else {
        return Err(format!("{key}: no saved-at time"));
    };
    let bytes = decompress(opened.body).map_err(|e| format!("{key}: {e:#}"))?;
    Ok(Some((at, bytes)))
}

fn set_cloud(store: &NSUbiquitousKeyValueStore, key: &str, bytes: &[u8], at_ms: u64) -> Result<()> {
    let body = compress(bytes)?;
    let sealed = tvos_cloud::seal(at_ms, &body);
    if sealed.len() > CLOUD_LIMIT {
        bail!(
            "{key}: {} bytes ({} compressed), over the {CLOUD_LIMIT} bytes kept in the iCloud key-value store",
            bytes.len(),
            body.len()
        );
    }
    let data = NSData::with_bytes(&sealed);
    store.setData_forKey(Some(&data), &NSString::from_str(key));
    Ok(())
}

/// Writes a restored or merged file whole (the same atomic replace the save writer uses).
fn write_local(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        ssx_files::create_dir_all(dir)?;
    }
    ssx_files::replace(path, bytes, &ssx_files::Options::new())?;
    Ok(())
}

fn file_ms(path: &Path) -> Option<u64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// Reads the achievements file beside the profile when it is readable.
fn read_achievements(path: &Path) -> Option<ssx_assets::career::profile::Achievements> {
    match ssx_assets::career::profile::Achievements::read_file(path) {
        Ok(achievements) => achievements,
        Err(e) => {
            ssx_core::eprintln!("tvos: achievements {}: {e}", path.display());
            None
        }
    }
}

fn report_achievements_file(paths: &MirrorPaths) {
    if let Some(achievements) = read_achievements(&paths.achievements) {
        report_achievements(&achievements);
    }
}

/// Hands the unlocked achievement identifiers to the app shell, which reports them to Game Center when a player is
/// signed in and the app carries the Game Center entitlement (a no-op otherwise). The identifier is the catalogue's
/// `game_center` string, or the numeric id when it names none.
fn report_achievements(achievements: &ssx_assets::career::profile::Achievements) {
    let catalogue = ssx_assets::career::profile::achievements::catalogue();
    let mut identifiers = Vec::new();
    for id in achievements.ids() {
        let text = catalogue
            .by_id(id)
            .map(ssx_assets::career::profile::AchievementText::game_center_identifier)
            .unwrap_or_else(|| id.to_string());
        if let Ok(text) = CString::new(text) {
            identifiers.push(text);
        }
    }
    if identifiers.is_empty() {
        return;
    }
    let pointers: Vec<*const c_char> = identifiers.iter().map(|identifier| identifier.as_ptr()).collect();
    // SAFETY: `identifiers` owns the C strings and `pointers` is a live slice for the duration of the call; the shell
    // copies the identifiers before returning.
    unsafe { avalanche_tvos_game_center_report(pointers.as_ptr(), pointers.len()) };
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
