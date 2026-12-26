//! `xcode`: the stage to an XcodeGen macOS project, and the project to a signed `.app`.
//!
//! Renders `Engine/platform/macos/xcodegen/project.yml.tmpl`, `Info.plist.tmpl` and the entitlements template with the
//! stage's paths and the bundle's identity, builds the Rust static library for `aarch64-apple-darwin` (the desktop
//! feature set, without `--no-default-features`), then runs `xcodegen` and `xcodebuild`.
//!
//! A local build has no team: it is built with `CODE_SIGNING_ALLOWED=NO`, its capability plist flags are false and it
//! gets an ad-hoc signature so the arm64 executable runs. Passing `--team` opts into Xcode automatic signing with the
//! Game Center / iCloud entitlements (Developer ID/notarization is still out of scope).

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::tool;

pub const APP_NAME: &str = "ProjectAvalanche";
pub const SCHEME: &str = "ProjectAvalanche";
/// The macOS app's deployment target: MetalFX frame interpolation's content properties and matrices are macOS 27.0+.
pub const DEPLOYMENT_TARGET: &str = "27.0";

const GAME_CENTER_ENTITLEMENT: &str =
    "\t<!-- Game Center: the app shell authenticates GKLocalPlayer and reports the profile's unlocked achievements
\t     (the catalogue's `game_center` identifiers, or the numeric ids when unset). -->
\t<key>com.apple.developer.game-center</key>
\t<true/>
";
const ICLOUD_ENTITLEMENT: &str =
    "\t<!-- iCloud key-value store: the profile, ghosts and achievements sync through the player's iCloud account.
\t     Personal Teams cannot sign it: `--no-icloud` omits it. -->
\t<key>com.apple.developer.ubiquity-kvstore-identifier</key>
\t<string>$(TeamIdentifierPrefix)$(CFBundleIdentifier)</string>
";

pub struct Xcode {
    pub stage: PathBuf,
    pub bundle_id: String,
    /// The Apple Developer Team ID; `None` builds locally with no team and an ad-hoc signature.
    pub team: Option<String>,
    /// The crate with the `staticlib` (its `[lib] crate-type`).
    pub package: String,
    pub project_dir: PathBuf,
    /// `Engine/platform/macos`: the template, `main.m` and `Info.plist.tmpl`.
    pub platform_dir: PathBuf,
    /// An already-built static library (skips `cargo build`).
    pub staticlib: Option<PathBuf>,
    /// Include the Game Center entitlement when a team is given.
    pub game_center: bool,
    /// Include the iCloud key-value store entitlement when a team is given.
    pub icloud: bool,
}

impl Xcode {
    pub fn run(&self) -> Result<PathBuf> {
        let engine = engine_root()?;
        let staticlib = self.build_staticlib(&engine)?;
        self.build_movie_helper(&engine)?;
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
        self.xcodebuild()?;
        let app = self.app_path();
        if !app.is_dir() {
            bail!("xcodebuild finished but {} is not there", app.display());
        }
        if self.team.is_none() {
            self.ad_hoc_sign(&app)?;
        }
        println!("built {}", app.display());
        Ok(app)
    }

    /// Builds the Rust static library for this Mac and returns its path.
    fn build_staticlib(&self, engine: &Path) -> Result<PathBuf> {
        if let Some(path) = &self.staticlib {
            if !path.is_file() {
                bail!("--staticlib {} is not a file", path.display());
            }
            println!("using the static library {}", path.display());
            return Ok(path.clone());
        }
        let triple = "aarch64-apple-darwin";
        let lib = staticlib_path(engine, triple, &self.package);
        println!("building {} for {triple} (static library)", self.package);
        tool::run_with_env(
            tool::cargo(),
            &cargo_args(&self.package, triple),
            Some(engine),
            &[("MACOSX_DEPLOYMENT_TARGET", DEPLOYMENT_TARGET)],
        )?;
        if !lib.is_file() {
            bail!(
                "{} was not built: does `{}` have `[lib] crate-type = [\"staticlib\"]`?",
                lib.display(),
                self.package
            );
        }
        Ok(lib)
    }

    /// Builds the mod/intro movie decoder (`avalanche-movie`) and puts it where the project copies it from.
    fn build_movie_helper(&self, engine: &Path) -> Result<()> {
        let triple = "aarch64-apple-darwin";
        println!("building ssx-movie's avalanche-movie for {triple}");
        let args: Vec<OsString> =
            ["build", "--release", "--bin", "avalanche-movie", "-p", "ssx-movie", "--target", triple]
                .map(OsString::from)
                .to_vec();
        tool::run_with_env(tool::cargo(), &args, Some(engine), &[("MACOSX_DEPLOYMENT_TARGET", DEPLOYMENT_TARGET)])?;
        let binary = engine.join("target").join(triple).join("release").join("avalanche-movie");
        if !binary.is_file() {
            bail!("{} was not built: does `ssx-movie` have the `avalanche-movie` binary?", binary.display());
        }
        let dir = self.stage.join("helper");
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let dest = dir.join("avalanche-movie");
        fs::copy(&binary, &dest).with_context(|| format!("copying {} to {}", binary.display(), dest.display()))?;
        println!("bundled helper {}", dest.display());
        Ok(())
    }

    /// Renders the project, the `Info.plist` and the entitlements into the project folder.
    fn write_project(&self, staticlib: &Path) -> Result<()> {
        let game = self.stage.join("GameData");
        if !game.is_dir() {
            bail!("{} is missing: run `macos-bundler stage` first", game.display());
        }
        for needed in ["fonts", "launch.json"] {
            if !self.stage.join(needed).exists() {
                bail!(
                    "{} is missing: run `macos-bundler stage` first (the project takes the stage's fonts and \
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

        let signed = self.team.is_some();
        let team = self.team.clone().unwrap_or_default();
        let bundle_prefix = bundle_prefix(&self.bundle_id);
        let staticlib = absolute(staticlib)?;
        let stage = absolute(&self.stage)?;
        let info_plist = absolute(&info_plist)?;
        let entitlements = absolute(&entitlements)?;
        let shell = absolute(&shell)?;
        let apple = absolute(&self.platform_dir.join("../apple/src"))?;
        let game_data_resource =
            format!("      - path: \"{stage}/GameData\"\n        name: GameData\n        type: folder");
        let values = [
            ("APP_NAME", APP_NAME.to_string()),
            ("BUNDLE_PREFIX", bundle_prefix),
            ("BUNDLE_ID", self.bundle_id.clone()),
            ("TEAM", team),
            ("DEPLOYMENT_TARGET", DEPLOYMENT_TARGET.to_string()),
            ("STATICLIB", staticlib),
            ("STAGE", stage),
            ("SHELL_SRC", shell),
            ("APPLE_SRC", apple),
            ("INFO_PLIST", info_plist.clone()),
            ("ENTITLEMENTS", entitlements.clone()),
            ("GAME_DATA_RESOURCE", game_data_resource),
            ("VERSION", env!("CARGO_PKG_VERSION").to_string()),
            ("BUILD", "1".to_string()),
            ("GAME_CENTER_BOOL", plist_bool(self.game_center && signed).to_string()),
            ("ICLOUD_BOOL", plist_bool(self.icloud && signed).to_string()),
            ("METAL_HUD_BOOL", plist_bool(metal_hud_requested()).to_string()),
        ];
        let values: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let rendered = crate::template::render(&project, &values)?;
        let rendered_plist = crate::template::render(&plist, &values)?;
        let entitlement_values = [
            ("GAME_CENTER", if self.game_center && signed { GAME_CENTER_ENTITLEMENT } else { "" }),
            ("ICLOUD", if self.icloud && signed { ICLOUD_ENTITLEMENT } else { "" }),
        ];
        let rendered_entitlements = crate::template::render(&entitlement_template, &entitlement_values)?;
        fs::write(self.project_dir.join("project.yml"), rendered)
            .with_context(|| format!("writing {}", self.project_dir.join("project.yml").display()))?;
        fs::write(&info_plist, rendered_plist).with_context(|| format!("writing {info_plist}"))?;
        fs::write(&entitlements, rendered_entitlements).with_context(|| format!("writing {entitlements}"))?;
        println!("wrote {}, {} and {}", self.project_dir.join("project.yml").display(), info_plist, entitlements);
        Ok(())
    }

    fn xcodebuild(&self) -> Result<()> {
        let args = xcodebuild_args(&self.project_dir, self.team.as_deref())?;
        let xcodebuild = tool::which("xcodebuild", "install Xcode and its command line tools")?;
        tool::run(xcodebuild, &args, None)
    }

    fn ad_hoc_sign(&self, app: &Path) -> Result<()> {
        let codesign = tool::which("codesign", "install Xcode command line tools")?;
        let args: Vec<OsString> = vec![
            "--force".into(),
            "--sign".into(),
            "-".into(),
            "--timestamp=none".into(),
            app.as_os_str().to_os_string(),
        ];
        tool::run(codesign, &args, None)?;
        println!("signed {} ad-hoc (local build)", app.display());
        Ok(())
    }

    pub fn app_path(&self) -> PathBuf {
        app_path(&self.project_dir)
    }
}

pub fn app_path(project_dir: &Path) -> PathBuf {
    project_dir.join("DerivedData/Build/Products/Release").join(format!("{APP_NAME}.app"))
}

/// The `cargo build` of the static library (desktop features: net + scripts).
pub fn cargo_args(package: &str, triple: &str) -> Vec<OsString> {
    ["build", "--release", "--lib", "-p", package, "--target", triple].map(OsString::from).to_vec()
}

pub fn xcodebuild_args(project_dir: &Path, team: Option<&str>) -> Result<Vec<OsString>> {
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
        "macosx".into(),
        "-derivedDataPath".into(),
        derived.into_os_string(),
    ];
    match team {
        Some(team) => {
            args.push(OsString::from(format!("DEVELOPMENT_TEAM={team}")));
            args.push(OsString::from("CODE_SIGN_STYLE=Automatic"));
            args.push(OsString::from("-allowProvisioningUpdates"));
        }
        None => {
            args.push(OsString::from("CODE_SIGNING_ALLOWED=NO"));
            args.push(OsString::from("CODE_SIGNING_REQUIRED=NO"));
            args.push(OsString::from("CODE_SIGN_IDENTITY="));
        }
    }
    args.push(OsString::from("DEBUG_INFORMATION_FORMAT=dwarf"));
    args.push(OsString::from("build"));
    Ok(args)
}

pub fn staticlib_path(engine: &Path, triple: &str, package: &str) -> PathBuf {
    let name = package.replace('-', "_");
    engine.join("target").join(triple).join("release").join(format!("lib{name}.a"))
}

fn bundle_prefix(bundle_id: &str) -> String {
    bundle_id.rsplit_once('.').map_or_else(|| bundle_id.to_string(), |(head, _)| head.to_string())
}

fn metal_hud_requested() -> bool {
    matches!(std::env::var("SSX_METAL_HUD").ok().as_deref().map(str::trim), Some("1" | "on" | "true" | "yes"))
}

fn plist_bool(on: bool) -> &'static str {
    if on { "<true/>" } else { "<false/>" }
}

pub fn engine_root() -> Result<PathBuf> {
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if built.join("Cargo.toml").is_file() {
        return Ok(built);
    }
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
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../platform/macos")
    }

    fn values<'a>(game_resource: &'a str, game_center: &'a str, icloud: &'a str) -> Vec<(&'a str, &'a str)> {
        vec![
            ("APP_NAME", APP_NAME),
            ("BUNDLE_PREFIX", "org.projavalanche.macos"),
            ("BUNDLE_ID", "org.projavalanche.macos"),
            ("TEAM", ""),
            ("DEPLOYMENT_TARGET", DEPLOYMENT_TARGET),
            ("STATICLIB", "/tmp/libavalanche_game.a"),
            ("STAGE", "/tmp/stage"),
            ("SHELL_SRC", "/tmp/shell"),
            ("APPLE_SRC", "/tmp/apple"),
            ("INFO_PLIST", "/tmp/stage/macos/Info.plist"),
            ("ENTITLEMENTS", "/tmp/stage/macos/ProjectAvalanche.entitlements"),
            ("GAME_DATA_RESOURCE", game_resource),
            ("VERSION", "0.4.4"),
            ("BUILD", "1"),
            ("GAME_CENTER_BOOL", game_center),
            ("ICLOUD_BOOL", icloud),
            ("METAL_HUD_BOOL", plist_bool(false)),
        ]
    }

    #[test]
    fn the_real_project_template_renders_with_no_placeholder_left() {
        let text = fs::read_to_string(platform().join("xcodegen/project.yml.tmpl")).unwrap();
        let resource = format!("      - path: \"/tmp/stage/GameData\"\n        name: GameData\n        type: folder");
        let values = values(&resource, plist_bool(false), plist_bool(false));
        let out = crate::template::render(&text, &values).unwrap();
        assert!(out.contains("PRODUCT_BUNDLE_IDENTIFIER: org.projavalanche.macos"));
        assert!(out.contains("-force_load"));
        assert!(out.contains("/tmp/libavalanche_game.a"));
        assert!(out.contains("platform: macOS"));
        assert!(out.contains("AppKit.framework"));
        assert!(out.contains("GameKit.framework"));
        assert!(out.contains("/tmp/stage/GameData"));
        assert!(out.contains("/tmp/stage/fonts"));
        assert!(out.contains("-weak_framework"));
    }

    #[test]
    fn the_real_info_plist_template_renders() {
        let text = fs::read_to_string(platform().join("src/Info.plist.tmpl")).unwrap();
        let values = [
            ("APP_NAME", APP_NAME),
            ("VERSION", "0.4.4"),
            ("BUILD", "1"),
            ("DEPLOYMENT_TARGET", DEPLOYMENT_TARGET),
            ("GAME_CENTER_BOOL", plist_bool(false)),
            ("ICLOUD_BOOL", plist_bool(false)),
            ("METAL_HUD_BOOL", plist_bool(false)),
        ];
        let out = crate::template::render(&text, &values).unwrap();
        assert!(out.contains("<string>ProjectAvalanche</string>"));
        assert!(out.contains("<key>CFBundleIconName</key>\n\t<string>AppIcon</string>"));
        assert!(out.contains("<key>NSPrincipalClass</key>\n\t<string>NSApplication</string>"));
        assert!(out.contains("<key>AvalancheGameCenterEnabled</key>\n\t<false/>"));
        assert!(out.contains("<key>AvalancheICloudEnabled</key>\n\t<false/>"));
        assert!(!out.contains("UIApplicationSceneManifest"));
    }

    #[test]
    fn the_entitlements_include_only_the_capabilities_asked_for() {
        let text = fs::read_to_string(platform().join("src/ProjectAvalanche.entitlements.tmpl")).unwrap();
        let render = |game_center, icloud| {
            crate::template::render(
                &text,
                &[
                    ("GAME_CENTER", if game_center { GAME_CENTER_ENTITLEMENT } else { "" }),
                    ("ICLOUD", if icloud { ICLOUD_ENTITLEMENT } else { "" }),
                ],
            )
            .unwrap()
        };
        let all = render(true, true);
        assert!(all.contains("com.apple.developer.game-center"));
        assert!(all.contains("com.apple.developer.ubiquity-kvstore-identifier"));
        let none = render(false, false);
        assert!(!none.contains("com.apple.developer."));
        assert!(none.contains("<dict>") && none.contains("</dict>"));
    }

    #[test]
    fn static_library_names() {
        assert_eq!(
            staticlib_path(Path::new("/e"), "aarch64-apple-darwin", "avalanche-game"),
            PathBuf::from("/e/target/aarch64-apple-darwin/release/libavalanche_game.a")
        );
    }

    #[test]
    fn cargo_args_keep_the_desktop_features_and_target_the_mac() {
        let args: Vec<String> = cargo_args("avalanche-game", "aarch64-apple-darwin")
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["build", "--release", "--lib", "-p", "avalanche-game", "--target", "aarch64-apple-darwin"]);
    }

    #[test]
    fn a_local_build_is_unsigned_and_a_team_build_uses_automatic_signing() {
        let local: Vec<String> = xcodebuild_args(Path::new("/tmp/p"), None)
            .unwrap()
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(local.contains(&"CODE_SIGNING_ALLOWED=NO".to_string()));
        assert!(local.contains(&"macosx".to_string()));
        let signed: Vec<String> = xcodebuild_args(Path::new("/tmp/p"), Some("AB12CD34EF"))
            .unwrap()
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(signed.contains(&"DEVELOPMENT_TEAM=AB12CD34EF".to_string()));
        assert!(signed.contains(&"CODE_SIGN_STYLE=Automatic".to_string()));
        assert!(!signed.contains(&"CODE_SIGNING_ALLOWED=NO".to_string()));
    }
}
