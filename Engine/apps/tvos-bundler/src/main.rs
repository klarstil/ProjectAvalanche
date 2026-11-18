//! `tvos-bundler`: the user's own SSX (2012) Xbox 360 ISO to a tvOS app.
//!
//! One command per step, and one that runs them all:
//! ```text
//! tvos-bundler extract  --iso ~/ssx.iso                 # ISO → Extracted/
//! tvos-bundler stage                                   # Extracted/ → Stage/ (lower-cased GameData, fonts, launch.json)
//! tvos-bundler xcode --config sim                      # Stage/ → xcode/ (project, static library, .app)
//! tvos-bundler sim --seconds 90 -- --boot-movie skip   # install and run in the Simulator
//! tvos-bundler build-sim --iso ~/ssx.iso --seconds 90  # all of it, extracting only when needed
//! ```
//!
//! The folders come from `$AVALANCHE_GAME_DATA`, default `<main checkout>/Game-Data`; see `bundle.rs`.
//!
//! **The output contains the user's own disc data. It must never be shared.**

mod bundle;
mod check;
mod extract;
mod paths;
mod sim;
mod stage;
mod template;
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
    /// `Extracted/` to `Stage/`: lower-cased `GameData/`, `fonts/` and `launch.json`.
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
        /// `Engine/platform/tvos` (default this checkout's).
        #[arg(long, value_name = "DIR")]
        platform_dir: Option<PathBuf>,
        /// An already-built static library: skip the `cargo build` (it must match the configuration's triple).
        #[arg(long, value_name = "FILE")]
        staticlib: Option<PathBuf>,
    },
    /// Install the app on a booted Apple TV Simulator, run it, and keep screenshots, video and the console.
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
        /// The Simulator's name or UDID (default the first Apple TV).
        #[arg(long, value_name = "NAME")]
        device: Option<String>,
        /// The stage root, for the default `.app`.
        #[arg(long, value_name = "DIR")]
        stage: Option<PathBuf>,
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
        /// The Simulator's name or UDID (default the first Apple TV).
        #[arg(long, value_name = "NAME")]
        device: Option<String>,
        /// The game's own arguments, after `--`.
        #[arg(last = true)]
        args: Vec<String>,
    },
}

fn main() -> Result<()> {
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
        Command::Check { data } => {
            let mut o = Options::new(Action::Check);
            if let Some(data) = data {
                o.data = data;
            }
            o
        }
        Command::Stage { data, out, lang, fonts } => {
            let mut o = Options::new(Action::Stage);
            if let Some(data) = data {
                o.data = data;
            }
            if let Some(out) = out {
                o.stage = out;
            }
            o.lang = lang;
            o.fonts = fonts;
            o
        }
        Command::Xcode { stage, config, bundle_id, team, package, project_dir, no_build, platform_dir, staticlib } => {
            let mut o = Options::new(Action::Xcode);
            o.config = config;
            o.bundle_id = bundle_id;
            o.team = team;
            o.package = package;
            o.project_dir = project_dir;
            o.platform_dir = platform_dir;
            o.staticlib = staticlib;
            if let Some(stage) = stage {
                o.stage = stage;
            }
            o.build = !no_build;
            o
        }
        Command::Sim { app, bundle_id, demo, seconds, device, stage, args } => {
            let mut o = Options::new(Action::Sim);
            o.app = app;
            o.bundle_id = bundle_id;
            o.demo = demo;
            o.seconds = seconds;
            o.device = device;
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
        Command::BuildSim { iso, data, stage, demo, lang, bundle_id, team, package, seconds, device, args } => {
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
            o.bundle_id = bundle_id;
            o.team = team;
            o.package = package;
            o.seconds = seconds;
            o.device = device;
            o.game_args = args;
            o
        }
    }
}
