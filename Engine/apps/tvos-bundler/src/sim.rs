//! `sim`: install the app on a booted Apple TV Simulator, run it, and keep the evidence.
//!
//! This is the plan's demo harness, ported from `sim-demo.sh` so there is one implementation: the script is a thin
//! wrapper around this command. It
//! - boots a named Apple TV 4K (creating one with `simctl create` when none exists),
//! - installs and launches the app with `simctl launch --console-pty`, its console in `<out>/console.log`,
//! - takes `simctl io screenshot` shots at fixed times and records the run with `simctl io recordVideo`,
//! - fails when the app's log says `panicked` or it exits non-zero, and prints where everything is.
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

/// The times a shot is taken, in seconds; ones past the budget are skipped.
const MARKS: [u64; 6] = [5, 15, 30, 60, 90, 120];
/// The budget when `--seconds` is not given.
const DEFAULT_SECONDS: u64 = 120;

pub struct Sim {
    /// The `.app`; the Xcode step hands one over when the command built it.
    pub app: Option<PathBuf>,
    pub bundle_id: Option<String>,
    pub out: PathBuf,
    pub seconds: Option<u64>,
    /// The Simulator's name or UDID; default the first Apple TV.
    pub device: Option<String>,
    /// The app's own arguments (after `--`).
    pub args: Vec<String>,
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
        let video = record_video(&device.udid, &self.out.join("run.mp4"));
        let mut child = match launch(&device.udid, &bundle_id, &self.args, log) {
            Ok(child) => child,
            Err(e) => {
                stop_video(video);
                return Err(e);
            }
        };
        println!(
            "sim: launched {bundle_id} on {} [{}] ({}) ; console log {}",
            device.name,
            device.udid,
            device.runtime,
            log_path.display()
        );

        let budget = self.seconds.unwrap_or(DEFAULT_SECONDS);
        let marks = marks(budget);
        if !marks.is_empty() {
            println!("sim: screenshots at {}s", marks.iter().map(u64::to_string).collect::<Vec<_>>().join(", "));
        }
        let started = Instant::now();
        let mut next = 0;
        while child.try_wait().context("waiting for the app")?.is_none() {
            let elapsed = started.elapsed().as_secs();
            while next < marks.len() && elapsed >= marks[next] {
                let path = self.out.join(format!("shot-{:03}s.png", marks[next]));
                screenshot(&device.udid, &path)?;
                println!("sim: {}", path.display());
                next += 1;
            }
            if elapsed >= budget {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if child.try_wait().context("waiting for the app")?.is_none() {
            println!("sim: {budget}s up; terminating the app");
            let _ = tool::capture(simctl(), &[os("terminate"), os(&device.udid), os(&bundle_id)], None);
        }
        let status = child.wait().context("waiting for the app")?;
        stop_video(video);

        let log_text = fs::read_to_string(&log_path).unwrap_or_default();
        let panic = log_text.lines().find(|line| line.contains("panicked")).map(str::to_string);
        if let Some(line) = panic {
            bail!("the app panicked: {line}\nfull console: {}", log_path.display());
        }
        if !status.success() {
            bail!("the app exited with {status}\nfull console: {}", log_path.display());
        }
        println!(
            "sim: the app ran for {}s and exited cleanly; {} screenshot(s), {}",
            started.elapsed().as_secs(),
            marks.len(),
            if self.out.join("run.mp4").is_file() {
                format!("video {}", self.out.join("run.mp4").display())
            } else {
                "no video (recordVideo unavailable)".to_string()
            },
        );
        Ok(())
    }
}

/// The shot times inside `budget`.
fn marks(budget: u64) -> Vec<u64> {
    MARKS.into_iter().filter(|at| *at < budget).collect()
}

/// A Simulator device of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub udid: String,
    pub name: String,
    pub state: String,
    pub runtime: String,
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

/// The named device, else a booted Apple TV, else the first Apple TV, else a newly created one.
fn ensure_device(requested: Option<&str>) -> Result<Device> {
    let json: Value = serde_json::from_str(&simctl_capture(&[os("list"), os("devices"), os("--json")])?)
        .context("simctl list devices --json is not JSON")?;
    let devices = devices_from_json(&json);
    if let Some(want) = requested {
        if let Some(device) = devices.iter().find(|d| d.udid == want || d.name == want) {
            return Ok(device.clone());
        }
        println!("sim: no Simulator named {want}; creating one");
        return create_device(Some(want));
    }
    if let Some(device) = devices.iter().find(|d| d.state == "Booted" && d.name.contains("Apple TV")) {
        return Ok(device.clone());
    }
    if let Some(device) = devices.iter().find(|d| d.name.contains("Apple TV")) {
        return Ok(device.clone());
    }
    create_device(None)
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
        .max_by_key(|r| version_key(r["version"].as_str().unwrap_or("")))
        .and_then(|r| r["identifier"].as_str())
        .context("no tvOS Simulator runtime is installed: Xcode > Settings > Platforms, install tvOS, then run again")?
        .to_string();

    let types: Value = serde_json::from_str(&simctl_capture(&[os("list"), os("devicetypes"), os("--json")])?)
        .context("simctl list devicetypes --json is not JSON")?;
    let list: Vec<&Value> = types["devicetypes"].as_array().into_iter().flatten().collect();
    let pick = list
        .iter()
        .find(|t| t["name"].as_str().is_some_and(|n| n.contains("Apple TV 4K")))
        .or_else(|| list.iter().find(|t| t["name"].as_str().is_some_and(|n| n.contains("Apple TV"))))
        .and_then(|t| Some((t["identifier"].as_str()?, t["name"].as_str()?)))
        .context("no Apple TV device type is installed: Xcode > Settings > Platforms, install tvOS")?;
    let name = name.unwrap_or(pick.1);
    let udid = simctl_capture(&[os("create"), os(name), os(pick.0), os(&runtime)])?.trim().to_string();
    if udid.is_empty() {
        bail!("simctl create printed no UDID");
    }
    println!("sim: created the Simulator {name} ({udid})");
    Ok(Device { udid, name: name.to_string(), state: "Shutdown".into(), runtime })
}

/// The version of a runtime as numbers, so `26.0` beats `9.0` (string order would not).
fn version_key(version: &str) -> (u32, u32) {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

fn boot(udid: &str) -> Result<()> {
    // Booting a booted device is an error simctl prints; the state is what we want either way.
    if let Err(e) = simctl_run(&[os("boot"), os(udid)]) {
        let text = e.to_string();
        if !text.contains("current state: Booted") && !text.contains("Unable to boot device in current state") {
            return Err(e);
        }
    }
    simctl_run(&[os("bootstatus"), os(udid), os("-b")])?;
    println!("sim: {udid} booted");
    Ok(())
}

fn install(udid: &str, app: &Path) -> Result<()> {
    simctl_run(&[os("install"), os(udid), app.as_os_str().to_os_string()])?;
    println!("sim: installed {}", app.display());
    Ok(())
}

fn launch(udid: &str, bundle_id: &str, args: &[String], log: File) -> Result<Child> {
    let mut command = Command::new(simctl());
    command
        .args(simctl_args(&[os("launch"), os("--console-pty"), os(udid), os(bundle_id)]))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    command.spawn().with_context(|| format!("launching {bundle_id}"))
}

fn screenshot(udid: &str, path: &Path) -> Result<()> {
    tool::run(simctl(), &simctl_args(&[os("io"), os(udid), os("screenshot"), path.as_os_str().to_os_string()]), None)
        .with_context(|| format!("saving {}", path.display()))
}

fn record_video(udid: &str, path: &Path) -> Option<Child> {
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    Command::new(simctl())
        .args(simctl_args(&[
            os("io"),
            os(udid),
            os("recordVideo"),
            os("--codec=h264"),
            path.as_os_str().to_os_string(),
        ]))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn stop_video(mut video: Option<Child>) {
    let Some(child) = video.as_mut() else { return };
    #[cfg(unix)]
    {
        // recordVideo stops on SIGINT and finishes the file; a kill would leave it unplayable.
        unsafe {
            libc::kill(child.id() as libc::pid_t, libc::SIGINT);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_fit_the_budget() {
        assert_eq!(marks(90), [5, 15, 30, 60]);
        assert_eq!(marks(10), [5]);
        assert!(marks(3).is_empty());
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
