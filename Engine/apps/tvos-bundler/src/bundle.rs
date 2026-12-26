//! The bundle: what to do, in which order, with which folders.
//!
//! One `Bundle` holds the resolved options of one command; [`Bundle::plan`] turns them into a [`Plan`], an ordered list
//! of [`Step`]s; [`Plan::run`] runs them and passes the app path and the bundle id from one step to the next. The
//! commands are then one line each: `build-sim` is `extract` + `stage` + `xcode` + `sim`, and the steps are the same
//! code the single commands use.
//!
//! Folders (all under `$AVALANCHE_GAME_DATA`, default `<main checkout>/Game-Data`):
//! - `Extracted/` — the extraction's output, what the launcher makes (`big/`, `disc/`, `setup.json`, `content.tsv`).
//! - `Stage/` — what goes into the app: `GameData/` (lower-cased), `fonts/`, `launch.json`, and `xcode/` (the
//!   generated project and DerivedData).
//! - `demos/<slice>/<timestamp>/` — the console log of a Simulator run (and its perf tables with `--perf`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::{check, device, extract, sim, stage, util, xcode};

/// What the command line asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Extract,
    Check,
    Devices,
    BuildDevice,
    Install,
    Logs,
    RestoreSave,
    Stage,
    Xcode,
    Sim,
    SimDemo,
    BuildSim,
    DevData,
    Dev,
}

/// The app's configuration: the Simulator or the Apple TV.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Config {
    Sim,
    Device,
}

impl Config {
    /// The Rust target triple the static library is built for.
    pub fn triple(self) -> &'static str {
        match self {
            Config::Sim => "aarch64-apple-tvos-sim",
            Config::Device => "aarch64-apple-tvos",
        }
    }

    /// The `xcodebuild -sdk` of this configuration.
    pub fn sdk(self) -> &'static str {
        match self {
            Config::Sim => "appletvsimulator",
            Config::Device => "appletvos",
        }
    }

    /// The product folder inside DerivedData.
    pub fn products(self) -> &'static str {
        match self {
            Config::Sim => "Release-appletvsimulator",
            Config::Device => "Release-appletvos",
        }
    }
}

impl std::fmt::Display for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Config::Sim => "sim",
            Config::Device => "device",
        })
    }
}

/// Every value one bundle run uses, with the defaults of a fresh checkout.
#[derive(Clone, Debug)]
pub struct Options {
    pub command: Action,
    /// `$AVALANCHE_GAME_DATA`: the folder holding `Extracted/`, `Stage/`, `demos/` and the ISO.
    pub game_data: PathBuf,
    /// The extraction (`big/`, `disc/`, `setup.json`, `content.tsv`).
    pub data: PathBuf,
    /// The stage: what the app bundle takes.
    pub stage: PathBuf,
    pub iso: Option<PathBuf>,
    pub lang: String,
    /// Where `fonts/` comes from; default `Engine/assets/fonts` of this checkout.
    pub fonts: Option<PathBuf>,
    /// A DLC dump to install under `GameData/DLC` (`--dlc`).
    pub dlc: Option<PathBuf>,
    /// `--no-dlc`: leave the DLC out and remove one a previous stage installed.
    pub no_dlc: bool,
    /// `--astc-max-side`: prebaked ASTC chain cap (default 1024).
    pub astc_max_side: u32,
    /// `--no-astc`: skip the ASTC prebake.
    pub no_astc: bool,
    pub config: Config,
    pub bundle_id: Option<String>,
    pub team: Option<String>,
    /// Export the device build unsigned (`build-device --no-sign`).
    pub unsigned: bool,
    /// The crate that produces the static library (`avalanche-game`; `tvos-smoke` until S4 lands).
    pub package: String,
    pub project_dir: Option<PathBuf>,
    pub demo: Option<PathBuf>,
    pub seconds: Option<u64>,
    /// The Simulator device's name; default the first Apple TV 4K.
    pub device: Option<String>,
    /// An already-built `.app` (the `sim-demo` command and `sim --app`).
    pub app: Option<PathBuf>,
    /// Arguments after `--`, passed to the app (the game's own test flags).
    pub game_args: Vec<String>,
    /// Set `SSX_PERF_DIR` and collect `perf.tsv` / `hitches.tsv` / `pipelines.tsv` beside `console.log`.
    pub perf: bool,
    /// `K=V` variables for the app (`SSX_SUN_SHADOW=off`, …).
    pub env: Vec<String>,
    /// `Engine/platform/tvos`; default this checkout's.
    pub platform_dir: Option<PathBuf>,
    /// An already-built static library; skips the `cargo build` of the Xcode step.
    pub staticlib: Option<PathBuf>,
    /// The device build's output: the archive and the IPA (default `<game data>/Device`).
    pub out: Option<PathBuf>,
    /// The IPA to install (default `<out>/ProjectAvalanche.ipa`).
    pub ipa: Option<PathBuf>,
    /// Re-export the last archive instead of building (the 7-day renewal).
    pub resign_only: bool,
    /// `restore-save`'s backup folder.
    pub from: Option<PathBuf>,
    /// Run `xcodebuild` in the Xcode step (`--no-build` clears it).
    pub build: bool,
    /// Omit the Extended Virtual Addressing entitlement (`--no-extended-va`; Personal Teams cannot sign it).
    pub no_extended_va: bool,
    /// Omit the Game Center entitlement (`--no-game-center`; Personal Teams cannot sign it).
    pub no_game_center: bool,
    /// Omit the iCloud key-value store entitlement (`--no-icloud`; Personal Teams cannot sign it).
    pub no_icloud: bool,
    /// Dev loop: the Mac's dev-data server URL (`--dev-data`, or the default mDNS URL for `dev`).
    pub dev_data: Option<String>,
    /// `dev-data`'s port and bind address.
    pub dev_port: u16,
    pub dev_host: Option<String>,
    /// `dev --no-stage`: use the stage as it is.
    pub no_stage: bool,
}

impl Options {
    /// The defaults of a checkout, for one command.
    pub fn new(command: Action) -> Self {
        let game_data = game_data_root();
        Self {
            command,
            data: game_data.join("Extracted"),
            stage: game_data.join("Stage"),
            game_data,
            iso: None,
            lang: "eng_us".into(),
            fonts: None,
            dlc: None,
            no_dlc: false,
            astc_max_side: crate::textures::DEFAULT_ASTC_MAX_SIDE,
            no_astc: false,
            config: Config::Sim,
            bundle_id: None,
            team: None,
            unsigned: false,
            package: "avalanche-game".into(),
            project_dir: None,
            demo: None,
            seconds: None,
            device: None,
            app: None,
            game_args: Vec::new(),
            perf: false,
            env: Vec::new(),
            platform_dir: None,
            staticlib: None,
            out: None,
            ipa: None,
            resign_only: false,
            from: None,
            build: true,
            no_extended_va: false,
            no_game_center: false,
            no_icloud: false,
            dev_data: None,
            dev_port: 8000,
            dev_host: None,
            no_stage: false,
        }
    }

    /// The generated Xcode project's folder.
    pub fn project_folder(&self) -> PathBuf {
        self.project_dir.clone().unwrap_or_else(|| self.stage.join("xcode"))
    }

    /// The device build's output folder.
    pub fn device_folder(&self) -> PathBuf {
        self.out.clone().unwrap_or_else(|| self.game_data.join("Device"))
    }

    /// The IPA the archive exports and `install` puts on the TV.
    pub fn ipa_path(&self) -> PathBuf {
        self.ipa.clone().unwrap_or_else(|| self.device_folder().join("ProjectAvalanche.ipa"))
    }

    /// The team: the one given, else the Mac's first Apple Development identity.
    pub fn team_or_detect(&self) -> Result<String> {
        self.team.clone().map_or_else(device::detect_team, Ok)
    }

    /// The demo folder: the one given, else `demos/S5/<timestamp>`.
    pub fn demo_folder(&self) -> PathBuf {
        self.demo.clone().unwrap_or_else(|| self.game_data.join("demos").join("S5").join(util::timestamp()))
    }

    /// `Engine/platform/tvos`: the template, `main.m` and `Info.plist.tmpl`.
    pub fn platform_folder(&self) -> Result<PathBuf> {
        if let Some(dir) = &self.platform_dir {
            return Ok(dir.clone());
        }
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../platform/tvos");
        if bundled.is_dir() {
            return Ok(bundled);
        }
        // A copied binary: look for the checkout from where we stand.
        if let Some(root) = checkout_root() {
            let dir = root.join("Engine/platform/tvos");
            if dir.is_dir() {
                return Ok(dir);
            }
        }
        bail!("no Engine/platform/tvos found (looked in {}); pass --platform-dir", bundled.display())
    }

    /// The fonts folder: the one given, else this checkout's `Engine/assets/fonts`.
    pub fn fonts_folder(&self) -> Result<PathBuf> {
        if let Some(dir) = &self.fonts {
            return Ok(dir.clone());
        }
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        if bundled.is_dir() {
            return Ok(bundled);
        }
        if let Some(root) = checkout_root() {
            let dir = root.join("Engine/assets/fonts");
            if dir.is_dir() {
                return Ok(dir);
            }
        }
        bail!("no fonts folder found (looked in {}); pass --fonts", bundled.display())
    }

    /// The DLC dump to install: `--dlc`, else `<game data>/dlc.zip` (or the extraction's sibling) when it exists.
    pub fn dlc_source(&self) -> Option<PathBuf> {
        if self.no_dlc {
            return None;
        }
        if let Some(dlc) = &self.dlc {
            return Some(dlc.clone());
        }
        let beside = self.data.parent().unwrap_or(&self.game_data).join("dlc.zip");
        if beside.is_file() {
            return Some(beside);
        }
        let root = self.game_data.join("dlc.zip");
        root.is_file().then_some(root)
    }

    /// The bundle id: the one given, else a stable one derived from the team (free Apple IDs have a weekly quota of
    /// new App IDs, so it must not change between runs).
    pub fn resolved_bundle_id(&self) -> String {
        if let Some(id) = &self.bundle_id {
            return id.clone();
        }
        let suffix = self.team.as_deref().map_or_else(|| "sim".to_string(), stable_suffix);
        format!("org.projavalanche.tvos.{suffix}")
    }
}

/// A bundle-id-safe, stable suffix of a team id: lower-case ASCII letters and digits, a dash for anything else.
pub fn stable_suffix(team: &str) -> String {
    let mut out: String =
        team.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    out = out.trim_matches('-').to_string();
    if out.is_empty() { "team".to_string() } else { out }
}

/// The checkout this binary was built in, found through git so a worktree finds its main checkout's `Game-Data`
/// (which is ignored by git and never copied into a worktree).
pub fn checkout_root() -> Option<PathBuf> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let git_dir = PathBuf::from(text.trim());
    git_dir.parent().map(Path::to_path_buf)
}

/// `$AVALANCHE_GAME_DATA`, else `<main checkout>/Game-Data`, else `./Game-Data`.
pub fn game_data_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("AVALANCHE_GAME_DATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(root) = checkout_root() {
        return root.join("Game-Data");
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join("Game-Data")
}

/// The bundle, and the plan of the command it was asked for.
pub struct Bundle {
    pub opts: Options,
}

impl Bundle {
    pub fn new(opts: Options) -> Self {
        Self { opts }
    }

    /// The ordered steps of this command.
    pub fn plan(&self) -> Result<Plan> {
        let o = &self.opts;
        let steps = match o.command {
            Action::Extract => vec![Step::Extract(extract::Extract {
                iso: o.iso.clone().context("extract needs --iso <path to the SSX Xbox 360 ISO>")?,
                out: o.data.clone(),
            })],
            Action::Check => vec![Step::Check(check::Check { data: o.data.clone() })],
            Action::Devices => vec![Step::Devices(device::Devices)],
            Action::BuildDevice => {
                let mut steps = Vec::new();
                if !is_extracted(&o.data) {
                    let iso = o.iso.clone().context(
                        "build-device needs --iso <path> the first time: the extraction in Extracted/ is missing or \
                         unfinished",
                    )?;
                    steps.push(Step::Extract(extract::Extract { iso, out: o.data.clone() }));
                } else {
                    println!("using the extraction in {}", o.data.display());
                }
                steps.push(Step::Stage(stage::Stage {
                    data: o.data.clone(),
                    out: o.stage.clone(),
                    lang: o.lang.clone(),
                    fonts: o.fonts_folder()?,
                    dlc: o.dlc_source(),
                    no_dlc: o.no_dlc,
                    astc_max_side: o.astc_max_side,
                    no_astc: o.no_astc,
                }));
                let team = o.team_or_detect()?;
                steps.push(Step::Xcode(xcode::Xcode {
                    stage: o.stage.clone(),
                    config: Config::Device,
                    bundle_id: o.resolved_bundle_id(),
                    team: Some(team.clone()),
                    package: o.package.clone(),
                    project_dir: o.project_folder(),
                    platform_dir: o.platform_folder()?,
                    staticlib: o.staticlib.clone(),
                    // The archive builds the app; a separate `xcodebuild build` would build it twice.
                    build: false,
                    extended_va: !o.no_extended_va,
                    game_center: !o.no_game_center,
                    icloud: !o.no_icloud,
                    dev_data: None,
                }));
                steps.push(Step::Archive(device::Archive {
                    project_dir: o.project_folder(),
                    out: o.device_folder(),
                    team,
                    export_only: false,
                    unsigned: o.unsigned,
                }));
                steps
            }
            Action::Install => {
                let mut steps = Vec::new();
                if o.resign_only {
                    steps.push(Step::Archive(device::Archive {
                        project_dir: o.project_folder(),
                        out: o.device_folder(),
                        team: o.team_or_detect()?,
                        export_only: true,
                        unsigned: false,
                    }));
                }
                steps.push(Step::Install(device::Install {
                    device: o.device.clone().unwrap_or_default(),
                    ipa: o.ipa_path(),
                    bundle_id: o.resolved_bundle_id(),
                    backup: Some(o.game_data.join("save-backups").join(util::timestamp())),
                    launch: true,
                    dev_seed: None,
                }));
                steps
            }
            Action::Logs => vec![Step::Logs(device::Logs {
                device: o.device.clone().unwrap_or_default(),
                bundle_id: o.resolved_bundle_id(),
                out: o.demo_folder(),
                seconds: o.seconds,
                perf: o.perf,
                env: o.env.clone(),
                args: o.game_args.clone(),
            })],
            Action::RestoreSave => vec![Step::RestoreSave(device::RestoreSave {
                device: o.device.clone().unwrap_or_default(),
                bundle_id: o.resolved_bundle_id(),
                from: o.from.clone().context("restore-save needs --from <backup folder>")?,
            })],
            Action::Stage => vec![Step::Stage(stage::Stage {
                data: o.data.clone(),
                out: o.stage.clone(),
                lang: o.lang.clone(),
                fonts: o.fonts_folder()?,
                dlc: o.dlc_source(),
                no_dlc: o.no_dlc,
                astc_max_side: o.astc_max_side,
                no_astc: o.no_astc,
            })],
            Action::Xcode => vec![Step::Xcode(self.xcode_step()?)],
            Action::Sim => {
                let mut steps = Vec::new();
                // With no .app given, build it first: `sim` is the plan's "xcodebuild, then the demo harness" for the
                // Simulator. `sim --app <path>` (and `sim-demo`) only runs an existing app.
                if o.app.is_none() {
                    steps.push(Step::Xcode(self.xcode_step()?));
                }
                steps.push(Step::Sim(self.sim_step()?));
                steps
            }
            Action::SimDemo => vec![Step::Sim(sim::Sim {
                app: Some(o.app.clone().context("sim-demo needs the .app's path")?),
                bundle_id: Some(o.resolved_bundle_id()),
                out: o.demo_folder(),
                seconds: o.seconds,
                device: o.device.clone(),
                args: o.game_args.clone(),
                perf: o.perf,
                env: Vec::new(),
            })],
            Action::BuildSim => {
                let mut steps = Vec::new();
                if !is_extracted(&o.data) {
                    let iso = o.iso.clone().context(
                        "build-sim needs --iso <path> the first time: the extraction in Extracted/ is missing or \
                         unfinished (run `tvos-bundler extract` once, or point --data at one)",
                    )?;
                    steps.push(Step::Extract(extract::Extract { iso, out: o.data.clone() }));
                } else {
                    println!("using the extraction in {}", o.data.display());
                }
                steps.push(Step::Stage(stage::Stage {
                    data: o.data.clone(),
                    out: o.stage.clone(),
                    lang: o.lang.clone(),
                    fonts: o.fonts_folder()?,
                    dlc: o.dlc_source(),
                    no_dlc: o.no_dlc,
                    astc_max_side: o.astc_max_side,
                    no_astc: o.no_astc,
                }));
                steps.push(Step::Xcode(self.xcode_step()?));
                steps.push(Step::Sim(self.sim_step()?));
                steps
            }
            Action::DevData => vec![Step::DevData(crate::devdata::DevData {
                stage: o.stage.clone(),
                host: o.dev_host.clone().unwrap_or_else(|| "0.0.0.0".to_string()),
                port: o.dev_port,
            })],
            Action::Dev => {
                let mut steps = Vec::new();
                if !o.no_stage {
                    if !is_extracted(&o.data) {
                        let iso = o.iso.clone().context(
                            "dev needs --iso <path> the first time: the extraction in Extracted/ is missing or \
                             unfinished (or pass --no-stage to use an existing stage)",
                        )?;
                        steps.push(Step::Extract(extract::Extract { iso, out: o.data.clone() }));
                    } else {
                        println!("using the extraction in {}", o.data.display());
                    }
                    steps.push(Step::Stage(stage::Stage {
                        data: o.data.clone(),
                        out: o.stage.clone(),
                        lang: o.lang.clone(),
                        fonts: o.fonts_folder()?,
                        dlc: o.dlc_source(),
                        no_dlc: o.no_dlc,
                        astc_max_side: o.astc_max_side,
                        no_astc: o.no_astc,
                    }));
                }
                let team = o.team_or_detect()?;
                let url = o.dev_data.clone().unwrap_or_else(|| crate::devdata::default_url(o.dev_port));
                let project_dir = o.project_folder();
                steps.push(Step::Xcode(xcode::Xcode {
                    stage: o.stage.clone(),
                    config: Config::Device,
                    bundle_id: o.resolved_bundle_id(),
                    team: Some(team),
                    package: o.package.clone(),
                    project_dir: project_dir.clone(),
                    platform_dir: o.platform_folder()?,
                    staticlib: o.staticlib.clone(),
                    build: true,
                    extended_va: !o.no_extended_va,
                    game_center: !o.no_game_center,
                    icloud: !o.no_icloud,
                    dev_data: Some(url.clone()),
                }));
                let console = o.seconds.is_some();
                steps.push(Step::Install(device::Install {
                    device: o.device.clone().unwrap_or_default(),
                    ipa: xcode::app_path(&project_dir, Config::Device),
                    bundle_id: o.resolved_bundle_id(),
                    backup: Some(o.game_data.join("save-backups").join(util::timestamp())),
                    launch: !console,
                    dev_seed: Some(device::DevSeed { game_data: o.stage.join("GameData"), url }),
                }));
                if let Some(seconds) = o.seconds {
                    steps.push(Step::Logs(device::Logs {
                        device: o.device.clone().unwrap_or_default(),
                        bundle_id: o.resolved_bundle_id(),
                        out: o.demo_folder(),
                        seconds: Some(seconds),
                        perf: o.perf,
                        env: o.env.clone(),
                        args: o.game_args.clone(),
                    }));
                }
                steps
            }
        };
        Ok(Plan { steps })
    }

    fn xcode_step(&self) -> Result<xcode::Xcode> {
        let o = &self.opts;
        Ok(xcode::Xcode {
            stage: o.stage.clone(),
            config: o.config,
            bundle_id: o.resolved_bundle_id(),
            team: o.team.clone(),
            package: o.package.clone(),
            project_dir: o.project_folder(),
            platform_dir: o.platform_folder()?,
            staticlib: o.staticlib.clone(),
            build: o.build,
            extended_va: !o.no_extended_va,
            game_center: !o.no_game_center,
            icloud: !o.no_icloud,
            dev_data: o.dev_data.clone(),
        })
    }

    fn sim_step(&self) -> Result<sim::Sim> {
        let o = &self.opts;
        let app = o.app.clone().or_else(|| {
            let path = xcode::app_path(&o.project_folder(), o.config);
            path.is_dir().then_some(path)
        });
        Ok(sim::Sim {
            app,
            bundle_id: Some(o.resolved_bundle_id()),
            out: o.demo_folder(),
            seconds: o.seconds,
            device: o.device.clone(),
            args: o.game_args.clone(),
            perf: o.perf,
            env: o.env.clone(),
        })
    }
}

/// Whether the extraction is complete enough to stage (`ssx-assets`' own check).
pub fn is_extracted(data: &Path) -> bool {
    ssx_assets::folder::state(data).is_complete()
}

/// What one step hands the next.
#[derive(Clone, Debug, Default)]
pub struct PlanContext {
    /// The built `.app`, set by the Xcode step.
    pub app: Option<PathBuf>,
    pub bundle_id: Option<String>,
    /// The exported `.ipa`, set by the archive step.
    pub ipa: Option<PathBuf>,
}

/// One thing to do.
pub enum Step {
    Extract(extract::Extract),
    Check(check::Check),
    Devices(device::Devices),
    Archive(device::Archive),
    Install(device::Install),
    Logs(device::Logs),
    RestoreSave(device::RestoreSave),
    Stage(stage::Stage),
    Xcode(xcode::Xcode),
    Sim(sim::Sim),
    DevData(crate::devdata::DevData),
}

impl Step {
    pub fn run(&self, cx: &mut PlanContext) -> Result<()> {
        match self {
            Step::Extract(step) => step.run(),
            Step::Check(step) => step.run(),
            Step::Devices(step) => step.run(),
            Step::Archive(step) => step.run(cx),
            Step::Install(step) => step.run(),
            Step::Logs(step) => step.run(),
            Step::RestoreSave(step) => step.run(),
            Step::Stage(step) => step.run(),
            Step::Xcode(step) => step.run(cx),
            Step::Sim(step) => step.run(cx),
            Step::DevData(step) => step.run(cx),
        }
    }
}

/// The steps of one command, in order.
pub struct Plan {
    pub steps: Vec<Step>,
}

impl Plan {
    pub fn run(self) -> Result<()> {
        let mut cx = PlanContext::default();
        let total = self.steps.len();
        for (i, step) in self.steps.iter().enumerate() {
            if total > 1 {
                println!("\n[{}/{}] {}", i + 1, total, step.name());
            }
            step.run(&mut cx)?;
        }
        Ok(())
    }
}

impl Step {
    fn name(&self) -> &'static str {
        match self {
            Step::Extract(_) => "extract",
            Step::Check(_) => "check",
            Step::Devices(_) => "devices",
            Step::Archive(_) => "archive",
            Step::Install(_) => "install",
            Step::Logs(_) => "logs",
            Step::RestoreSave(_) => "restore-save",
            Step::Stage(_) => "stage",
            Step::Xcode(_) => "xcode",
            Step::Sim(_) => "sim",
            Step::DevData(_) => "dev-data",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_ids_are_stable_and_safe() {
        assert_eq!(stable_suffix("AB12CD34EF"), "ab12cd34ef");
        assert_eq!(stable_suffix("Team/Id 9"), "team-id-9");
        assert_eq!(stable_suffix("///"), "team");
        let mut opts = Options::new(Action::Sim);
        opts.team = Some("AB12CD34EF".into());
        assert_eq!(opts.resolved_bundle_id(), "org.projavalanche.tvos.ab12cd34ef");
        assert_eq!(opts.resolved_bundle_id(), "org.projavalanche.tvos.ab12cd34ef");
        opts.bundle_id = Some("com.example.own".into());
        assert_eq!(opts.resolved_bundle_id(), "com.example.own");
    }

    #[test]
    fn the_demo_folder_is_under_game_data() {
        let mut opts = Options::new(Action::Sim);
        opts.game_data = PathBuf::from("/tmp/gd");
        let demo = opts.demo_folder();
        assert!(demo.starts_with("/tmp/gd/demos/S5"), "{}", demo.display());
        opts.demo = Some(PathBuf::from("/tmp/out"));
        assert_eq!(opts.demo_folder(), PathBuf::from("/tmp/out"));
    }

    #[test]
    fn sim_builds_first_unless_given_an_app() {
        let mut opts = Options::new(Action::Sim);
        opts.platform_dir = Some(PathBuf::from("/tmp"));
        let plan = Bundle::new(opts.clone()).plan().unwrap();
        assert_eq!(plan.steps.len(), 2, "xcode, then sim");

        opts.app = Some(PathBuf::from("/tmp/ProjectAvalanche.app"));
        let plan = Bundle::new(opts).plan().unwrap();
        assert_eq!(plan.steps.len(), 1, "only sim");
    }

    #[test]
    fn build_sim_needs_an_iso_only_when_nothing_is_extracted() {
        let mut opts = Options::new(Action::BuildSim);
        opts.data = PathBuf::from("/definitely/not/extracted");
        let err = Bundle::new(opts).plan().err().expect("no --iso must fail").to_string();
        assert!(err.contains("--iso"), "{err}");
    }

    #[test]
    fn dev_plans_a_dev_xcode_build_and_installs_the_app_directly() {
        let mut opts = Options::new(Action::Dev);
        opts.team = Some("AB12CD34EF".into());
        opts.stage = PathBuf::from("/tmp/stage");
        opts.platform_dir = Some(PathBuf::from("/tmp"));
        opts.no_stage = true;
        opts.dev_data = Some("http://mac.local:8000".into());
        opts.seconds = Some(30);
        let plan = Bundle::new(opts).plan().unwrap();
        let names: Vec<&str> = plan.steps.iter().map(Step::name).collect();
        assert_eq!(names, ["xcode", "install", "logs"], "no stage, no archive/export, console after install");
        match &plan.steps[0] {
            Step::Xcode(x) => {
                assert_eq!(x.config, Config::Device);
                assert!(x.build, "the dev build runs xcodebuild build (not archive + export)");
                assert_eq!(x.dev_data.as_deref(), Some("http://mac.local:8000"));
            }
            other => panic!("expected xcode, got {}", other.name()),
        }
        match &plan.steps[1] {
            Step::Install(i) => {
                assert!(i.ipa.ends_with("ProjectAvalanche.app"), "{}", i.ipa.display());
                assert!(!i.launch, "the console step launches instead");
                assert_eq!(
                    i.dev_seed.as_ref().map(|s| (s.game_data.as_path(), s.url.as_str())),
                    Some((Path::new("/tmp/stage/GameData"), "http://mac.local:8000"))
                );
            }
            other => panic!("expected install, got {}", other.name()),
        }
    }

    #[test]
    fn dev_uses_a_default_dev_data_url_and_launches_without_a_console() {
        let mut opts = Options::new(Action::Dev);
        opts.team = Some("AB12CD34EF".into());
        opts.stage = PathBuf::from("/tmp/stage");
        opts.platform_dir = Some(PathBuf::from("/tmp"));
        opts.no_stage = true;
        opts.dev_port = 9123;
        let plan = Bundle::new(opts).plan().unwrap();
        let names: Vec<&str> = plan.steps.iter().map(Step::name).collect();
        assert_eq!(names, ["xcode", "install"]);
        match &plan.steps[0] {
            Step::Xcode(x) => {
                let url = x.dev_data.as_deref().expect("a default dev-data url");
                assert!(url.starts_with("http://") && url.ends_with(":9123"), "{url}");
            }
            other => panic!("expected xcode, got {}", other.name()),
        }
        match &plan.steps[1] {
            Step::Install(i) => {
                assert!(i.launch);
                assert!(i.dev_seed.is_some(), "a fresh dev container seeds its mirror");
            }
            other => panic!("expected install, got {}", other.name()),
        }
    }

    #[test]
    fn dev_needs_an_iso_only_when_staging_and_nothing_is_extracted() {
        let mut opts = Options::new(Action::Dev);
        opts.team = Some("AB12CD34EF".into());
        opts.data = PathBuf::from("/definitely/not/extracted");
        opts.stage = PathBuf::from("/tmp/stage");
        opts.platform_dir = Some(PathBuf::from("/tmp"));
        let err = Bundle::new(opts).plan().err().expect("no --iso must fail").to_string();
        assert!(err.contains("--iso"), "{err}");
    }

    #[test]
    fn dev_data_plans_the_server_step() {
        let mut opts = Options::new(Action::DevData);
        opts.stage = PathBuf::from("/tmp/stage");
        opts.dev_port = 8123;
        let plan = Bundle::new(opts).plan().unwrap();
        assert_eq!(plan.steps.len(), 1);
        match &plan.steps[0] {
            Step::DevData(server) => {
                assert_eq!(server.stage, PathBuf::from("/tmp/stage"));
                assert_eq!(server.port, 8123);
                assert_eq!(server.host, "0.0.0.0");
            }
            other => panic!("expected dev-data, got {}", other.name()),
        }
    }
}
