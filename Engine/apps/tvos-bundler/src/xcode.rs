//! `xcode`: the stage to an Xcode project, and the project to a `.app`.
//!
//! Renders `Engine/platform/tvos/xcodegen/project.yml.tmpl` and `Info.plist.tmpl` with the stage's paths and the
//! bundle's identity, builds the Rust static library for the configuration's triple, then runs `xcodegen`. The
//! `xcodebuild` step is separate (`build`) because a device build is signed and the bundler's device commands (S6) own
//! that; a Simulator build needs no signing.
//!
//! Everything is generated under the stage's `xcode/` folder, so one stage = one project, and deleting the stage
//! deletes the project with it.

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::bundle::{Config, PlanContext};
use crate::tool;

/// The app's name in the project and the bundle.
pub const APP_NAME: &str = "ProjectAvalanche";
/// The scheme XcodeGen creates for the one target.
pub const SCHEME: &str = "ProjectAvalanche";
/// The plan's decision D8: the engineer's Apple TV 4K runs tvOS 26.
pub const DEPLOYMENT_TARGET: &str = "26.0";

const EXTENDED_VA_ENTITLEMENT: &str =
    "\t<!-- Extended virtual addressing: lets the process map multi-gigabyte backing files (mmap) alongside
\t     the GPU heaps. It does not raise the ~2 GiB per-process dirty-memory limit on tvOS; the
\t     `com.apple.developer.kernel.increased-memory-limit` entitlement is ignored there and is deliberately not
\t     requested (docs/tvos-porting.md). -->
\t<key>com.apple.developer.kernel.extended-virtual-addressing</key>
\t<true/>
";
const GAME_CENTER_ENTITLEMENT: &str =
    "\t<!-- Game Center: the app shell authenticates GKLocalPlayer and reports the profile's unlocked achievements
\t     (the catalogue's `game_center` identifiers, or the numeric ids when unset). Personal Teams cannot sign it:
\t     `--no-game-center` omits it. -->
\t<key>com.apple.developer.game-center</key>
\t<true/>
";
const ICLOUD_ENTITLEMENT: &str =
    "\t<!-- iCloud key-value store: the profile, ghosts and achievements sync across the player's Apple TVs.
\t     Personal Teams cannot sign it: `--no-icloud` omits it. -->
\t<key>com.apple.developer.ubiquity-kvstore-identifier</key>
\t<string>$(TeamIdentifierPrefix)$(CFBundleIdentifier)</string>
";

pub struct Xcode {
    pub stage: PathBuf,
    pub config: Config,
    pub bundle_id: String,
    pub team: Option<String>,
    /// The crate with the `staticlib` (its `[lib] crate-type`).
    pub package: String,
    pub project_dir: PathBuf,
    pub platform_dir: PathBuf,
    /// An already-built static library (skips `cargo build`).
    pub staticlib: Option<PathBuf>,
    /// Run `xcodebuild` too (the `sim`/`build-sim` commands need the `.app`; `xcode` alone may only want the project).
    pub build: bool,
    /// Include the Extended Virtual Addressing entitlement (off for Personal Teams, which cannot sign it).
    pub extended_va: bool,
    /// Include the Game Center entitlement (off with `--no-game-center` for teams that cannot sign it).
    pub game_center: bool,
    /// Include the iCloud key-value store entitlement (off with `--no-icloud` for teams that cannot sign it).
    pub icloud: bool,
}

impl Xcode {
    pub fn run(&self, cx: &mut PlanContext) -> Result<()> {
        let engine = engine_root()?;
        let staticlib = self.build_staticlib(&engine)?;
        self.write_project(&staticlib)?;
        let project = self.project_dir.join(format!("{APP_NAME}.xcodeproj"));
        let xcodegen = tool::which("xcodegen", "install it with `brew install xcodegen`")?;
        tool::run(
            xcodegen,
            &[
                OsString::from("generate"),
                OsString::from("--spec"),
                self.project_dir.join("project.yml").into_os_string(),
                OsString::from("--project"),
                self.project_dir.clone().into_os_string(),
            ],
            None,
        )?;
        println!("generated {}", project.display());
        if self.build {
            self.xcodebuild()?;
            let app = self.app_path();
            if !app.is_dir() {
                bail!("xcodebuild finished but {} is not there", app.display());
            }
            println!("built {}", app.display());
            cx.app = Some(app);
        }
        cx.bundle_id = Some(self.bundle_id.clone());
        Ok(())
    }

    /// Builds the Rust static library for this configuration and returns its path.
    fn build_staticlib(&self, engine: &Path) -> Result<PathBuf> {
        if let Some(path) = &self.staticlib {
            if !path.is_file() {
                bail!("--staticlib {} is not a file", path.display());
            }
            println!("using the static library {}", path.display());
            return Ok(path.clone());
        }
        let triple = self.config.triple();
        let lib = staticlib_path(engine, triple, &self.package);
        println!(
            "building {} for {triple} ({} static library)",
            self.package,
            if self.config == Config::Sim { "Simulator" } else { "device" }
        );
        tool::run(tool::cargo(), &cargo_args(&self.package, triple), Some(engine))?;
        if !lib.is_file() {
            bail!(
                "{} was not built: does `{}` have `[lib] crate-type = [\"staticlib\"]`?",
                lib.display(),
                self.package
            );
        }
        Ok(lib)
    }

    /// Renders the project and the `Info.plist` into the project folder.
    fn write_project(&self, staticlib: &Path) -> Result<()> {
        let game = self.stage.join("GameData");
        if !game.is_dir() {
            bail!("{} is missing: run `tvos-bundler stage` first", game.display());
        }
        for needed in ["fonts", "launch.json"] {
            if !self.stage.join(needed).exists() {
                bail!(
                    "{} is missing: run `tvos-bundler stage` first (the project takes the stage's fonts and \
                     launch.json)",
                    self.stage.join(needed).display()
                );
            }
        }
        let shell = self.platform_dir.join("src");
        if !shell.join("main.m").is_file() {
            bail!("{} has no main.m: is --platform-dir right?", shell.display());
        }
        fs::create_dir_all(&self.project_dir).with_context(|| format!("creating {}", self.project_dir.display()))?;
        let info_plist = self.project_dir.join("Info.plist");
        let entitlements = self.project_dir.join(format!("{APP_NAME}.entitlements"));

        let project = fs::read_to_string(self.platform_dir.join("xcodegen/project.yml.tmpl"))
            .with_context(|| format!("reading {}", self.platform_dir.join("xcodegen/project.yml.tmpl").display()))?;
        let plist = fs::read_to_string(self.platform_dir.join("src/Info.plist.tmpl"))
            .with_context(|| format!("reading {}", self.platform_dir.join("src/Info.plist.tmpl").display()))?;
        let entitlement_template = fs::read_to_string(self.platform_dir.join("src/ProjectAvalanche.entitlements.tmpl"))
            .with_context(|| {
                format!("reading {}", self.platform_dir.join("src/ProjectAvalanche.entitlements.tmpl").display())
            })?;

        let team = self.team.clone().unwrap_or_default();
        let bundle_prefix = bundle_prefix(&self.bundle_id);
        let staticlib = absolute(staticlib)?;
        let stage = absolute(&self.stage)?;
        let info_plist = absolute(&info_plist)?;
        let entitlements = absolute(&entitlements)?;
        let shell = absolute(&shell)?;
        let values = [
            ("APP_NAME", APP_NAME.to_string()),
            ("BUNDLE_PREFIX", bundle_prefix),
            ("BUNDLE_ID", self.bundle_id.clone()),
            ("TEAM", team),
            ("DEPLOYMENT_TARGET", DEPLOYMENT_TARGET.to_string()),
            ("STATICLIB", staticlib),
            ("STAGE", stage),
            ("SHELL_SRC", shell),
            ("INFO_PLIST", info_plist.clone()),
            ("ENTITLEMENTS", entitlements.clone()),
            ("VERSION", env!("CARGO_PKG_VERSION").to_string()),
            ("BUILD", "1".to_string()),
            // The Simulator app is unsigned (`CODE_SIGNING_ALLOWED=NO`), so its entitlements never reach the app:
            // tell the app shell those capabilities are off instead of letting it ask GameKit or iCloud for nothing.
            ("GAME_CENTER_BOOL", plist_bool(self.game_center && self.config == Config::Device).to_string()),
            ("ICLOUD_BOOL", plist_bool(self.icloud && self.config == Config::Device).to_string()),
            ("METAL_HUD_BOOL", plist_bool(metal_hud_requested()).to_string()),
        ];
        let values: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let rendered = crate::template::render(&project, &values)?;
        let rendered_plist = crate::template::render(&plist, &values)?;
        let entitlement_values = [
            ("EXTENDED_VA", if self.extended_va { EXTENDED_VA_ENTITLEMENT } else { "" }),
            ("GAME_CENTER", if self.game_center { GAME_CENTER_ENTITLEMENT } else { "" }),
            ("ICLOUD", if self.icloud { ICLOUD_ENTITLEMENT } else { "" }),
        ];
        let rendered_entitlements = crate::template::render(&entitlement_template, &entitlement_values)?;
        fs::write(self.project_dir.join("project.yml"), rendered)
            .with_context(|| format!("writing {}", self.project_dir.join("project.yml").display()))?;
        fs::write(&info_plist, rendered_plist).with_context(|| format!("writing {info_plist}"))?;
        fs::write(&entitlements, rendered_entitlements).with_context(|| format!("writing {entitlements}"))?;
        println!("wrote {}, {} and {}", self.project_dir.join("project.yml").display(), info_plist, entitlements);
        Ok(())
    }

    /// `xcodebuild` for this configuration.
    fn xcodebuild(&self) -> Result<()> {
        let args = xcodebuild_args(&self.project_dir, self.config, self.team.as_deref())?;
        let xcodebuild = tool::which("xcodebuild", "install Xcode and its command line tools")?;
        tool::run(xcodebuild, &args, None)
    }

    /// Where `xcodebuild` puts the `.app`.
    pub fn app_path(&self) -> PathBuf {
        app_path(&self.project_dir, self.config)
    }
}

/// Where `xcodebuild` puts the `.app` of a project built for `config`.
pub fn app_path(project_dir: &Path, config: Config) -> PathBuf {
    project_dir.join("DerivedData/Build/Products").join(config.products()).join(format!("{APP_NAME}.app"))
}

/// The `cargo build` of the static library.
pub fn cargo_args(package: &str, triple: &str) -> Vec<OsString> {
    // `--lib`: the app links the static library; the package's own binary is not needed, and on tvOS its link fails
    // (`ld: library 'dispatch' not found`, the SDK's libdispatch not being on rustc's link line) while the library is
    // what the Xcode project takes.
    ["build", "--release", "--lib", "-p", package, "--no-default-features", "--target", triple]
        .map(OsString::from)
        .to_vec()
}

/// The `xcodebuild` of the `.app`: unsigned for the Simulator, automatic provisioning for the device.
pub fn xcodebuild_args(project_dir: &Path, config: Config, team: Option<&str>) -> Result<Vec<OsString>> {
    let project = project_dir.join(format!("{APP_NAME}.xcodeproj"));
    let derived = project_dir.join("DerivedData");
    let mut args: Vec<OsString> = vec![
        "-project".into(),
        project.into_os_string(),
        "-scheme".into(),
        SCHEME.into(),
        "-configuration".into(),
        "Release".into(),
        "-sdk".into(),
        config.sdk().into(),
        "-derivedDataPath".into(),
        derived.into_os_string(),
    ];
    match config {
        Config::Sim => args.push(OsString::from("CODE_SIGNING_ALLOWED=NO")),
        Config::Device => {
            let Some(team) = team else {
                bail!(
                    "a device build is signed: pass --team <Apple Developer Team ID> (Xcode > Settings > Accounts), \
                     or run `tvos-bundler devices`"
                );
            };
            args.push(OsString::from(format!("DEVELOPMENT_TEAM={team}")));
            args.push(OsString::from("CODE_SIGN_STYLE=Automatic"));
            args.push(OsString::from("-allowProvisioningUpdates"));
        }
    }
    args.push(OsString::from("build"));
    Ok(args)
}

/// `<engine>/target/<triple>/release/lib<crate>.a`.
pub fn staticlib_path(engine: &Path, triple: &str, package: &str) -> PathBuf {
    let name = package.replace('-', "_");
    engine.join("target").join(triple).join("release").join(format!("lib{name}.a"))
}

/// The `bundleIdPrefix` of a bundle id: everything before the last component.
fn bundle_prefix(bundle_id: &str) -> String {
    bundle_id.rsplit_once('.').map_or_else(|| bundle_id.to_string(), |(head, _)| head.to_string())
}

/// Whether to put `MetalHudEnabled` into the built Info.plist (`SSX_METAL_HUD=1`).
fn metal_hud_requested() -> bool {
    matches!(
        std::env::var("SSX_METAL_HUD").ok().as_deref().map(str::trim),
        Some("1" | "on" | "true" | "yes")
    )
}

/// The Info.plist boolean the app shell reads: `<true/>` or `<false/>`.
fn plist_bool(on: bool) -> &'static str {
    if on { "<true/>" } else { "<false/>" }
}

/// The workspace's `Engine/` folder (the one whose `Cargo.toml` is the workspace).
pub fn engine_root() -> Result<PathBuf> {
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if built.join("Cargo.toml").is_file() {
        return Ok(built);
    }
    // A copied binary: walk up from where we stand.
    let mut dir = std::env::current_dir().context("no current folder")?;
    loop {
        if dir.join("Engine/Cargo.toml").is_file() {
            return Ok(dir.join("Engine"));
        }
        if dir.join("Cargo.toml").is_file() && dir.join("crates/ssx-bevy").is_dir() {
            return Ok(dir);
        }
        if !dir.pop() {
            break;
        }
    }
    bail!("cannot find the Engine workspace (no Cargo.toml with crates/ssx-bevy); run the bundler from the checkout")
}

/// An absolute, `.`- and `..`-free path for the project file: XcodeGen resolves relative paths against the spec's
/// folder, but absolute paths survive the project being opened from Xcode, and a path with `..` in it reads badly in
/// the project and in a build log.
fn absolute(path: &Path) -> Result<String> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().context("no current folder")?.join(path)
    };
    Ok(normalize(&path).to_string_lossy().into_owned())
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                if !out.pop() {
                    out.push(part.as_os_str());
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn platform() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../platform/tvos")
    }

    #[test]
    fn the_real_project_template_renders_with_no_placeholder_left() {
        let text = fs::read_to_string(platform().join("xcodegen/project.yml.tmpl")).unwrap();
        let values = [
            ("APP_NAME", APP_NAME),
            ("BUNDLE_PREFIX", "org.projavalanche.tvos"),
            ("BUNDLE_ID", "org.projavalanche.tvos.ab12"),
            ("TEAM", "AB12CD34EF"),
            ("DEPLOYMENT_TARGET", DEPLOYMENT_TARGET),
            ("STATICLIB", "/tmp/libavalanche_game.a"),
            ("STAGE", "/tmp/stage"),
            ("SHELL_SRC", "/tmp/shell"),
            ("INFO_PLIST", "/tmp/stage/xcode/Info.plist"),
            ("ENTITLEMENTS", "/tmp/stage/xcode/ProjectAvalanche.entitlements"),
            ("VERSION", "0.4.1"),
            ("BUILD", "1"),
        ];
        let out = crate::template::render(&text, &values).unwrap();
        assert!(out.contains("PRODUCT_BUNDLE_IDENTIFIER: org.projavalanche.tvos.ab12"));
        assert!(out.contains("-force_load"));
        assert!(out.contains("/tmp/libavalanche_game.a"));
        assert!(out.contains("GameKit.framework"));
        assert!(out.contains("deploymentTarget:"));
    }

    #[test]
    fn the_real_info_plist_template_renders() {
        let text = fs::read_to_string(platform().join("src/Info.plist.tmpl")).unwrap();
        let values = [
            ("APP_NAME", APP_NAME),
            ("VERSION", "0.4.1"),
            ("BUILD", "1"),
            ("GAME_CENTER_BOOL", plist_bool(true)),
            ("ICLOUD_BOOL", plist_bool(false)),
            ("METAL_HUD_BOOL", plist_bool(false)),
        ];
        let out = crate::template::render(&text, &values).unwrap();
        assert!(out.contains("<string>ProjectAvalanche</string>"));
        assert!(out.contains("ExtendedGamepad"));
        assert!(out.contains("MicroGamepad"));
        assert!(out.contains("<key>AvalancheGameCenterEnabled</key>\n\t<true/>"));
        assert!(out.contains("<key>AvalancheICloudEnabled</key>\n\t<false/>"));
        assert!(out.contains("<key>MetalHudEnabled</key>\n\t<false/>"));
    }

    #[test]
    fn the_project_links_game_kit() {
        let text = fs::read_to_string(platform().join("xcodegen/project.yml.tmpl")).unwrap();
        assert!(text.contains("sdk: GameKit.framework"));
    }

    #[test]
    fn the_entitlements_include_only_the_capabilities_asked_for() {
        let text = fs::read_to_string(platform().join("src/ProjectAvalanche.entitlements.tmpl")).unwrap();
        let render = |extended_va, game_center, icloud| {
            crate::template::render(
                &text,
                &[
                    ("EXTENDED_VA", if extended_va { EXTENDED_VA_ENTITLEMENT } else { "" }),
                    ("GAME_CENTER", if game_center { GAME_CENTER_ENTITLEMENT } else { "" }),
                    ("ICLOUD", if icloud { ICLOUD_ENTITLEMENT } else { "" }),
                ],
            )
            .unwrap()
        };
        let all = render(true, true, true);
        assert!(all.contains("com.apple.developer.kernel.extended-virtual-addressing"));
        assert!(all.contains("com.apple.developer.game-center"));
        assert!(all.contains("com.apple.developer.ubiquity-kvstore-identifier"));
        assert!(all.contains("$(TeamIdentifierPrefix)$(CFBundleIdentifier)"));
        assert!(
            !all.contains("<key>com.apple.developer.kernel.increased-memory-limit</key>"),
            "tvOS ignores the increased memory limit entitlement"
        );
        let none = render(false, false, false);
        assert!(!none.contains("com.apple.developer."));
        assert!(none.contains("<dict>") && none.contains("</dict>"));
    }

    #[test]
    fn static_library_names() {
        assert_eq!(
            staticlib_path(Path::new("/e"), "aarch64-apple-tvos-sim", "avalanche-game"),
            PathBuf::from("/e/target/aarch64-apple-tvos-sim/release/libavalanche_game.a")
        );
    }

    #[test]
    fn cargo_args_name_the_package_and_the_triple() {
        let args: Vec<String> = cargo_args("avalanche-game", "aarch64-apple-tvos-sim")
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "build",
                "--release",
                "--lib",
                "-p",
                "avalanche-game",
                "--no-default-features",
                "--target",
                "aarch64-apple-tvos-sim"
            ]
        );
    }

    #[test]
    fn xcodebuild_args_sign_only_the_device() {
        let sim: Vec<String> = xcodebuild_args(Path::new("/s"), Config::Sim, None)
            .unwrap()
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(sim.contains(&"appletvsimulator".to_string()));
        assert!(sim.contains(&"CODE_SIGNING_ALLOWED=NO".to_string()));
        assert!(!sim.iter().any(|a| a.starts_with("DEVELOPMENT_TEAM")));

        assert!(xcodebuild_args(Path::new("/s"), Config::Device, None).is_err(), "a device build needs a team");
        let device: Vec<String> = xcodebuild_args(Path::new("/s"), Config::Device, Some("AB12"))
            .unwrap()
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(device.contains(&"appletvos".to_string()));
        assert!(device.contains(&"DEVELOPMENT_TEAM=AB12".to_string()));
        assert!(device.contains(&"-allowProvisioningUpdates".to_string()));
        assert!(device.contains(&"CODE_SIGN_STYLE=Automatic".to_string()));
    }

    #[test]
    fn paths_lose_their_dot_dot() {
        assert_eq!(normalize(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
        assert_eq!(normalize(Path::new("/a/b/../../c")), PathBuf::from("/c"));
    }

    #[test]
    fn bundle_prefixes() {
        assert_eq!(bundle_prefix("org.projavalanche.tvos.ab12"), "org.projavalanche.tvos");
        assert_eq!(bundle_prefix("single"), "single");
    }
}
