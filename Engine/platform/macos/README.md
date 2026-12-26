# Project Avalanche on macOS

A self-contained macOS app of Project Avalanche, built from your own SSX (2012) Xbox 360 disc. This folder holds the
app shell and the XcodeGen template; `Engine/apps/macos-bundler` is the standalone tool that puts the app together.

**The app contains your own disc's data. Never share it.**

## What you need

- A Mac with **Xcode** and the command line tools (`xcode-select --install`). The app's deployment target is macOS
  27.0 (MetalFX frame interpolation's APIs), so build and run it on that OS or newer.
- **XcodeGen**: `brew install xcodegen`.
- A Rust toolchain with the macOS target: `rustup target add aarch64-apple-darwin` (it is in
  `Engine/rust-toolchain.toml`).
- Your SSX (2012) Xbox 360 ISO.

## Folders

The stage is the same one the tvOS bundler uses under `$AVALANCHE_GAME_DATA` (default `<main checkout>/Game-Data`):

```
Game-Data/
  ssx.iso            your disc image (git ignores it)
  dlc.zip            your DLC dump, when you have one        (optional; never shared)
  Extracted/         big/, disc/, setup.json, content.tsv      (the extraction)
  Stage/
    GameData/        lower-cased disc data, DLC/ inside it      (what the app reads)
    fonts/           the six shipped fonts                      (bundled in Contents/Resources/fonts)
    launch.json      the game arguments the app adds (--lang …)
    .dlc.json        which dump produced Stage/GameData/DLC
    macos/           project.yml, Info.plist, .xcodeproj, DerivedData, ProjectAvalanche.app
  demos/macos/<time>/  console.log of a `run --seconds …`
```

The app is a thin Objective-C `main.m` plus the `avalanche-game` static library, with `GameData` bundled as a folder
reference in `Contents/Resources/GameData`. The mod/intro movie decoder `avalanche-movie` is built by
`macos-bundler` and copied into `Contents/MacOS` beside the executable (the game starts it from there). Saves and
settings live in `~/Library/Application Support/Project Avalanche` (persistent; no cache mirror is needed). The game data are also
readable through `SSX_DEV_DATA=<url>` (or a `Contents/Resources/devdata.json`), matching the tvOS dev-data sync.

## Build and run

```sh
cd Engine && cargo build -p macos-bundler --release && cd ..

# one command: extract (when needed), stage, build Stage/macos/…/ProjectAvalanche.app
Engine/target/release/macos-bundler build --iso "$AVALANCHE_GAME_DATA/ssx.iso"

# or step by step
macos-bundler extract --iso "$AVALANCHE_GAME_DATA/ssx.iso"
macos-bundler stage                                 # lower-cased GameData, fonts, launch.json, DLC
macos-bundler build --no-stage                      # static library + XcodeGen macOS project + .app
macos-bundler run --seconds 60 -- --boot-movie skip --launch exp_alps_grandgolliat_drop_1_race@12 --autoplay
```

`run` starts `Contents/MacOS/ProjectAvalanche` directly, so its console reaches the terminal or, with `--seconds`,
`<game data>/demos/macos/<timestamp>/console.log`; `--env K=V` passes a game switch, and arguments after `--` go to
the game. Open `Game-Data/Stage/macos/ProjectAvalanche.xcodeproj` in Xcode too and press Run.

The stage is shared with the tvOS build. `GameData` is lower-cased for consistency; macOS uses BC textures
(`CompressedTarget::Bc`), so the bundler does not prebake ASTC.

## Signing, Game Center and iCloud

A local build has no team: it is built with `CODE_SIGNING_ALLOWED=NO`, its `Info.plist` capability flags
(`AvalancheGameCenterEnabled`, `AvalancheICloudEnabled`) are false, and it gets an ad-hoc signature so the arm64
executable runs. That build never asks GameKit or `NSUbiquitousKeyValueStore` for an entitlement it lacks.

Pass `--team <TEAM ID>` to build with Xcode automatic signing, the Game Center and iCloud key-value entitlements
(`--no-game-center` / `--no-icloud` omit them). The shell authenticates `GKLocalPlayer` and reports each unlocked
achievement; when iCloud is enabled, the profile, its ghost file and the achievements sync through
`NSUbiquitousKeyValueStore` using the same sealed envelopes, last-writer-wins and union rules as the tvOS app
(`Engine/apps/game/src/cloud_sync.rs`, `tvos_cloud.rs`). The same `SSX_GAME_CENTER=off` / `SSX_ICLOUD=off` switches
apply. The iCloud key-value identifier is per app by default
(`$(TeamIdentifierPrefix)$(CFBundleIdentifier)`), so sharing one store with the tvOS app needs a common identifier in
both entitlements templates. Developer ID signing and notarization are not part of this build.

## HDR, MetalFX, thermals and memory

The macOS shell enables the same rendering features as tvOS when the hardware supports them:

- **EDR/HDR** (`SSX_EDR`, default on; `SSX_EDR=0` for SDR): `Engine/platform/macos/src/edr.m` polls the screen's
  `NSScreen.maximumExtendedDynamicRangeColorComponentValue` and feeds `ssx_bevy::edr`; the vendored `bevy_render`
  surface picker (T57/T61) chooses the `Rgba16Float` extended-linear surface when EDR is on.
- **MetalFX** (`SSX_UPSCALE=off|fsr|metalfx|metalfx-fg`, `SSX_FRAMEGEN=0|1|auto`): the shared
  `Engine/platform/apple/src/framegen.m` bridge is weak-linked on macOS with runtime `supportsDevice:` checks.
  Frame interpolation needs macOS 27.0+ and a supporting GPU; unsupported devices keep the SDR path.
- **Thermals** (`SSX_THERMAL=log|govern`): `NSProcessInfo.thermalState` observations drive the governor.
- **Memory**: process footprint comes from `task_info`; a `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` observer calls
  `ssx_bevy::memory::note_warning()`, and the existing `SSX_MEMORY_LOG` / watermark checks apply.
