//! The Apple TV: pairing, the signed IPA, install, console and crash logs, the save.
//!
//! Everything goes through `xcrun devicectl` (Xcode 15 and later) except the archive and its export, which are
//! `xcodebuild`'s. Signing is automatic provisioning from the Apple ID signed in to Xcode (plan D2), so the team id is
//! detected from the Mac's signing identities when it is not given.
//!
//! The save: tvOS keeps the game's writable folder in `Library/Caches/ProjectAvalanche` (D9), which the system may
//! purge. Every install first copies it to `Game-Data/save-backups/<timestamp>/` (in the app's `appDataContainer` domain), and
//! `restore-save` puts one back.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::bundle::PlanContext;
use crate::tool;
use crate::util;
use crate::xcode;

/// A paired Apple TV as `devicectl` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub udid: String,
    pub name: String,
    pub os: String,
    pub model: String,
    pub state: String,
}

impl Device {
    fn describe(&self) -> String {
        format!("{} [{}] {} {} ({})", self.name, self.udid, self.model, self.os, self.state)
    }
}

/// `xcrun devicectl …` (the program is `xcrun`).
fn devicectl(args: &[OsString]) -> Result<()> {
    let mut all = vec![OsString::from("devicectl")];
    all.extend_from_slice(args);
    tool::run("xcrun", &all, None)
}

fn devicectl_capture(args: &[OsString]) -> Result<Vec<u8>> {
    let mut all = vec![OsString::from("devicectl")];
    all.extend_from_slice(args);
    Ok(tool::capture("xcrun", &all, None)?.stdout)
}

fn os(text: impl Into<OsString>) -> OsString {
    text.into()
}

/// The paired devices `devicectl` knows (`list devices --json-output -`).
pub fn list() -> Result<Vec<Device>> {
    let out = devicectl_capture(&[os("list"), os("devices"), os("--json-output"), os("-")]).context(
        "listing the paired devices failed: is the Apple TV on the same network (or on USB), in developer mode, and \
         paired in Xcode > Window > Devices and Simulators?",
    )?;
    let json: Value = serde_json::from_slice(&out).context("devicectl's device list is not JSON")?;
    Ok(devices_from_json(&json))
}

/// Reads both the older `hardwareProperties`/`deviceProperties` shape and the newer `properties` one.
fn devices_from_json(json: &Value) -> Vec<Device> {
    let mut out = Vec::new();
    let Some(devices) = json["result"]["devices"].as_array() else {
        return out;
    };
    for device in devices {
        let text = |path: &[&str]| -> Option<String> {
            let mut value = device;
            for key in path {
                value = &value[*key];
            }
            value.as_str().map(str::to_string)
        };
        let udid = text(&["hardwareProperties", "udid"])
            .or_else(|| text(&["properties", "udid"]))
            .or_else(|| text(&["identifier"]));
        let name = text(&["deviceProperties", "name"])
            .or_else(|| text(&["properties", "name"]))
            .or_else(|| text(&["identifier"]));
        let Some(udid) = udid else { continue };
        let model = text(&["hardwareProperties", "productType"])
            .or_else(|| text(&["properties", "productType"]))
            .or_else(|| text(&["hardwareProperties", "marketingName"]))
            .unwrap_or_default();
        let platform =
            text(&["hardwareProperties", "platform"]).or_else(|| text(&["properties", "platform"])).unwrap_or_default();
        let state = text(&["connectionProperties", "tunnelState"])
            .or_else(|| text(&["properties", "tunnelState"]))
            .or_else(|| text(&["deviceProperties", "bootState"]))
            .unwrap_or_default();
        // Keep the Apple TVs when the JSON says what a device is; otherwise list everything (an older devicectl).
        let known = !model.is_empty() || !platform.is_empty();
        let is_tv = model.starts_with("AppleTV") || platform.eq_ignore_ascii_case("tvos");
        if known && !is_tv {
            continue;
        }
        out.push(Device {
            udid,
            name: name.unwrap_or_default(),
            os: text(&["deviceProperties", "osVersionNumber"])
                .or_else(|| text(&["properties", "osVersionNumber"]))
                .unwrap_or_default(),
            model,
            state,
        });
    }
    out
}

/// The device named (or identified) by `want`, else the first paired Apple TV.
pub fn resolve(want: &str) -> Result<Device> {
    let devices = list()?;
    if devices.is_empty() {
        bail!(
            "no Apple TV is paired: turn on developer mode on the TV (Settings > System > Developer), pair it in \
             Xcode > Window > Devices and Simulators, and sign an Apple ID in to Xcode > Settings > Accounts"
        );
    }
    if want.is_empty() {
        return Ok(devices[0].clone());
    }
    devices.iter().find(|d| d.udid == want || d.name.eq_ignore_ascii_case(want)).cloned().with_context(|| {
        let known: Vec<String> = devices.iter().map(Device::describe).collect();
        format!("no paired Apple TV matches {want:?}; known: {}", known.join("; "))
    })
}

/// The team id of the Mac's first Apple Development identity, for automatic provisioning.
pub fn detect_team() -> Result<String> {
    let output = tool::capture("security", &[os("find-identity"), os("-v"), os("-p"), os("codesigning")], None)
        .context("reading the Mac's signing identities failed")?;
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        // "  1) ABC… \"Apple Development: Name (TEAMID1234)\""
        if let (Some(open), Some(close)) = (line.rfind('('), line.rfind(')'))
            && close > open
        {
            let team = &line[open + 1..close];
            if team.len() == 10 && team.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Ok(team.to_string());
            }
        }
    }
    bail!(
        "no Apple Development signing identity: sign an Apple ID in to Xcode > Settings > Accounts (Manage \
         Certificates), or pass --team <Apple Developer Team ID>"
    )
}

/// `devices`: print the paired Apple TVs.
pub struct Devices;

impl Devices {
    pub fn run(&self) -> Result<()> {
        let devices = list()?;
        if devices.is_empty() {
            bail!(
                "no Apple TV is paired: turn on developer mode on the TV (Settings > System > Developer), pair it in \
                 Xcode > Window > Devices and Simulators, and sign an Apple ID in to Xcode > Settings > Accounts"
            );
        }
        for device in devices {
            println!("{}", device.describe());
        }
        Ok(())
    }
}

/// `build-device`'s second half: `xcodebuild archive`, then `-exportArchive` writes the signed IPA.
pub struct Archive {
    pub project_dir: PathBuf,
    pub out: PathBuf,
    pub team: String,
    /// Re-export the existing archive (the 7-day renewal) instead of building a new one.
    pub export_only: bool,
    /// Export an unsigned IPA (`build-device --no-sign`).
    pub unsigned: bool,
}

impl Archive {
    pub fn run(&self, cx: &mut PlanContext) -> Result<()> {
        fs::create_dir_all(&self.out).with_context(|| format!("creating {}", self.out.display()))?;
        let archive = self.out.join("ProjectAvalanche.xcarchive");
        let xcodebuild = tool::which("xcodebuild", "install Xcode and its command line tools")?;
        if self.export_only {
            if !archive.is_dir() {
                bail!("no archive at {}: run `tvos-bundler build-device` once before --resign-only", archive.display());
            }
        } else {
            let args = archive_args(&self.project_dir, &archive, &self.team, self.unsigned);
            tool::run(&xcodebuild, &args, None)?;
        }
        let ipa = self.out.join(format!("{}.ipa", xcode::APP_NAME));
        if self.unsigned {
            package_unsigned_ipa(&archive, &ipa)?;
        } else {
            let plist = self.out.join("ExportOptions.plist");
            fs::write(&plist, export_options(&self.team)).with_context(|| format!("writing {}", plist.display()))?;
            let args = export_args(&archive, &self.out, &plist);
            tool::run(&xcodebuild, &args, None)?;
            if !ipa.is_file() {
                bail!("xcodebuild exported no {}", ipa.display());
            }
        }
        let signed = if self.unsigned { "unsigned" } else { "signed" };
        println!("{signed} IPA: {} ({})", ipa.display(), util::bytes(fs::metadata(&ipa).map_or(0, |m| m.len())));
        cx.ipa = Some(ipa);
        Ok(())
    }
}

/// Packages the unsigned `.app` from the archive as an IPA: `Payload/<App>.app` zipped.
fn package_unsigned_ipa(archive: &Path, ipa: &Path) -> Result<()> {
    let app = archive.join("Products/Applications").join(format!("{}.app", xcode::APP_NAME));
    if !app.is_dir() {
        bail!("the unsigned archive has no app at {}", app.display());
    }
    let staging = ipa.with_file_name(format!("{}-unsigned-{}", xcode::APP_NAME, std::process::id()));
    let payload = staging.join("Payload");
    fs::create_dir_all(&payload).with_context(|| format!("creating {}", payload.display()))?;
    tool::run("/bin/cp", &[os("-R"), app.as_os_str().to_os_string(), payload.as_os_str().to_os_string()], None)?;
    let result = zip_unsigned_ipa(&staging, &payload, ipa);
    let _ = fs::remove_dir_all(&staging);
    result
}

/// Zips a `Payload` folder (with the `.app` beside it) into `ipa`.
fn zip_unsigned_ipa(staging: &Path, payload: &Path, ipa: &Path) -> Result<()> {
    if ipa.exists() {
        fs::remove_file(ipa).with_context(|| format!("removing {}", ipa.display()))?;
    }
    let cwd = staging;
    let relative_payload = payload.strip_prefix(staging).context("Payload is outside the staging folder")?;
    tool::run(
        "/usr/bin/zip",
        &[os("-qry"), ipa.as_os_str().to_os_string(), relative_payload.as_os_str().to_os_string()],
        Some(cwd),
    )?;
    if !ipa.is_file() {
        bail!("zip produced no {}", ipa.display());
    }
    Ok(())
}

/// `xcodebuild archive` for the Apple TV: automatic signing with the team, or unsigned.
pub fn archive_args(project_dir: &Path, archive: &Path, team: &str, unsigned: bool) -> Vec<OsString> {
    let mut args = vec![
        os("-project"),
        project_dir.join(format!("{}.xcodeproj", xcode::APP_NAME)).into_os_string(),
        os("-scheme"),
        os(xcode::SCHEME),
        os("-configuration"),
        os("Release"),
        os("-sdk"),
        os("appletvos"),
        os("-archivePath"),
        archive.as_os_str().to_os_string(),
    ];
    if unsigned {
        args.push(os("CODE_SIGNING_ALLOWED=NO"));
    } else {
        args.push(os("-allowProvisioningUpdates"));
        args.push(os(format!("DEVELOPMENT_TEAM={team}")));
        args.push(os("CODE_SIGN_STYLE=Automatic"));
    }
    // Skip dSYM generation: the debug symbols are not part of the loop's output.
    args.push(os("DEBUG_INFORMATION_FORMAT=dwarf"));
    args.push(os("archive"));
    args
}

/// `xcodebuild -exportArchive`: a development-signed `.ipa` for the paired Apple TV.
pub fn export_args(archive: &Path, out: &Path, plist: &Path) -> Vec<OsString> {
    vec![
        os("-exportArchive"),
        os("-archivePath"),
        archive.as_os_str().to_os_string(),
        os("-exportPath"),
        out.as_os_str().to_os_string(),
        os("-exportOptionsPlist"),
        plist.as_os_str().to_os_string(),
        os("-allowProvisioningUpdates"),
    ]
}

/// The `ExportOptions.plist` for a development install.
fn export_options(team: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>method</key>
	<string>development</string>
	<key>signingStyle</key>
	<string>automatic</string>
	<key>teamID</key>
	<string>{team}</string>
	<key>compileBitcode</key>
	<false/>
	<key>destination</key>
	<string>export</string>
</dict>
</plist>
"#
    )
}

/// The fast dev loop's one-time mirror seed: a fresh container's in-app sync of ~18,569 files exceeds tvOS's 20 s
/// launch watchdog (`0x8BADF00D`), so copy the staged tree and its manifest state over CoreDevice once, then let the
/// app's own sync handle later incremental changes.
pub struct DevSeed {
    pub game_data: PathBuf,
    pub url: String,
}

/// `install`: the save is backed up, the IPA (or signed `.app` of a dev build) installed, and optionally launched.
pub struct Install {
    pub device: String,
    /// The IPA or a signed `.app` directory (`devicectl install app` takes either).
    pub ipa: PathBuf,
    pub bundle_id: String,
    /// Where the save is copied to before the install; `None` skips the backup.
    pub backup: Option<PathBuf>,
    /// Launch after installing (the `dev` command leaves this off when its console step launches instead).
    pub launch: bool,
    /// Seed the dev-data mirror when this app container has none yet (`dev`).
    pub dev_seed: Option<DevSeed>,
}

impl Install {
    pub fn run(&self) -> Result<()> {
        let is_app = self.ipa.is_dir();
        if !self.ipa.exists() {
            bail!("{} is not there: run `tvos-bundler build-device` (or `tvos-bundler dev`) first", self.ipa.display());
        }
        let device = resolve(&self.device)?;
        if let Some(backup) = &self.backup {
            backup_save(&device, &self.bundle_id, backup)?;
        }
        let kind = if is_app { "app" } else { "IPA" };
        println!("installing {kind} {} on {}", self.ipa.display(), device.describe());
        devicectl(&[
            os("device"),
            os("install"),
            os("app"),
            os("--device"),
            os(device.udid.clone()),
            self.ipa.as_os_str().to_os_string(),
        ])?;
        if let Some(seed) = &self.dev_seed {
            seed_dev_mirror(&device, &self.bundle_id, seed)?;
        }
        if self.launch {
            println!("launching {}", self.bundle_id);
            devicectl(&[
                os("device"),
                os("process"),
                os("launch"),
                os("--device"),
                os(device.udid),
                os(self.bundle_id.clone()),
            ])?;
        }
        Ok(())
    }
}

/// Seeds `Library/Caches/ProjectAvalanche/DevData` when the app container has no `.sync.tsv` yet. Once seeded the
/// app's sync sees the state file and only fetches changed files itself.
fn seed_dev_mirror(device: &Device, bundle_id: &str, seed: &DevSeed) -> Result<()> {
    let game_data = &seed.game_data;
    if !game_data.is_dir() {
        bail!("the staged GameData is missing at {}: run `tvos-bundler stage` first", game_data.display());
    }
    let tmp = std::env::temp_dir().join(format!("avalanche-devdata-{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let copied = devicectl_capture(&[
        os("device"),
        os("copy"),
        os("from"),
        os("--device"),
        os(device.udid.clone()),
        os("--domain-type"),
        os("appDataContainer"),
        os("--domain-identifier"),
        os(bundle_id),
        os("--source"),
        os("Library/Caches/ProjectAvalanche/DevData/.sync.tsv"),
        os("--destination"),
        tmp.as_os_str().to_os_string(),
    ]);
    let seeded = copied.is_ok() && tmp.metadata().is_ok_and(|m| m.len() > 0);
    let _ = fs::remove_file(&tmp);
    if seeded {
        return Ok(());
    }
    let manifest = tool::capture(
        "curl",
        &[os("-fsS"), os(format!("{}/manifest", seed.url.trim_end_matches('/')))],
        None,
    )
    .context("fetching the dev-data manifest (is `tvos-bundler dev-data` running?)")?
    .stdout;
    println!(
        "dev seed: the app container has no dev-data mirror; seeding {} via CoreDevice (the in-app first sync of \
         ~18,569 files exceeds tvOS's 20 s launch watchdog)",
        game_data.display()
    );
    devicectl(&[
        os("device"),
        os("copy"),
        os("to"),
        os("--device"),
        os(device.udid.clone()),
        os("--domain-type"),
        os("appDataContainer"),
        os("--domain-identifier"),
        os(bundle_id),
        os("--remove-existing-content"),
        os("true"),
        os("--source"),
        game_data.as_os_str().to_os_string(),
        os("--destination"),
        os("Library/Caches/ProjectAvalanche/DevData"),
    ])?;
    fs::write(&tmp, manifest).with_context(|| format!("writing {}", tmp.display()))?;
    let result = devicectl(&[
        os("device"),
        os("copy"),
        os("to"),
        os("--device"),
        os(device.udid.clone()),
        os("--domain-type"),
        os("appDataContainer"),
        os("--domain-identifier"),
        os(bundle_id),
        os("--source"),
        tmp.as_os_str().to_os_string(),
        os("--destination"),
        os("Library/Caches/ProjectAvalanche/DevData/.sync.tsv"),
    ]);
    let _ = fs::remove_file(&tmp);
    result.context("copying the dev-data manifest state")?;
    println!("dev seed: mirror seeded; the next launcher run syncs only changed files");
    Ok(())
}

/// Copies the game's save folder out of the app's container (a first install has none: a note, not a failure).
fn backup_save(device: &Device, bundle_id: &str, to: &Path) -> Result<()> {
    fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let result = devicectl(&[
        os("device"),
        os("copy"),
        os("from"),
        os("--device"),
        os(device.udid.clone()),
        os("--domain-type"),
        os("appDataContainer"),
        os("--domain-identifier"),
        os(bundle_id),
        os("--source"),
        os("Library/Caches/ProjectAvalanche/Saves"),
        os("--destination"),
        to.as_os_str().to_os_string(),
    ]);
    match result {
        Ok(()) => println!("the save is backed up in {}", to.display()),
        Err(e) => println!("note: no save to back up yet ({e})"),
    }
    Ok(())
}

/// `logs`: the app's console for a while, then the system's crash logs (where a Jetsam kill is recorded).
pub struct Logs {
    pub device: String,
    pub bundle_id: String,
    pub out: PathBuf,
    pub seconds: Option<u64>,
    /// Set `SSX_PERF_DIR` and copy the perf tables out of the app's container.
    pub perf: bool,
    /// `K=V` variables for the app (`DEVICECTL_CHILD_<K>`).
    pub env: Vec<String>,
    /// The game's own arguments after `--`.
    pub args: Vec<String>,
}

impl Logs {
    pub fn run(&self) -> Result<()> {
        let device = resolve(&self.device)?;
        fs::create_dir_all(&self.out).with_context(|| format!("creating {}", self.out.display()))?;
        let log_path = self.out.join("console.log");
        let log = fs::File::create(&log_path).with_context(|| format!("creating {}", log_path.display()))?;
        let budget = self.seconds.unwrap_or(60);
        println!(
            "launching {} on {} for {budget}s; the console goes to {}",
            self.bundle_id,
            device.describe(),
            log_path.display()
        );
        // The device launch takes a few seconds before the app's perf clock starts, so leave more margin than the
        // Simulator's `budget - 2` for the app's own `SSX_PERF_EXIT` to end the process before the bridge is cut.
        let perf_exit = self.perf.then(|| budget.saturating_sub(8).max(5));
        let mut command = std::process::Command::new("xcrun");
        if let Some(exit) = perf_exit {
            command.env("DEVICECTL_CHILD_SSX_PERF_DIR", "perf");
            command.env("DEVICECTL_CHILD_SSX_PERF_EXIT", exit.to_string());
            command.env("DEVICECTL_CHILD_SSX_PERF_WINDOW", "2");
        }
        // After the perf defaults, so an explicit `--env SSX_PERF_WINDOW=1` (or HITCH) overrides them.
        for pair in &self.env {
            let (key, value) = pair.split_once('=').with_context(|| format!("--env {pair}: K=V"))?;
            command.env(format!("DEVICECTL_CHILD_{key}"), value);
        }
        command.args([
            os("devicectl"),
            os("device"),
            os("process"),
            os("launch"),
            os("--console"),
            os("--terminate-existing"),
            os("--device"),
            os(device.udid.clone()),
            os(self.bundle_id.clone()),
        ]);
        if !self.args.is_empty() {
            command.arg("--").args(&self.args);
        }
        let mut child = command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::from(log.try_clone()?))
            .stderr(std::process::Stdio::from(log))
            .spawn()
            .context("launching the app with --console")?;
        let started = Instant::now();
        while child.try_wait().context("waiting for the app")?.is_none() {
            if started.elapsed() >= Duration::from_secs(budget) {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if child.try_wait().context("waiting for the app")?.is_none() {
            println!("{budget}s up: stopping the console bridge (the app keeps running)");
            let _ = child.kill();
        }
        let _ = child.wait();
        if self.perf {
            if let Err(e) = copy_perf(&device, &self.bundle_id, &self.out) {
                println!("note: the perf files were not copied out ({e:#})");
            }
        }

        // The crash logs hold a JetsamEvent when tvOS killed the app for memory (plan S7).
        let crash_dir = self.out.join("crashlogs");
        match devicectl(&[
            os("device"),
            os("copy"),
            os("from"),
            os("--device"),
            os(device.udid),
            os("--domain-type"),
            os("systemCrashLogs"),
            os("--source"),
            os("."),
            os("--destination"),
            crash_dir.as_os_str().to_os_string(),
        ]) {
            Ok(()) => {
                println!("the system's crash logs are in {}", crash_dir.display());
                print_jetsam_summary(&crash_dir, "ProjectAvalanche");
            }
            Err(e) => println!("note: the crash logs could not be fetched ({e})"),
        }
        Ok(())
    }
}

/// The parts of a JetsamEvent report worth printing after a run.
#[derive(Clone, Debug, PartialEq, Eq)]
struct JetsamReport {
    process: String,
    pid: Option<u64>,
    reason: String,
    rpages: Option<u64>,
    internal: Option<u64>,
    external: Option<u64>,
    compressed: Option<u64>,
    free_pages: Option<u64>,
    page_size: u64,
}

impl JetsamReport {
    fn mib(&self, pages: u64) -> String {
        format!("{:.0} MiB", pages.saturating_mul(self.page_size) as f64 / (1024.0 * 1024.0))
    }

    fn summary(&self) -> String {
        let mut parts = vec![format!("reason {}", self.reason)];
        if let Some(pid) = self.pid {
            parts.push(format!("pid {pid}"));
        }
        for (label, field) in [
            ("rpages", self.rpages),
            ("internal", self.internal),
            ("external", self.external),
            ("compressed", self.compressed),
        ] {
            if let Some(pages) = field {
                parts.push(format!("{label} {pages} ({})", self.mib(pages)));
            }
        }
        if let Some(free) = self.free_pages {
            parts.push(format!("free system pages {free} ({})", self.mib(free)));
        }
        format!("{}: {}", self.process, parts.join(", "))
    }
}

fn json_number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_i64().filter(|n| *n >= 0).map(|n| n as u64))
}

fn field_u64(value: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| value.get(*k).and_then(json_number))
}

fn field_text(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| value.get(*k).and_then(Value::as_str).map(str::to_string))
}

/// Parses a `.ips` report (one JSON document, or a header line followed by the payload line) and returns the entry for
/// `process` (or the largest process when it is the only named one).
fn parse_jetsam(text: &str, process: &str) -> Option<JetsamReport> {
    fn documents(text: &str) -> Vec<Value> {
        let mut out = Vec::new();
        if let Ok(v) = serde_json::from_str::<Value>(text) {
            out.push(v);
        }
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('{')
                && let Ok(v) = serde_json::from_str::<Value>(line)
                && !out.iter().any(|o| o == &v)
            {
                out.push(v);
            }
        }
        if out.is_empty()
            && let (Some(a), Some(b)) = (text.find('{'), text.rfind('}'))
            && let Ok(v) = serde_json::from_str::<Value>(&text[a..=b])
        {
            out.push(v);
        }
        out
    }

    let docs = documents(text);
    let payload = docs.iter().find(|v| v.get("processes").is_some()).or_else(|| docs.first())?;
    let page_size = field_u64(payload, &["pageSize", "page_size"]).unwrap_or(16_384);
    let free_pages = field_u64(payload, &["freePages", "free_pages", "systemFreePages", "freeSystemPages"]);
    let top_reason = field_text(payload, &["reason"]).unwrap_or_default();
    let processes = payload.get("processes").and_then(Value::as_array);
    let entry = processes
        .and_then(|list| {
            list.iter().find(|p| field_text(p, &["name", "procName", "process"]).is_some_and(|n| n == process))
        })
        .or_else(|| {
            let largest = field_text(payload, &["largestProcess"])?;
            processes.and_then(|list| {
                list.iter().find(|p| field_text(p, &["name", "procName", "process"]).as_deref() == Some(&largest))
            })
        })?;
    let name = field_text(entry, &["name", "procName", "process"]).unwrap_or_else(|| process.to_string());
    if name != process {
        return None;
    }
    let reason = field_text(entry, &["reason"]).filter(|r| !r.is_empty()).unwrap_or(top_reason);
    Some(JetsamReport {
        process: name,
        pid: field_u64(entry, &["pid"]),
        reason: if reason.is_empty() { "unknown".into() } else { reason },
        rpages: field_u64(entry, &["rpages", "residentPages"]),
        internal: field_u64(entry, &["internal", "internalPages"]),
        external: field_u64(entry, &["external", "externalPages"]),
        compressed: field_u64(entry, &["compressed", "compressedPages"]),
        free_pages,
        page_size: field_u64(entry, &["pageSize", "page_size"]).unwrap_or(page_size),
    })
}

/// Prints the newest matching JetsamEvent in `dir` (a memory kill), or says there was none.
fn print_jetsam_summary(dir: &Path, process: &str) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    files.retain(|p| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("JetsamEvent") && n.ends_with(".ips"))
    });
    files.sort();
    let mut matched = 0;
    for path in &files {
        let Ok(text) = fs::read_to_string(path) else { continue };
        let Some(report) = parse_jetsam(&text, process) else { continue };
        println!("jetsam: {}: {}", path.file_name().and_then(|n| n.to_str()).unwrap_or("?"), report.summary());
        matched += 1;
    }
    if matched == 0 {
        println!("jetsam: no JetsamEvent for {process} in {}", dir.display());
    }
}

/// Copies the app's perf folder out of its container into the run folder.
fn copy_perf(device: &Device, bundle_id: &str, out: &Path) -> Result<()> {
    let result = devicectl(&[
        os("device"),
        os("copy"),
        os("from"),
        os("--device"),
        os(device.udid.clone()),
        os("--domain-type"),
        os("appDataContainer"),
        os("--domain-identifier"),
        os(bundle_id),
        os("--source"),
        os("Library/Caches/ProjectAvalanche/perf"),
        os("--destination"),
        out.as_os_str().to_os_string(),
    ]);
    match result {
        Ok(()) => println!("the perf tables are in {}", out.display()),
        Err(e) => println!("note: no perf tables to fetch ({e})"),
    }
    Ok(())
}

/// `restore-save`: puts a backed-up save folder back into the app's container.
pub struct RestoreSave {
    pub device: String,
    pub bundle_id: String,
    pub from: PathBuf,
}

impl RestoreSave {
    pub fn run(&self) -> Result<()> {
        if !self.from.is_dir() {
            bail!("{} is not a save backup folder", self.from.display());
        }
        let device = resolve(&self.device)?;
        println!("restoring {} to {}", self.from.display(), device.describe());
        devicectl(&[
            os("device"),
            os("copy"),
            os("to"),
            os("--device"),
            os(device.udid),
            os("--domain-type"),
            os("appDataContainer"),
            os("--domain-identifier"),
            os(self.bundle_id.clone()),
            os("--source"),
            self.from.as_os_str().to_os_string(),
            os("--destination"),
            os("Library/Caches/ProjectAvalanche/Saves"),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_device_json() {
        let json: Value = serde_json::from_str(
            r#"{"result":{"devices":[
                {"identifier":"ID-1","hardwareProperties":{"udid":"TV-1","productType":"AppleTV11,1","platform":"tvOS"},
                 "deviceProperties":{"name":"Living Room","osVersionNumber":"26.0","bootState":"booted"},
                 "connectionProperties":{"tunnelState":"connected"}},
                {"identifier":"PHONE","hardwareProperties":{"udid":"P-1","productType":"iPhone17,1","platform":"iOS"},
                 "deviceProperties":{"name":"Phone"}}
            ]}}"#,
        )
        .unwrap();
        let devices = devices_from_json(&json);
        assert_eq!(devices.len(), 1, "the iPhone is not an Apple TV");
        assert_eq!(
            devices[0],
            Device {
                udid: "TV-1".into(),
                name: "Living Room".into(),
                os: "26.0".into(),
                model: "AppleTV11,1".into(),
                state: "connected".into(),
            }
        );
    }

    #[test]
    fn reads_the_newer_properties_shape() {
        let json: Value = serde_json::from_str(
            r#"{"result":{"devices":[{"identifier":"X","properties":{"name":"Den","osVersionNumber":"26.1",
                 "productType":"AppleTV11,1","platform":"tvOS","tunnelState":"connected"}}]}}"#,
        )
        .unwrap();
        let devices = devices_from_json(&json);
        assert_eq!(devices[0].name, "Den");
        assert_eq!(devices[0].udid, "X");
        assert_eq!(devices[0].os, "26.1");
    }

    #[test]
    fn archive_and_export_arguments() {
        let args: Vec<String> = archive_args(Path::new("/s/xcode"), Path::new("/d/a.xcarchive"), "AB12CD34EF", false)
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"/s/xcode/ProjectAvalanche.xcodeproj".to_string()));
        assert!(args.contains(&"appletvos".to_string()));
        assert!(args.contains(&"DEVELOPMENT_TEAM=AB12CD34EF".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("archive"));

        let args: Vec<String> = archive_args(Path::new("/s/xcode"), Path::new("/d/a.xcarchive"), "AB12CD34EF", true)
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"CODE_SIGNING_ALLOWED=NO".to_string()));
        assert!(!args.iter().any(|a| a.starts_with("DEVELOPMENT_TEAM")));

        let args: Vec<String> =
            export_args(Path::new("/d/a.xcarchive"), Path::new("/d"), Path::new("/d/ExportOptions.plist"))
                .into_iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
        assert_eq!(args[0], "-exportArchive");
        assert!(args.contains(&"/d/a.xcarchive".to_string()));
        assert!(args.contains(&"-allowProvisioningUpdates".to_string()));
    }

    #[test]
    fn the_export_options_are_a_development_export() {
        let plist = export_options("AB12CD34EF");
        assert!(plist.contains("<string>development</string>"));
        assert!(plist.contains("<string>automatic</string>"));
        assert!(plist.contains("<string>AB12CD34EF</string>"));
    }

    #[test]
    fn packages_the_unsigned_app_into_an_ipa() {
        let root = std::env::temp_dir().join(format!("tvos-bundler-ipa-{}", std::process::id()));
        let staging = root.join("staging");
        let payload = staging.join("Payload");
        let app = payload.join("ProjectAvalanche.app");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("binary"), b"hi").unwrap();
        let ipa = root.join("ProjectAvalanche.ipa");
        zip_unsigned_ipa(&staging, &payload, &ipa).unwrap();
        assert!(ipa.is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_a_jetsam_event_for_the_app() {
        let text = r#"{"bug_type":"298","timestamp":"2026-12-20 13:35:31.00 +0100","os_version":"AppleTVOS 27.2 (24K150)","pageSize":16384,"reason":"highwater","freePages":4427,"processes":[{"name":"Other","pid":1,"rpages":10},{"name":"ProjectAvalanche","pid":4242,"reason":"per-process-limit","rpages":167121,"internal":124919,"external":22100,"compressed":3000}]}"#;
        let report = parse_jetsam(text, "ProjectAvalanche").unwrap();
        assert_eq!(report.reason, "per-process-limit");
        assert_eq!(report.pid, Some(4242));
        assert_eq!(report.rpages, Some(167121));
        assert_eq!(report.internal, Some(124919));
        assert_eq!(report.free_pages, Some(4427));
        assert_eq!(report.mib(124919), "1952 MiB");
        let line = report.summary();
        assert!(line.contains("reason per-process-limit"), "{line}");
        assert!(line.contains("internal 124919 (1952 MiB)"), "{line}");
        assert!(line.contains("free system pages 4427 (69 MiB)"), "{line}");
        assert!(parse_jetsam(text, "NotRunning").is_none(), "another app's report is not ours");
    }

    #[test]
    fn parses_the_header_and_payload_line_ips_shape() {
        let text = "{\"bug_type\":\"298\"}\n{\"pageSize\":16384,\"reason\":\"highwater\",\"largestProcess\":\"ProjectAvalanche\",\"processes\":[{\"name\":\"ProjectAvalanche\",\"rpages\":100}]}\n";
        let report = parse_jetsam(text, "ProjectAvalanche").unwrap();
        assert_eq!(report.rpages, Some(100));
        assert_eq!(report.reason, "highwater");
    }
}
