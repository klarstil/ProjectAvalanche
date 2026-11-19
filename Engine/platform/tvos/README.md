# Project Avalanche on tvOS

A signed tvOS app of Project Avalanche, made from your own SSX (2012) Xbox 360 disc. The work is split into slices (see
`.brian/plan-tvos-port.md`); this folder holds what the app shell needs, and `Engine/apps/tvos-bundler` is the tool that
puts it together.

**The app and any IPA made from it contain your own disc's data. Never share them.**

## What you need

- A Mac with **Xcode** and its tvOS platform installed (Xcode > Settings > Platforms > tvOS), and the command line
  tools (`xcode-select --install`).
- **XcodeGen**: `brew install xcodegen`.
- A Rust toolchain with the tvOS targets: `rustup target add aarch64-apple-tvos aarch64-apple-tvos-sim` (both are in
  `Engine/rust-toolchain.toml`).
- Your SSX (2012) Xbox 360 ISO.
- For the device: an Apple TV with developer mode on, paired in Xcode > Window > Devices and Simulators, and an Apple
  ID signed in to Xcode > Settings > Accounts.

## Folders

Everything lives under `$AVALANCHE_GAME_DATA` (default `<main checkout>/Game-Data`, so a git worktree finds the main
checkout's data):

```
Game-Data/
  ssx.iso            your disc image (git ignores it)
  Extracted/         big/, disc/, setup.json, content.tsv      (the launcher's extraction)
  Stage/
    GameData/        the same data, lower-cased                (what the app reads)
    fonts/           the six shipped fonts                     (beside the executable)
    launch.json      the game arguments the app adds
    xcode/           project.yml, Info.plist, .xcodeproj, DerivedData
  demos/S5/<time>/   screenshots, run.mp4, console.log
```

`GameData/` is lower-cased because the game lower-cases every asset request and the Apple TV's volume is
case-sensitive: the Simulator would not catch a mismatch, the device would.

## Build and run in the Simulator

```sh
cargo build -p tvos-bundler --release

# one command: extract (when needed), stage, build, run 90 s, keep the evidence
Engine/target/release/tvos-bundler build-sim \
  --iso "$AVALANCHE_GAME_DATA/ssx.iso" --seconds 90

# or step by step
tvos-bundler extract --iso "$AVALANCHE_GAME_DATA/ssx.iso"
tvos-bundler stage
tvos-bundler xcode --config sim
tvos-bundler sim --seconds 90 -- --boot-movie skip --launch exp_alps_grandgolliat_drop_1_race@12 --autoplay
```

The Simulator is the newest installed tvOS runtime and the newest Apple TV 4K generation: the app's deployment target is
tvOS 26.0, so an older runtime cannot install it (the bundler refuses one and says which to install). `--device <name or
UDID>` picks another.

The scripts `scripts/build-sim.sh` and `scripts/sim-demo.sh` are thin wrappers around the same commands.

The game is what `build-sim` and `xcode` build by default (`--package avalanche-game`). The platform smoke app — a lit
cube, the Metal adapter report, a 440 Hz tone and the gamepad log — is still there to check the shell on its own:

```sh
tvos-bundler xcode --config sim --package tvos-smoke
tvos-bundler sim --seconds 30
```

## The Apple TV

Before the first device build:

- On the TV: Settings > System > Developer > **Developer Mode** on, and the TV on the same network as the Mac (or on USB-C).
- In Xcode: Window > Devices and Simulators shows the TV (pair it there if it does not), and an Apple ID is signed in
  under Settings > Accounts with an Apple Development certificate (Manage Certificates).
- The signing team is detected from the Mac's first Apple Development identity; pass `--team <ID>` to choose another.

```sh
# the paired Apple TVs (name, UDID, model, tvOS version, connection)
tvos-bundler devices

# the ISO to a signed IPA: extract when needed, stage, archive, export
tvos-bundler build-device --iso "$AVALANCHE_GAME_DATA/ssx.iso"
# -> Game-Data/Device/ProjectAvalanche.ipa and ProjectAvalanche.xcarchive

# the save is copied to Game-Data/save-backups/<timestamp>/ first, then the app is installed and launched
tvos-bundler install --device "Living Room"

# console for two minutes, then the system's crash logs (a JetsamEvent is a memory kill)
tvos-bundler logs --seconds 120

# put a backed-up save back
tvos-bundler restore-save --from "$AVALANCHE_GAME_DATA/save-backups/2026-11-18T14-30-00Z"
```

A free Apple ID's install expires after **7 days**: run `tvos-bundler install --resign-only`, which re-exports and
re-signs the last archive without rebuilding it.

The generated project is a normal Xcode project too: open `Stage/xcode/ProjectAvalanche.xcodeproj`, pick the Apple TV
as the run destination and press Run.

## Notes

- Deployment target: tvOS 26.0 (the engineer's Apple TV 4K).
- The app icon and the top-shelf backdrop are the user's art in
  `Engine/platform/tvos/src/Assets.xcassets/App Icon & Top Shelf Image.brandassets` (a layered `App Icon.imagestack`, plus
  `Top Shelf Image` 1920x720 and `Top Shelf Image Wide` 2320x720 at 1x/2x). App Store distribution is out of scope.
- `GameData/` is a folder reference in the Xcode project, so the app bundle holds the data as one folder. It is read-only.
- The save and settings live in the app's `Library/Caches/ProjectAvalanche`; slice S8 mirrors the save into
  `NSUserDefaults` so a cache purge does not lose it.
