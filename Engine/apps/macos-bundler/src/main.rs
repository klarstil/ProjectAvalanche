//! `macos-bundler`: the user's own SSX (2012) Xbox 360 ISO to a native macOS app.
//!
//! One command per step, and one that runs the build:
//! ```text
//! macos-bundler extract --iso ~/ssx.iso          # ISO → Extracted/
//! macos-bundler stage                            # Extracted/ → Stage/ (lower-cased GameData, fonts, launch.json, DLC)
//! macos-bundler build                            # Stage/ → Stage/macos/ProjectAvalanche.app (extract/stage when needed)
//! macos-bundler run --seconds 30 -- --boot-movie skip  # launch the built app with a console log
//! ```
//!
//! The folders come from `$AVALANCHE_GAME_DATA`, default `<main checkout>/Game-Data`.
//!
//! **The output contains the user's own disc data. It must never be shared.**

mod check;
mod extract;
mod mac;
mod paths;
mod stage;
mod template;
mod tool;
mod util;
mod xcode;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use crate::check::Check;
use crate::extract::Extract;
use crate::mac::Run;
use crate::stage::Stage;
use crate::xcode::Xcode;

#[derive(Parser)]
#[command(
    name = "macos-bundler",
    version,
    about = "Project Avalanche on macOS: the user's own SSX (2012) Xbox 360 ISO to a native macOS app",
    after_help = "The app contains the user's own disc data: never share it."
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
    /// Lower-case the extraction into `Stage/GameData`, copy the fonts and write `launch.json` (and DLC).
    Stage {
        /// The extraction to use (default `<game data>/Extracted`).
        #[arg(long, value_name = "DIR")]
        data: Option<PathBuf>,
        /// The stage root (default `<game data>/Stage`).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// The text language the game starts in.
        #[arg(long, value_name = "LANG", default_value = "eng_us")]
        lang: String,
        /// Where `fonts/` comes from (default `Engine/assets/fonts`).
        #[arg(long, value_name = "DIR")]
        fonts: Option<PathBuf>,
        /// A DLC dump: a .zip or a folder of content packages (default `<game data>/dlc.zip` when it exists).
        #[arg(long, value_name = "FILE|DIR")]
        dlc: Option<PathBuf>,
        /// Leave the DLC out and remove one a previous stage installed.
        #[arg(long, conflicts_with = "dlc")]
        no_dlc: bool,
    },
    /// Extract/stage when needed, build the static library and the `.app`.
    Build {
        /// The ISO; needed only when `Extracted/` is missing or unfinished.
        #[arg(long, value_name = "ISO")]
        iso: Option<PathBuf>,
        /// The extraction to use (default `<game data>/Extracted`).
        #[arg(long, value_name = "DIR")]
        data: Option<PathBuf>,
        /// The stage root (default `<game data>/Stage`).
        #[arg(long, value_name = "DIR")]
        stage: Option<PathBuf>,
        /// The generated project folder (default `<stage>/macos`).
        #[arg(long, value_name = "DIR")]
        project_dir: Option<PathBuf>,
        /// The app's bundle id (default `org.projavalanche.macos`; `<id>.<team>` when `--team` is given).
        #[arg(long, value_name = "ID")]
        bundle_id: Option<String>,
        /// The Apple Developer Team ID; without it the app is built locally with an ad-hoc signature.
        #[arg(long, value_name = "TEAM")]
        team: Option<String>,
        /// The crate with the `staticlib` (default `avalanche-game`).
        #[arg(long, value_name = "PACKAGE", default_value = "avalanche-game")]
        package: String,
        /// The text language the game starts in.
        #[arg(long, value_name = "LANG", default_value = "eng_us")]
        lang: String,
        /// Where `fonts/` comes from (default `Engine/assets/fonts`).
        #[arg(long, value_name = "DIR")]
        fonts: Option<PathBuf>,
        /// A DLC dump: a .zip or a folder of content packages (default `<game data>/dlc.zip` when it exists).
        #[arg(long, value_name = "FILE|DIR")]
        dlc: Option<PathBuf>,
        /// Leave the DLC out and remove one a previous stage installed.
        #[arg(long, conflicts_with = "dlc")]
        no_dlc: bool,
        /// Reuse the existing stage instead of staging again.
        #[arg(long)]
        no_stage: bool,
        /// Omit the Game Center entitlement (only used with `--team`).
        #[arg(long)]
        no_game_center: bool,
        /// Omit the iCloud key-value store entitlement (only used with `--team`).
        #[arg(long)]
        no_icloud: bool,
        /// `Engine/platform/macos` (default this checkout's).
        #[arg(long, value_name = "DIR")]
        platform_dir: Option<PathBuf>,
        /// An already-built static library; skips the `cargo build`.
        #[arg(long, value_name = "FILE")]
        staticlib: Option<PathBuf>,
    },
    /// Launch the built `.app` (with `--seconds`, capture its console and stop at the budget).
    Run {
        /// The `.app` (default `<stage>/macos/DerivedData/Build/Products/Release/ProjectAvalanche.app`).
        #[arg(long, value_name = "APP")]
        app: Option<PathBuf>,
        /// The stage root (default `<game data>/Stage`).
        #[arg(long, value_name = "DIR")]
        stage: Option<PathBuf>,
        /// How long the app is given before it is stopped, in seconds (captures `console.log`).
        #[arg(long, value_name = "N")]
        seconds: Option<u64>,
        /// Where the console log goes (default `<game data>/demos/macos/<timestamp>`).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// A variable for the app, `K=V` (repeatable): `--env SSX_MEMORY_LOG=1`.
        #[arg(long = "env", value_name = "K=V")]
        env: Vec<String>,
        /// The game's own arguments, after `--`.
        #[arg(last = true)]
        args: Vec<String>,
    },
}

fn main() -> Result<()> {
    prepare_toolchain();
    let cli = Cli::parse();
    if !cfg!(target_os = "macos") {
        anyhow::bail!("the macOS bundler is a macOS tool: it needs Xcode, `xcodegen` and `codesign`");
    }
    let game_data = game_data_root();
    match cli.command {
        Command::Extract { iso, out } => {
            let out = out.unwrap_or_else(|| game_data.join("Extracted"));
            Extract { iso, out }.run()
        }
        Command::Check { data } => {
            let data = data.unwrap_or_else(|| game_data.join("Extracted"));
            Check { data }.run()
        }
        Command::Stage { data, out, lang, fonts, dlc, no_dlc } => {
            let data = data.unwrap_or_else(|| game_data.join("Extracted"));
            let stage = out.unwrap_or_else(|| game_data.join("Stage"));
            let fonts = fonts_folder(fonts)?;
            let dlc = dlc_source(dlc, no_dlc, &data, &game_data);
            Stage { data, out: stage, lang, fonts, dlc, no_dlc }.run()
        }
        Command::Build {
            iso,
            data,
            stage,
            project_dir,
            bundle_id,
            team,
            package,
            lang,
            fonts,
            dlc,
            no_dlc,
            no_stage,
            no_game_center,
            no_icloud,
            platform_dir,
            staticlib,
        } => {
            let data = data.unwrap_or_else(|| game_data.join("Extracted"));
            let stage = stage.unwrap_or_else(|| game_data.join("Stage"));
            if !is_extracted(&data) {
                let iso = iso.context(
                    "build needs --iso <path> the first time: the extraction in Extracted/ is missing or unfinished",
                )?;
                Extract { iso, out: data.clone() }.run()?;
            } else {
                println!("using the extraction in {}", data.display());
            }
            if !no_stage {
                let fonts = fonts_folder(fonts)?;
                let dlc = dlc_source(dlc, no_dlc, &data, &game_data);
                Stage { data: data.clone(), out: stage.clone(), lang, fonts, dlc, no_dlc }.run()?;
            } else if !stage.join("GameData").is_dir() {
                bail!("--no-stage: {} has no staged GameData; stage first", stage.display());
            }
            let project_dir = project_dir.unwrap_or_else(|| stage.join("macos"));
            let platform_dir = platform_folder(platform_dir)?;
            let bundle_id = resolved_bundle_id(bundle_id, team.as_deref());
            let app = Xcode {
                stage,
                bundle_id,
                team,
                package,
                project_dir,
                platform_dir,
                staticlib,
                game_center: !no_game_center,
                icloud: !no_icloud,
            }
            .run()?;
            println!("open {} or run `macos-bundler run`", app.display());
            Ok(())
        }
        Command::Run { app, stage, seconds, out, env, args } => {
            let stage = stage.unwrap_or_else(|| game_data.join("Stage"));
            let app = app.unwrap_or_else(|| xcode::app_path(&stage.join("macos")));
            Run { app, seconds, out, game_data, env, args }.run()
        }
    }
}

/// The checkout this binary was built in, found through git so a worktree finds its main checkout's `Game-Data`.
fn checkout_root() -> Option<PathBuf> {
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
fn game_data_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("AVALANCHE_GAME_DATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(root) = checkout_root() {
        return root.join("Game-Data");
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join("Game-Data")
}

fn is_extracted(data: &Path) -> bool {
    ssx_assets::folder::state(data).is_complete()
}

fn fonts_folder(given: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = given {
        return Ok(dir);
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

fn platform_folder(given: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = given {
        return Ok(dir);
    }
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../platform/macos");
    if bundled.is_dir() {
        return Ok(bundled);
    }
    if let Some(root) = checkout_root() {
        let dir = root.join("Engine/platform/macos");
        if dir.is_dir() {
            return Ok(dir);
        }
    }
    bail!("no Engine/platform/macos found (looked in {}); pass --platform-dir", bundled.display())
}

fn dlc_source(given: Option<PathBuf>, no_dlc: bool, data: &Path, game_data: &Path) -> Option<PathBuf> {
    if no_dlc {
        return None;
    }
    if let Some(dlc) = given {
        return Some(dlc);
    }
    let beside = data.parent().unwrap_or(game_data).join("dlc.zip");
    if beside.is_file() {
        return Some(beside);
    }
    let root = game_data.join("dlc.zip");
    root.is_file().then_some(root)
}

fn resolved_bundle_id(given: Option<String>, team: Option<&str>) -> String {
    if let Some(id) = given {
        return id;
    }
    match team {
        Some(team) => format!("org.projavalanche.macos.{}", stable_suffix(team)),
        None => "org.projavalanche.macos".to_string(),
    }
}

/// A bundle-id-safe, stable suffix of a team id: lower-case ASCII letters and digits, a dash for anything else.
fn stable_suffix(team: &str) -> String {
    let mut out: String =
        team.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    out = out.trim_matches('-').to_string();
    if out.is_empty() { "team".to_string() } else { out }
}

/// Makes this process use the Rust toolchain the repository pins, whatever order the shell's `PATH` has: a Homebrew or
/// distribution `cargo`/`rustc` earlier on `PATH` ignores `Engine/rust-toolchain.toml`, and `cargo` also runs `rustc`
/// from `PATH`. The rustup shims in `~/.cargo/bin` resolve the pin; putting that folder first and naming its `rustc`
/// keeps both on the pinned toolchain.
fn prepare_toolchain() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_ids_default_to_the_mac_prefix_and_a_team_suffix() {
        assert_eq!(resolved_bundle_id(None, None), "org.projavalanche.macos");
        assert_eq!(resolved_bundle_id(None, Some("AB12-CD34")), "org.projavalanche.macos.ab12-cd34");
        assert_eq!(resolved_bundle_id(Some("com.example.own".into()), None), "com.example.own");
    }
}
