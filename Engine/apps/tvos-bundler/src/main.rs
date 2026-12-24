//! `tvos-bundler`: the user's own SSX (2012) Xbox 360 ISO to a tvOS app.
//!
//! One command per step, and one that runs them all:
//! ```text
//! tvos-bundler extract  --iso ~/ssx.iso                 # ISO → Extracted/
//! tvos-bundler stage                                   # Extracted/ → Stage/ (lower-cased GameData, fonts, launch.json, DLC)
//! tvos-bundler xcode --config sim                      # Stage/ → xcode/ (project, static library, .app)
//! tvos-bundler sim --seconds 90 -- --boot-movie skip   # install and run in the Simulator
//! tvos-bundler build-sim --iso ~/ssx.iso --seconds 90  # all of it, extracting only when needed
//! tvos-bundler dev-data                                # serve Stage/GameData over the LAN for the device loop
//! tvos-bundler dev --device "Living Room"              # stage, build a small dev .app, install it, run against dev-data
//! ```
//!
//! The folders come from `$AVALANCHE_GAME_DATA`, default `<main checkout>/Game-Data`; see `bundle.rs`.
//!
//! **The output contains the user's own disc data. It must never be shared.**

mod bundle;
mod check;
mod device;
mod devdata;
mod extract;
mod paths;
mod sim;
mod stage;
mod template;
mod textures;
mod tool;
mod util;
mod xcode;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

use crate::bundle::{Action, Bundle, Config, Options};

#[derive(Parser)]
#[command(
    name = "tvos-bundler",
    version,
    about = "Project Avalanche on tvOS: the user's own SSX (2012) Xbox 360 ISO to a tvOS app",
    after_help = "The app and its IPA contain the user's own disc data: never share them."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// The ISO to `Extracted/`: the launcher's own extraction, in-process, resumable.
    Extract {
        /// The SSX (2012) Xbox 360 ISO.
        #[arg(long, value_name = "ISO")]
        iso: PathBuf,
        /// Where the extraction goes (default `<game data>/Extracted`).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
    },
    /// Report whether a folder is a complete extraction (the marker, the content index and every file's size).
    Check {
        /// The folder to check (default `<game data>/Extracted`).
        #[arg(long, value_name = "DIR")]
        data: Option<PathBuf>,
    },
    /// List the Apple TVs paired with this Mac.
    Devices,
    /// The ISO to an IPA for the Apple TV: extract when needed, stage, archive, export.
    BuildDevice {
        /// The ISO; needed only when `Extracted/` is missing or unfinished.
        #[arg(long, value_name = "ISO")]
        iso: Option<PathBuf>,
        /// The extraction to use (default `<game data>/Extracted`).
        #[arg(long, value_name = "DIR")]
        data: Option<PathBuf>,
        /// The stage root (default `<game data>/Stage`).
        #[arg(long, value_name = "DIR")]
        stage: Option<PathBuf>,
        /// Where the archive and the IPA go (default `<game data>/Device`).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// The app's bundle id (default `org.projavalanche.tvos.<team>`, stable across runs).
        #[arg(long, value_name = "ID")]
        bundle_id: Option<String>,
        /// The Apple Developer Team ID (default: the Mac's first Apple Development identity).
        #[arg(long, value_name = "TEAM")]
        team: Option<String>,
        /// Export an unsigned IPA (install it yourself; not through `tvos-bundler install`).
        #[arg(long, conflicts_with = "team")]
        no_sign: bool,
        /// The crate with the `staticlib`.
        #[arg(long, value_name = "PACKAGE", default_value = "avalanche-game")]
        package: String,
        /// The text language the game starts in.
        #[arg(long, value_name = "LANG", default_value = "eng_us")]
        lang: String,
        /// A DLC dump: a .zip or a folder of content packages (default `<game data>/dlc.zip` when it exists).
        #[arg(long, value_name = "FILE|DIR")]
        dlc: Option<PathBuf>,
        /// Leave the DLC out and remove one a previous stage installed.
        #[arg(long, conflicts_with = "dlc")]
        no_dlc: bool,
        /// Prebaked ASTC chain cap in pixels (default 1024).
        #[arg(long, value_name = "PX", default_value_t = crate::textures::DEFAULT_ASTC_MAX_SIDE)]
        astc_max_side: u32,
        /// Skip the ASTC prebake (the app decodes textures on the device).
        #[arg(long)]
        no_astc: bool,
        /// Omit the Extended Virtual Addressing entitlement (Personal Teams cannot sign it).
        #[arg(long)]
        no_extended_va: bool,
        /// Omit the Game Center entitlement (Personal Teams cannot sign it).
        #[arg(long)]
        no_game_center: bool,
        /// Omit the iCloud key-value store entitlement (Personal Teams cannot sign it).
        #[arg(long)]
        no_icloud: bool,
    },
    /// Install the signed IPA on the Apple TV and launch it (the save is backed up first).
    Install {
        /// The Apple TV's UDID or name (default the first paired one).
        #[arg(long, value_name = "UDID|NAME")]
        device: Option<String>,
        /// The IPA (default `<out>/ProjectAvalanche.ipa`).
        #[arg(long, value_name = "FILE")]
        ipa: Option<PathBuf>,
        /// The device build's folder, for the IPA and the archive (default `<game data>/Device`).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        #[arg(long, value_name = "ID")]
        bundle_id: Option<String>,
        /// Re-export and re-sign the last archive (the 7-day renewal) instead of installing what is there.
        #[arg(long)]
        resign_only: bool,
        /// The Apple Developer Team ID, for --resign-only.
        #[arg(long, value_name = "TEAM")]
        team: Option<String>,
    },
    /// The app's console for a while, then the system's crash logs (a Jetsam kill is one).
    Logs {
        /// The Apple TV's UDID or name (default the first paired one).
        #[arg(long, value_name = "UDID|NAME")]
        device: Option<String>,
        #[arg(long, value_name = "ID")]
        bundle_id: Option<String>,
        /// Where the console log and the crash logs go (default `demos/S6/<timestamp>`).
        #[arg(long, value_name = "DIR")]
        demo: Option<PathBuf>,
        /// How long the console is captured, in seconds (default 60).
        #[arg(long, value_name = "N")]
        seconds: Option<u64>,
        /// Collect the perf tables (`perf.tsv`, `hitches.tsv`, `pipelines.tsv`) beside `console.log`.
        #[arg(long)]
        perf: bool,
        /// A variable for the app, `K=V` (repeatable): `--env SSX_MEMORY_LOG=10`.
        #[arg(long = "env", value_name = "K=V")]
        env: Vec<String>,
        /// The game's own arguments, after `--`.
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Put a backed-up save folder back into the app's container.
    RestoreSave {
        /// The Apple TV's UDID or name (default the first paired one).
        #[arg(long, value_name = "UDID|NAME")]
        device: Option<String>,
        #[arg(long, value_name = "ID")]
        bundle_id: Option<String>,
        /// The backup folder (a `Game-Data/save-backups/<timestamp>`).
        #[arg(long, value_name = "DIR")]
        from: PathBuf,
    },
    /// `Extracted/` to `Stage/`: lower-cased `GameData/`, `fonts/`, `launch.json`, and a DLC dump when there is one.
    Stage {
        /// The extraction to stage (default `<game data>/Extracted`).
        #[arg(long, value_name = "DIR")]
        data: Option<PathBuf>,
        /// The stage root (default `<game data>/Stage`).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// The text language the game starts in.
        #[arg(long, value_name = "LANG", default_value = "eng_us")]
        lang: String,
        /// The fonts folder (default this checkout's `Engine/assets/fonts`).
        #[arg(long, value_name = "DIR")]
        fonts: Option<PathBuf>,
        /// A DLC dump: a .zip or a folder of LIVE/CON/PIRS content packages (default `<game data>/dlc.zip` when it
        /// exists). Installed into `GameData/DLC` and mounted by the app.
        #[arg(long, value_name = "FILE|DIR")]
        dlc: Option<PathBuf>,
        /// Leave the DLC out and remove one a previous stage installed.
        #[arg(long, conflicts_with = "dlc")]
        no_dlc: bool,
        /// Prebaked ASTC chain cap in pixels (default 1024).
        #[arg(long, value_name = "PX", default_value_t = crate::textures::DEFAULT_ASTC_MAX_SIDE)]
        astc_max_side: u32,
        /// Skip the ASTC prebake (the app decodes textures on the device).
        #[arg(long)]
        no_astc: bool,
    },
    /// `Stage/` to an Xcode project and (by default) a `.app`.
    Xcode {
        /// The stage root (default `<game data>/Stage`).
        #[arg(long, value_name = "DIR")]
        stage: Option<PathBuf>,
        /// The Simulator or the Apple TV.
        #[arg(long, value_enum, default_value = "sim")]
        config: Config,
        /// The app's bundle id (default `org.projavalanche.tvos.<team>`, stable across runs).
        #[arg(long, value_name = "ID")]
        bundle_id: Option<String>,
        /// The Apple Developer Team ID; a device build is signed with it.
        #[arg(long, value_name = "TEAM")]
        team: Option<String>,
        /// The crate with the `staticlib` (default `avalanche-game`; `tvos-smoke` until S4).
        #[arg(long, value_name = "PACKAGE", default_value = "avalanche-game")]
        package: String,
        /// The generated project's folder (default `<stage>/xcode`).
        #[arg(long, value_name = "DIR")]
        project_dir: Option<PathBuf>,
        /// Only write the project and build the library; do not run `xcodebuild`.
        #[arg(long)]
        no_build: bool,
        /// Omit the Extended Virtual Addressing entitlement (Personal Teams cannot sign it).
        #[arg(long)]
        no_extended_va: bool,
        /// Omit the Game Center entitlement (Personal Teams cannot sign it).
        #[arg(long)]
        no_game_center: bool,
        /// Omit the iCloud key-value store entitlement (Personal Teams cannot sign it).
        #[arg(long)]
        no_icloud: bool,
        /// `Engine/platform/tvos` (default this checkout's).
        #[arg(long, value_name = "DIR")]
        platform_dir: Option<PathBuf>,
        /// An already-built static library: skip the `cargo build` (it must match the configuration's triple).
        #[arg(long, value_name = "FILE")]
        staticlib: Option<PathBuf>,
        /// Dev loop: serve GameData from the Mac at this URL instead of bundling it (the app writes the URL to
        /// `<stage>/devdata.json` and syncs `Stage/GameData` into Library/Caches).
        #[arg(long, value_name = "URL")]
        dev_data: Option<String>,
    },
    /// Serve `Stage/GameData` to the Apple TV (and Simulator) over the local network for the device loop.
    DevData {
        /// The stage root (default `<game data>/Stage`).
        #[arg(long, value_name = "DIR")]
        stage: Option<PathBuf>,
        /// The port to listen on (default 8000).
        #[arg(long, value_name = "PORT", default_value_t = 8000)]
        port: u16,
        /// The bind address (default `0.0.0.0`: the local network).
        #[arg(long, value_name = "ADDR")]
        host: Option<String>,
    },
    /// Fast device loop: stage, build a dev app (no GameData in its bundle), install the `.app` directly and run it
    /// against a running `dev-data` server. The app mirrors only changed data files into Library/Caches.
    Dev {
        /// The ISO; needed only when `Extracted/` is missing or unfinished.
        #[arg(long, value_name = "ISO")]
        iso: Option<PathBuf>,
        /// The extraction to stage (default `<game data>/Extracted`).
        #[arg(long, value_name = "DIR")]
        data: Option<PathBuf>,
        /// The stage root (default `<game data>/Stage`).
        #[arg(long, value_name = "DIR")]
        stage: Option<PathBuf>,
        /// The Apple TV's UDID or name (default the first paired one).
        #[arg(long, value_name = "UDID|NAME")]
        device: Option<String>,
        /// The app's bundle id (default `org.projavalanche.tvos.<team>`, stable across runs).
        #[arg(long, value_name = "ID")]
        bundle_id: Option<String>,
        /// The Apple Developer Team ID (default: the Mac's first Apple Development identity).
        #[arg(long, value_name = "TEAM")]
        team: Option<String>,
        /// The crate with the `staticlib`.
        #[arg(long, value_name = "PACKAGE", default_value = "avalanche-game")]
        package: String,
        /// The Mac's dev-data URL (default `http://<LocalHostName>.local:<port>`).
        #[arg(long, value_name = "URL")]
        dev_data: Option<String>,
        /// The port the `dev-data` server listens on (default 8000).
        #[arg(long, value_name = "PORT", default_value_t = 8000)]
        port: u16,
        /// Use the stage as it is (do not stage again).
        #[arg(long)]
        no_stage: bool,
        /// An already-built static library: skip the `cargo build`.
        #[arg(long, value_name = "FILE")]
        staticlib: Option<PathBuf>,
        /// Omit the Extended Virtual Addressing entitlement (Personal Teams cannot sign it).
        #[arg(long)]
        no_extended_va: bool,
        /// Omit the Game Center entitlement (Personal Teams cannot sign it).
        #[arg(long)]
        no_game_center: bool,
        /// Omit the iCloud key-value store entitlement (Personal Teams cannot sign it).
        #[arg(long)]
        no_icloud: bool,
        /// Where the console log goes when --seconds is given (default `demos/S5/<timestamp>`).
        #[arg(long, value_name = "DIR")]
        demo: Option<PathBuf>,
        /// Capture the app's console for this many seconds after installing (the first sync's progress is there).
        #[arg(long, value_name = "N")]
        seconds: Option<u64>,
        /// Collect the perf tables beside `console.log` (with --seconds).
        #[arg(long)]
        perf: bool,
        /// A variable for the app, `K=V` (repeatable).
        #[arg(long = "env", value_name = "K=V")]
        env: Vec<String>,
        /// The game's own arguments, after `--`.
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Install the app on a booted Apple TV Simulator, run it, and keep its console.
    Sim {
        /// The `.app` (default the one the Xcode step built under `<stage>/xcode`).
        #[arg(long, value_name = "APP")]
        app: Option<PathBuf>,
        /// The bundle id (default the one `xcode` would use).
        #[arg(long, value_name = "ID")]
        bundle_id: Option<String>,
        /// Where the evidence goes (default `<game data>/demos/S5/<timestamp>`).
        #[arg(long, value_name = "DIR")]
        demo: Option<PathBuf>,
        /// How long the app is given, in seconds (default 120).
        #[arg(long, value_name = "N")]
        seconds: Option<u64>,
        /// The Simulator's name or UDID (default the newest tvOS runtime, then the newest Apple TV 4K generation at
        /// 1080p).
        #[arg(long, value_name = "NAME")]
        device: Option<String>,
        /// The stage root, for the default `.app`.
        #[arg(long, value_name = "DIR")]
        stage: Option<PathBuf>,
        /// Collect the perf tables (`perf.tsv`, `hitches.tsv`, `pipelines.tsv`) beside `console.log`.
        #[arg(long)]
        perf: bool,
        /// A variable for the app, `K=V` (repeatable): `--env SSX_SUN_SHADOW=off`.
        #[arg(long = "env", value_name = "K=V")]
        env: Vec<String>,
        /// The game's own arguments, after `--`.
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// The Simulator harness alone: `sim-demo <app> <bundle-id> <out> [--seconds N] [-- args]`.
    #[command(name = "sim-demo", hide = true)]
    SimDemo {
        app: PathBuf,
        bundle_id: String,
        out: PathBuf,
        #[arg(long, value_name = "N")]
        seconds: Option<u64>,
        #[arg(long, value_name = "NAME")]
        device: Option<String>,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Extract when needed, stage, xcode and run in the Simulator, in one go.
    BuildSim {
        /// The ISO; needed only when `Extracted/` is missing or unfinished.
        #[arg(long, value_name = "ISO")]
        iso: Option<PathBuf>,
        /// The extraction to use (default `<game data>/Extracted`).
        #[arg(long, value_name = "DIR")]
        data: Option<PathBuf>,
        /// The stage root (default `<game data>/Stage`).
        #[arg(long, value_name = "DIR")]
        stage: Option<PathBuf>,
        /// Where the evidence goes (default `<game data>/demos/S5/<timestamp>`).
        #[arg(long, value_name = "DIR")]
        demo: Option<PathBuf>,
        /// The text language the game starts in.
        #[arg(long, value_name = "LANG", default_value = "eng_us")]
        lang: String,
        /// A DLC dump: a .zip or a folder of content packages (default `<game data>/dlc.zip` when it exists).
        #[arg(long, value_name = "FILE|DIR")]
        dlc: Option<PathBuf>,
        /// Leave the DLC out and remove one a previous stage installed.
        #[arg(long, conflicts_with = "dlc")]
        no_dlc: bool,
        /// Prebaked ASTC chain cap in pixels (default 1024).
        #[arg(long, value_name = "PX", default_value_t = crate::textures::DEFAULT_ASTC_MAX_SIDE)]
        astc_max_side: u32,
        /// Skip the ASTC prebake (the app decodes textures on the device).
        #[arg(long)]
        no_astc: bool,
        /// The app's bundle id (default `org.projavalanche.tvos.<team>`, stable across runs).
        #[arg(long, value_name = "ID")]
        bundle_id: Option<String>,
        /// The Apple Developer Team ID (a device build is signed with it).
        #[arg(long, value_name = "TEAM")]
        team: Option<String>,
        /// The crate with the `staticlib` (default `avalanche-game`; `tvos-smoke` until S4).
        #[arg(long, value_name = "PACKAGE", default_value = "avalanche-game")]
        package: String,
        /// How long the app is given in the Simulator, in seconds (default 120).
        #[arg(long, value_name = "N")]
        seconds: Option<u64>,
        /// The Simulator's name or UDID (default the newest tvOS runtime, then the newest Apple TV 4K generation at
        /// 1080p).
        #[arg(long, value_name = "NAME")]
        device: Option<String>,
        /// Collect the perf tables (`perf.tsv`, `hitches.tsv`, `pipelines.tsv`) beside `console.log`.
        #[arg(long)]
        perf: bool,
        /// The game's own arguments, after `--`.
        #[arg(last = true)]
        args: Vec<String>,
    },
}

fn main() -> Result<()> {
    prepare_toolchain();
    let cli = Cli::parse();
    if !cfg!(target_os = "macos") {
        anyhow::bail!("the tvOS bundler is a macos tool: it needs Xcode's tvOS SDK, `xcodegen` and `xcrun simctl`");
    }
    let opts = options(cli.command);
    Bundle::new(opts).plan()?.run()
}

fn options(command: Command) -> Options {
    match command {
        Command::Extract { iso, out } => {
            let mut o = Options::new(Action::Extract);
            o.iso = Some(iso);
            if let Some(out) = out {
                o.data = out;
            }
            o
        }
        Command::Devices => Options::new(Action::Devices),
        Command::BuildDevice {
            iso,
            data,
            stage,
            out,
            bundle_id,
            team,
            no_sign,
            package,
            lang,
            dlc,
            no_dlc,
            astc_max_side,
            no_astc,
            no_extended_va,
            no_game_center,
            no_icloud,
        } => {
            let mut o = Options::new(Action::BuildDevice);
            o.iso = iso;
            if let Some(data) = data {
                o.data = data;
            }
            if let Some(stage) = stage {
                o.stage = stage;
            }
            o.out = out;
            o.bundle_id = bundle_id;
            o.team = team;
            o.unsigned = no_sign;
            o.package = package;
            o.lang = lang;
            o.dlc = dlc;
            o.no_dlc = no_dlc;
            o.astc_max_side = astc_max_side;
            o.no_astc = no_astc;
            o.no_extended_va = no_extended_va;
            o.no_game_center = no_game_center;
            o.no_icloud = no_icloud;
            o
        }
        Command::Install { device, ipa, out, bundle_id, resign_only, team } => {
            let mut o = Options::new(Action::Install);
            o.device = device;
            o.ipa = ipa;
            o.out = out;
            o.bundle_id = bundle_id;
            o.resign_only = resign_only;
            o.team = team;
            o
        }
        Command::Logs { device, bundle_id, demo, seconds, perf, env, args } => {
            let mut o = Options::new(Action::Logs);
            o.device = device;
            o.bundle_id = bundle_id;
            o.demo = demo;
            o.seconds = seconds;
            o.perf = perf;
            o.env = env;
            o.game_args = args;
            o
        }
        Command::RestoreSave { device, bundle_id, from } => {
            let mut o = Options::new(Action::RestoreSave);
            o.device = device;
            o.bundle_id = bundle_id;
            o.from = Some(from);
            o
        }
        Command::Check { data } => {
            let mut o = Options::new(Action::Check);
            if let Some(data) = data {
                o.data = data;
            }
            o
        }
        Command::Stage { data, out, lang, fonts, dlc, no_dlc, astc_max_side, no_astc } => {
            let mut o = Options::new(Action::Stage);
            if let Some(data) = data {
                o.data = data;
            }
            if let Some(out) = out {
                o.stage = out;
            }
            o.lang = lang;
            o.fonts = fonts;
            o.dlc = dlc;
            o.no_dlc = no_dlc;
            o.astc_max_side = astc_max_side;
            o.no_astc = no_astc;
            o
        }
        Command::Xcode {
            stage,
            config,
            bundle_id,
            team,
            package,
            project_dir,
            no_build,
            no_extended_va,
            no_game_center,
            no_icloud,
            platform_dir,
            staticlib,
            dev_data,
        } => {
            let mut o = Options::new(Action::Xcode);
            o.config = config;
            o.bundle_id = bundle_id;
            o.team = team;
            o.package = package;
            o.project_dir = project_dir;
            o.platform_dir = platform_dir;
            o.staticlib = staticlib;
            o.dev_data = dev_data;
            if let Some(stage) = stage {
                o.stage = stage;
            }
            o.build = !no_build;
            o.no_extended_va = no_extended_va;
            o.no_game_center = no_game_center;
            o.no_icloud = no_icloud;
            o
        }
        Command::DevData { stage, port, host } => {
            let mut o = Options::new(Action::DevData);
            if let Some(stage) = stage {
                o.stage = stage;
            }
            o.dev_port = port;
            o.dev_host = host;
            o
        }
        Command::Dev {
            iso,
            data,
            stage,
            device,
            bundle_id,
            team,
            package,
            dev_data,
            port,
            no_stage,
            staticlib,
            no_extended_va,
            no_game_center,
            no_icloud,
            demo,
            seconds,
            perf,
            env,
            args,
        } => {
            let mut o = Options::new(Action::Dev);
            o.iso = iso;
            if let Some(data) = data {
                o.data = data;
            }
            if let Some(stage) = stage {
                o.stage = stage;
            }
            o.device = device;
            o.bundle_id = bundle_id;
            o.team = team;
            o.package = package;
            o.dev_data = dev_data;
            o.dev_port = port;
            o.no_stage = no_stage;
            o.staticlib = staticlib;
            o.no_extended_va = no_extended_va;
            o.no_game_center = no_game_center;
            o.no_icloud = no_icloud;
            o.demo = demo;
            o.seconds = seconds;
            o.perf = perf;
            o.env = env;
            o.game_args = args;
            o
        }
        Command::Sim { app, bundle_id, demo, seconds, device, stage, perf, env, args } => {
            let mut o = Options::new(Action::Sim);
            o.app = app;
            o.bundle_id = bundle_id;
            o.demo = demo;
            o.seconds = seconds;
            o.device = device;
            o.perf = perf;
            o.env = env;
            if let Some(stage) = stage {
                o.stage = stage;
            }
            o.game_args = args;
            o
        }
        Command::SimDemo { app, bundle_id, out, seconds, device, args } => {
            let mut o = Options::new(Action::SimDemo);
            o.app = Some(app);
            o.bundle_id = Some(bundle_id);
            o.demo = Some(out);
            o.seconds = seconds;
            o.device = device;
            o.game_args = args;
            o
        }
        Command::BuildSim {
            iso,
            data,
            stage,
            demo,
            lang,
            dlc,
            no_dlc,
            astc_max_side,
            no_astc,
            bundle_id,
            team,
            package,
            seconds,
            device,
            perf,
            args,
        } => {
            let mut o = Options::new(Action::BuildSim);
            o.iso = iso;
            if let Some(data) = data {
                o.data = data;
            }
            if let Some(stage) = stage {
                o.stage = stage;
            }
            o.demo = demo;
            o.lang = lang;
            o.dlc = dlc;
            o.no_dlc = no_dlc;
            o.astc_max_side = astc_max_side;
            o.no_astc = no_astc;
            o.bundle_id = bundle_id;
            o.team = team;
            o.package = package;
            o.seconds = seconds;
            o.device = device;
            o.perf = perf;
            o.game_args = args;
            o
        }
    }
}

/// Makes this process use the Rust toolchain the repository pins, whatever order the shell's `PATH` has: a Homebrew or
/// distribution `cargo`/`rustc` earlier on `PATH` ignores `Engine/rust-toolchain.toml` and lacks the tvOS targets, and
/// `cargo` also runs `rustc` from `PATH`. The rustup shims in `~/.cargo/bin` resolve the pin; putting that folder first
/// and naming its `rustc` keeps both on the pinned toolchain.
fn prepare_toolchain() {
    // Run under `cargo run` or a test harness: the caller chose the toolchain, leave it alone.
    if std::env::var_os("CARGO").is_some() || std::env::var_os("RUSTC").is_some() {
        return;
    }
    let Some(home) = std::env::var_os("HOME") else { return };
    let bin = PathBuf::from(home).join(".cargo/bin");
    if !bin.join("rustc").is_file() || !bin.join("cargo").is_file() {
        return;
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let paths = std::iter::once(bin.clone()).chain(std::env::split_paths(&path));
    if let Ok(joined) = std::env::join_paths(paths) {
        // SAFETY: called first in `main`, before any thread exists.
        unsafe { std::env::set_var("PATH", joined) };
    }
    unsafe { std::env::set_var("RUSTC", bin.join("rustc")) };
}
