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

/// `install`: the save is backed up, the IPA installed and launched.
pub struct Install {
    pub device: String,
    pub ipa: PathBuf,
    pub bundle_id: String,
    /// Where the save is copied to before the install; `None` skips the backup.
    pub backup: Option<PathBuf>,
}

impl Install {
    pub fn run(&self) -> Result<()> {
        if !self.ipa.is_file() {
            bail!("{} is not there: run `tvos-bundler build-device` first", self.ipa.display());
        }
        let device = resolve(&self.device)?;
        if let Some(backup) = &self.backup {
            backup_save(&device, &self.bundle_id, backup)?;
        }
        println!("installing {} on {}", self.ipa.display(), device.describe());
        devicectl(&[
            os("device"),
            os("install"),
            os("app"),
            os("--device"),
            os(device.udid.clone()),
            self.ipa.as_os_str().to_os_string(),
        ])?;
        println!("launching {}", self.bundle_id);
        devicectl(&[
            os("device"),
            os("process"),
            os("launch"),
            os("--device"),
            os(device.udid),
            os(self.bundle_id.clone()),
        ])
    }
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
        let perf_exit = self.perf.then(|| budget.saturating_sub(2).max(5));
        let mut command = std::process::Command::new("xcrun");
        if let Some(exit) = perf_exit {
            command.env("DEVICECTL_CHILD_SSX_PERF_DIR", "perf");
            command.env("DEVICECTL_CHILD_SSX_PERF_EXIT", exit.to_string());
            command.env("DEVICECTL_CHILD_SSX_PERF_WINDOW", "2");
        }
        let mut child = command
            .args([
                os("devicectl"),
                os("device"),
                os("process"),
                os("launch"),
                os("--console"),
                os("--terminate-existing"),
                os("--device"),
                os(device.udid.clone()),
                os(self.bundle_id.clone()),
            ])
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
            os("--username"),
            os("mobile"),
            os("--source"),
            os("."),
            os("--destination"),
            crash_dir.as_os_str().to_os_string(),
        ]) {
            Ok(()) => println!("the system's crash logs are in {}", crash_dir.display()),
            Err(e) => println!("note: the crash logs could not be fetched ({e})"),
        }
        Ok(())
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
}
