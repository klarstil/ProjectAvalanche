//! `sim`: install the app on a booted Apple TV Simulator, run it, and keep the evidence.
//!
//! This is the plan's demo harness, ported from `sim-demo.sh` so there is one implementation: the script is a thin
//! wrapper around this command. It
//! - boots a named Apple TV 4K (creating one with `simctl create` when none exists); with no name it takes the newest
//!   tvOS runtime, the newest generation, and that generation's 1080p variant when the runtime has one. The game renders
//!   at 1080p (the present sprite upscales), so a 4K Simulator window only adds host-side present cost to the numbers.
//! - installs and launches the app with `simctl launch --console-pty`, its console in `<out>/console.log`,
//! - fails when the app's log says `panicked` or it exits non-zero, and prints where everything is.
//!
//! It records no video and takes no screenshots: `simctl io recordVideo` and `screenshot` are 4K encodes/readbacks on
//! the host, and they cost the very frames a run is meant to measure (a 4K screenshot lands as a multi-second hitch in
//! the frame time).
//!
//! The budget is this command's `--seconds` (default 120); the app's own arguments go after `--`.

use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::bundle::PlanContext;
use crate::tool;

/// The budget when `--seconds` is not given.
const DEFAULT_SECONDS: u64 = 120;

pub struct Sim {
    /// The `.app`; the Xcode step hands one over when the command built it.
    pub app: Option<PathBuf>,
    pub bundle_id: Option<String>,
    pub out: PathBuf,
    pub seconds: Option<u64>,
    /// The Simulator's name or UDID; default the newest Apple TV 4K at 1080p.
    pub device: Option<String>,
    /// The app's own arguments (after `--`).
    pub args: Vec<String>,
    /// Set `SSX_PERF_DIR` and copy `perf.tsv` / `hitches.tsv` / `pipelines.tsv` out of the app's container.
    pub perf: bool,
    /// `K=V` variables for the app (`SSX_SUN_SHADOW=off`, `SSX_FPS_CAP=off`, …).
    pub env: Vec<String>,
}

impl Sim {
    pub fn run(&self, cx: &mut PlanContext) -> Result<()> {
        let app = self
            .app
            .clone()
            .or_else(|| cx.app.clone())
            .context("sim needs a .app: run `tvos-bundler xcode --stage …` first or pass --app <path>")?;
        if !app.is_dir() {
            bail!("{} is not an .app folder", app.display());
        }
        let bundle_id = self
            .bundle_id
            .clone()
            .or_else(|| cx.bundle_id.clone())
            .context("sim needs the bundle id: pass --bundle-id or run the xcode step first")?;
        fs::create_dir_all(&self.out).with_context(|| format!("creating {}", self.out.display()))?;

        let device = ensure_device(self.device.as_deref())?;
        boot(&device.udid)?;
        install(&device.udid, &app)?;

        let log_path = self.out.join("console.log");
        let log = File::create(&log_path).with_context(|| format!("creating {}", log_path.display()))?;
        let budget = self.seconds.unwrap_or(DEFAULT_SECONDS);
        // The perf run exits itself a little before the harness's budget, so the last window is written and the
        // console bridge ends cleanly instead of being terminated mid-write.
        let perf_exit = self.perf.then(|| budget.saturating_sub(2).max(5));
        let mut child = launch(&device.udid, &bundle_id, &self.args, log, perf_exit, &self.env)?;
        println!(
            "sim: launched {bundle_id} on {} [{}] ({}) ; console log {}",
            device.name,
            device.udid,
            device.runtime,
            log_path.display()
        );

        let started = Instant::now();
        while child.try_wait().context("waiting for the app")?.is_none() {
            if started.elapsed().as_secs() >= budget {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if child.try_wait().context("waiting for the app")?.is_none() {
            println!("sim: {budget}s up; terminating the app");
            let _ = tool::capture(simctl(), &[os("terminate"), os(&device.udid), os(&bundle_id)], None);
            // The `--console-pty` bridge can outlive the app; do not wait for it forever.
            let deadline = Instant::now() + Duration::from_secs(10);
            while child.try_wait().context("waiting for the app")?.is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            if child.try_wait().context("waiting for the app")?.is_none() {
                println!("sim: the console bridge did not end; stopping it");
                let _ = child.kill();
            }
        }
        let status = child.wait().context("waiting for the app")?;
        if self.perf {
            // The app writes into its own container; a failed copy must not hide the run's other evidence.
            if let Err(e) = copy_perf(&device.udid, &bundle_id, &self.out) {
                println!("sim: the perf files were not copied out ({e:#})");
            }
        }
        println!("sim: console log {} ({} bytes)", log_path.display(), fs::metadata(&log_path).map_or(0, |m| m.len()));

        let log_text = fs::read_to_string(&log_path).unwrap_or_default();
        let panic = log_text.lines().find(|line| line.contains("panicked")).map(str::to_string);
        if let Some(line) = panic {
            bail!("the app panicked: {line}\nfull console: {}", log_path.display());
        }
        // `tvos.rs` prints a fatal startup failure as a bare `error: …` (and `simctl` still reports 0), so a run that
        // never reached Bevy would otherwise read "exited cleanly".
        if let Some(line) = log_text.lines().find(|line| line.starts_with("error: ")) {
            bail!("the app failed to start: {line}\nfull console: {}", log_path.display());
        }
        if !status.success() {
            bail!("the app exited with {status}\nfull console: {}", log_path.display());
        }
        println!("sim: the app ran for {}s and exited cleanly", started.elapsed().as_secs());
        Ok(())
    }
}

/// A Simulator device of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub udid: String,
    pub name: String,
    pub state: String,
    pub runtime: String,
    /// The runtime's version (`(27, 2)` for `…SimRuntime.tvOS-27-2`).
    pub version: (u32, u32),
}

fn simctl() -> OsString {
    OsString::from("xcrun")
}

fn os(text: &str) -> OsString {
    OsString::from(text)
}

/// `xcrun simctl …` with `simctl` first.
fn simctl_args(args: &[OsString]) -> Vec<OsString> {
    let mut all = vec![os("simctl")];
    all.extend_from_slice(args);
    all
}

fn simctl_run(args: &[OsString]) -> Result<()> {
    tool::run(simctl(), &simctl_args(args), None)
}

fn simctl_capture(args: &[OsString]) -> Result<String> {
    let output = tool::capture(simctl(), &simctl_args(args), None)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The named device, else the newest Apple TV (newest tvOS runtime, then newest generation, then its 1080p variant),
/// else a newly created one.
///
/// The newest runtime matters: the app's deployment target is tvOS 26.0, so a tvOS 17.2 simulator cannot install it.
/// `simctl`'s JSON lists the runtimes oldest first, so "the first Apple TV" would be the oldest one.
fn ensure_device(requested: Option<&str>) -> Result<Device> {
    let json: Value = serde_json::from_str(&simctl_capture(&[os("list"), os("devices"), os("--json")])?)
        .context("simctl list devices --json is not JSON")?;
    let devices = devices_from_json(&json);
    let device = if let Some(want) = requested {
        match devices.iter().find(|d| d.udid == want || d.name == want) {
            Some(device) => device.clone(),
            None => {
                println!("sim: no Simulator named {want}; creating one");
                create_device(Some(want))?
            }
        }
    } else if let Some(device) = best_device(&devices) {
        device.clone()
    } else {
        create_device(None)?
    };
    check_runtime(&device)?;
    Ok(device)
}

/// The best existing Apple TV: the newest tvOS runtime, then the newest generation (4th over 3rd), then that
/// generation's 1080p variant over its 4K one.
fn best_device(devices: &[Device]) -> Option<&Device> {
    devices
        .iter()
        .filter(|d| d.name.contains("Apple TV"))
        .max_by_key(|d| (d.version, generation(&d.name), is_1080p(&d.name)))
}

/// The runtime's version from its identifier (`…SimRuntime.tvOS-27-2` → `(27, 2)`).
fn runtime_version(runtime: &str) -> (u32, u32) {
    let tail = runtime.rsplit("tvOS-").next().unwrap_or_default();
    let mut parts = tail.split('-').filter_map(|p| p.parse::<u32>().ok());
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// The generation in a device type's name (`Apple TV 4K (4th generation)` → 4; 0 without one). A 1080p device type
/// carries a second suffix (`Apple TV 4K (4th generation) (at 1080p)`), which is not the generation.
fn generation(name: &str) -> u32 {
    let base = name.rsplit_once(" (at ").map_or(name, |(base, _)| base);
    let inner = base.rsplit_once('(').map_or(base, |(_, rest)| rest);
    inner.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0)
}

/// Whether a device or device type is the 1080p variant of its generation (`Apple TV 4K (4th generation) (at 1080p)`).
fn is_1080p(name: &str) -> bool {
    name.contains("(at 1080p)")
}

/// The app's deployment target as numbers (`26.0` → `(26, 0)`).
fn deployment_version() -> (u32, u32) {
    let mut parts = crate::xcode::DEPLOYMENT_TARGET.split('.').filter_map(|p| p.parse::<u32>().ok());
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// The simulator must be able to install an app built for the deployment target.
fn check_runtime(device: &Device) -> Result<()> {
    let floor = deployment_version();
    if device.version < floor {
        bail!(
            "the best tvOS Simulator is {} ({}), but the app's deployment target is {}: install tvOS {}.x in Xcode > \
             Settings > Platforms (or pass --device with a newer one)",
            device.name,
            device.runtime,
            crate::xcode::DEPLOYMENT_TARGET,
            floor.0
        );
    }
    Ok(())
}

fn devices_from_json(json: &Value) -> Vec<Device> {
    let mut out = Vec::new();
    let Some(runtimes) = json["devices"].as_object() else {
        return out;
    };
    for (runtime, list) in runtimes {
        let Some(list) = list.as_array() else { continue };
        for device in list {
            let (Some(udid), Some(name)) = (device["udid"].as_str(), device["name"].as_str()) else {
                continue;
            };
            if device["isAvailable"].as_bool() == Some(false) {
                continue;
            }
            out.push(Device {
                udid: udid.to_string(),
                name: name.to_string(),
                state: device["state"].as_str().unwrap_or("Unknown").to_string(),
                runtime: runtime.clone(),
                version: runtime_version(runtime),
            });
        }
    }
    out
}

/// The newest available tvOS runtime and an Apple TV device type, then `simctl create`.
fn create_device(name: Option<&str>) -> Result<Device> {
    let runtimes: Value = serde_json::from_str(&simctl_capture(&[os("list"), os("runtimes"), os("--json")])?)
        .context("simctl list runtimes --json is not JSON")?;
    let runtime = runtimes["runtimes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["isAvailable"].as_bool() != Some(false))
        .filter(|r| r["identifier"].as_str().is_some_and(|id| id.contains("SimRuntime.tvOS")))
        .max_by_key(|r| runtime_version(r["identifier"].as_str().unwrap_or("")))
        .and_then(|r| r["identifier"].as_str())
        .context("no tvOS Simulator runtime is installed: Xcode > Settings > Platforms, install tvOS, then run again")?
        .to_string();

    let types: Value = serde_json::from_str(&simctl_capture(&[os("list"), os("devicetypes"), os("--json")])?)
        .context("simctl list devicetypes --json is not JSON")?;
    let list: Vec<&Value> = types["devicetypes"].as_array().into_iter().flatten().collect();
    let newest = |filter: fn(&str) -> bool| {
        list.iter().filter(|t| t["name"].as_str().is_some_and(filter)).max_by_key(|t| {
            let name = t["name"].as_str().unwrap_or("");
            (generation(name), is_1080p(name))
        })
    };
    let pick = newest(|n| n.contains("Apple TV 4K"))
        .or_else(|| newest(|n| n.contains("Apple TV")))
        .and_then(|t| Some((t["identifier"].as_str()?, t["name"].as_str()?)))
        .context("no Apple TV device type is installed: Xcode > Settings > Platforms, install tvOS")?;
    let name = name.unwrap_or(pick.1);
    let udid = simctl_capture(&[os("create"), os(name), os(pick.0), os(&runtime)])?.trim().to_string();
    if udid.is_empty() {
        bail!("simctl create printed no UDID");
    }
    println!("sim: created the Simulator {name} ({udid}, {})", runtime_version(&runtime).0);
    Ok(Device {
        udid,
        name: name.to_string(),
        state: "Shutdown".into(),
        runtime: runtime.clone(),
        version: runtime_version(&runtime),
    })
}

fn boot(udid: &str) -> Result<()> {
    // `bootstatus -b` boots the device when it is not booted yet and waits for it otherwise, so an already-booted
    // device (a previous run's) is not an error.
    simctl_run(&[os("bootstatus"), os(udid), os("-b")])?;
    println!("sim: {udid} booted");
    Ok(())
}

fn install(udid: &str, app: &Path) -> Result<()> {
    simctl_run(&[os("install"), os(udid), app.as_os_str().to_os_string()])?;
    println!("sim: installed {}", app.display());
    Ok(())
}

fn launch(
    udid: &str,
    bundle_id: &str,
    args: &[String],
    log: File,
    perf_exit: Option<u64>,
    env: &[String],
) -> Result<Child> {
    let mut command = Command::new(simctl());
    // simctl passes `SIMCTL_CHILD_<name>` to the app as `<name>`.
    for pair in env {
        let (key, value) = pair.split_once('=').with_context(|| format!("--env {pair}: K=V"))?;
        command.env(format!("SIMCTL_CHILD_{key}"), value);
    }
    if let Some(exit) = perf_exit {
        command.env("SIMCTL_CHILD_SSX_PERF_DIR", "perf");
        command.env("SIMCTL_CHILD_SSX_PERF_EXIT", exit.to_string());
        command.env("SIMCTL_CHILD_SSX_PERF_WINDOW", "2");
    }
    command
        .args(simctl_args(&[os("launch"), os("--console-pty"), os(udid), os(bundle_id)]))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    command.spawn().with_context(|| format!("launching {bundle_id}"))
}

/// Copies the perf folder out of the app's data container into the run folder (next to `console.log`).
fn copy_perf(udid: &str, bundle_id: &str, out: &Path) -> Result<()> {
    let dir = perf_dir(udid, bundle_id);
    let Some(dir) = dir else {
        bail!("no Library/Caches/ProjectAvalanche/perf in {udid}'s app containers");
    };
    let mut copied = 0;
    for name in ["perf.tsv", "hitches.tsv", "pipelines.tsv"] {
        let source = dir.join(name);
        if source.is_file() {
            let destination = out.join(name);
            fs::copy(&source, &destination).with_context(|| format!("copying {}", source.display()))?;
            println!("sim: perf {}", destination.display());
            copied += 1;
        }
    }
    if copied == 0 {
        println!("sim: no perf files in {} (did the app start?)", dir.display());
    }
    Ok(())
}

/// The perf folder: `simctl get_app_container` when it answers, else the newest data container of the device (the
/// service can refuse a call from a sandboxed or re-signed process while the folder is still on disk).
fn perf_dir(udid: &str, bundle_id: &str) -> Option<PathBuf> {
    if let Ok(container) = simctl_capture(&[os("get_app_container"), os(udid), os(bundle_id), os("data")]) {
        let dir = Path::new(container.trim()).join("Library/Caches/ProjectAvalanche/perf");
        if dir.is_dir() {
            return Some(dir);
        }
    }
    let home = std::env::var_os("HOME")?;
    let root = PathBuf::from(home)
        .join("Library/Developer/CoreSimulator/Devices")
        .join(udid)
        .join("data/Containers/Data/Application");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(root).ok()?.flatten() {
        let dir = entry.path().join("Library/Caches/ProjectAvalanche/perf");
        let Ok(modified) = fs::metadata(&dir).and_then(|m| m.modified()) else { continue };
        if best.as_ref().is_none_or(|(t, _)| modified > *t) {
            best = Some((modified, dir));
        }
    }
    best.map(|(_, dir)| dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_newest_runtime_and_generation() {
        let json: Value = serde_json::from_str(
            r#"{"devices":{
                "com.apple.CoreSimulator.SimRuntime.tvOS-17-2":[
                    {"udid":"TV-OLD","name":"Apple TV 4K (3rd generation)","state":"Booted","isAvailable":true}
                ],
                "com.apple.CoreSimulator.SimRuntime.tvOS-27-2":[
                    {"udid":"TV-4K-3","name":"Apple TV 4K (3rd generation)","state":"Shutdown","isAvailable":true},
                    {"udid":"TV-4K-4","name":"Apple TV 4K (4th generation)","state":"Shutdown","isAvailable":true},
                    {"udid":"TV-4K-4-1080","name":"Apple TV 4K (4th generation) (at 1080p)","state":"Shutdown","isAvailable":true}
                ]}}"#,
        )
        .unwrap();
        let devices = devices_from_json(&json);
        let best = best_device(&devices).expect("an Apple TV");
        assert_eq!(best.udid, "TV-4K-4-1080", "a runtime that can install, then the newest generation, then 1080p");
        assert_eq!(best.version, (27, 2));

        // A 1080p 3rd generation must not win over a 4K 4th generation.
        let json: Value = serde_json::from_str(
            r#"{"devices":{
                "com.apple.CoreSimulator.SimRuntime.tvOS-27-2":[
                    {"udid":"TV-3-1080","name":"Apple TV 4K (3rd generation) (at 1080p)","state":"Shutdown","isAvailable":true},
                    {"udid":"TV-4-4K","name":"Apple TV 4K (4th generation)","state":"Shutdown","isAvailable":true}
                ]}}"#,
        )
        .unwrap();
        let devices = devices_from_json(&json);
        assert_eq!(best_device(&devices).unwrap().udid, "TV-4-4K");

        // A 4th generation on an old runtime must not win over a 3rd generation that can install the app.
        let json: Value = serde_json::from_str(
            r#"{"devices":{
                "com.apple.CoreSimulator.SimRuntime.tvOS-17-2":[
                    {"udid":"TV-4K-OLD","name":"Apple TV 4K (4th generation)","state":"Shutdown","isAvailable":true}
                ],
                "com.apple.CoreSimulator.SimRuntime.tvOS-27-2":[
                    {"udid":"TV-3K-NEW","name":"Apple TV 4K (3rd generation)","state":"Shutdown","isAvailable":true}
                ]}}"#,
        )
        .unwrap();
        let devices = devices_from_json(&json);
        assert_eq!(best_device(&devices).unwrap().udid, "TV-3K-NEW");
    }

    #[test]
    fn reads_versions_and_generations() {
        assert_eq!(runtime_version("com.apple.CoreSimulator.SimRuntime.tvOS-27-2"), (27, 2));
        assert_eq!(runtime_version("com.apple.CoreSimulator.SimRuntime.tvOS-17-2"), (17, 2));
        assert_eq!(generation("Apple TV 4K (4th generation)"), 4);
        assert_eq!(generation("Apple TV 4K (3rd generation)"), 3);
        assert_eq!(generation("Apple TV 4K (4th generation) (at 1080p)"), 4);
        assert_eq!(generation("Apple TV"), 0);
        assert!(is_1080p("Apple TV 4K (4th generation) (at 1080p)"));
        assert!(!is_1080p("Apple TV 4K (4th generation)"));
        assert_eq!(deployment_version(), (26, 0));
    }

    #[test]
    fn reads_the_device_list() {
        let json: Value = serde_json::from_str(
            r#"{"devices":{
                "com.apple.CoreSimulator.SimRuntime.tvOS-26-0":[
                    {"udid":"A","name":"Apple TV 4K (3rd generation)","state":"Shutdown","isAvailable":true},
                    {"udid":"B","name":"Gone","state":"Shutdown","isAvailable":false}
                ],
                "com.apple.CoreSimulator.SimRuntime.iOS-26-0":[
                    {"udid":"C","name":"iPhone 17","state":"Booted","isAvailable":true}
                ]}}"#,
        )
        .unwrap();
        let devices = devices_from_json(&json);
        assert_eq!(devices.len(), 2);
        let tv = devices.iter().find(|d| d.udid == "A").expect("the Apple TV is in the list");
        assert_eq!(tv.runtime, "com.apple.CoreSimulator.SimRuntime.tvOS-26-0");
        assert!(devices.iter().all(|d| d.udid != "B"), "an unavailable device is left out");
    }
}
