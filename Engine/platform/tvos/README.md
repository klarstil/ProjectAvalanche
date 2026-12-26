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
  dlc.zip            your DLC dump, when you have one        (optional; never shared)
  Extracted/         big/, disc/, setup.json, content.tsv      (the launcher's extraction)
  Stage/
    GameData/        the same data, lower-cased                (what the app reads)
      DLC/           the installed DLC packages                (when a dump was staged)
    fonts/           the six shipped fonts                     (beside the executable)
    launch.json      the game arguments the app adds
    .dlc.json        which dump produced Stage/GameData/DLC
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

The Simulator is the newest installed tvOS runtime, the newest Apple TV 4K generation, and that generation's 1080p
variant when the runtime has one (`Apple TV 4K (4th generation) (at 1080p)`): the game renders at 1080p, so a 4K
Simulator window only adds host-side present cost. The app's deployment target is tvOS 26.0, so an older runtime cannot
install it (the bundler refuses one and says which to install). `--device <name or UDID>` picks another.

The scripts `scripts/build-sim.sh` and `scripts/sim-demo.sh` are thin wrappers around the same commands.

The game is what `build-sim` and `xcode` build by default (`--package avalanche-game`). The platform smoke app — a lit
cube, the Metal adapter report, a 440 Hz tone and the gamepad log — is still there to check the shell on its own:

```sh
tvos-bundler xcode --config sim --package tvos-smoke
tvos-bundler sim --seconds 30
```

## DLC

The bundler installs your own DLC dump into the app bundle, and the app mounts it at startup. The engine, the package
checks and the mount are the same as the launcher's.

```sh
# Game-Data/dlc.zip is found and installed automatically
tvos-bundler stage

# or name the dump (a .zip or a folder of LIVE/CON/PIRS packages)
tvos-bundler stage --dlc "$AVALANCHE_GAME_DATA/DLC- 4541096D"

# leave it out (and remove a staged copy)
tvos-bundler stage --no-dlc
```

The install extracts each package under `GameData/DLC/<mount name>`, writes `dlc.toml`, and deletes the original
package files: the game reads the extracted folders. A title update inside the dump goes to
`GameData/DLC/Title Updates` and is mounted too. The app passes `--dlc-root`/`--tu-root` itself; `SSX_DLC=off` and
`SSX_TU=off` skip them for an A/B run (`tvos-bundler sim --env SSX_DLC=off`).

A changed zip is reinstalled by the next `stage`; an unchanged one is skipped (the `.dlc.json` stamp). The DLC is
inside the read-only bundle, so it survives a cache purge, and the save mirror (S8) is unaffected.

## The Apple TV

Before the first device build:

- On the TV: Settings > System > Developer > **Developer Mode** on, and the TV on the same network as the Mac (or on USB-C).
- In Xcode: Window > Devices and Simulators shows the TV (pair it there if it does not), and an Apple ID is signed in
  under Settings > Accounts with an Apple Development certificate (Manage Certificates).
- The signing team is detected from the Mac's first Apple Development identity; pass `--team <ID>` to choose another.
Personal (free) Apple ID teams cannot sign the Extended Virtual Addressing or iCloud entitlement: pass
`--no-extended-va --no-icloud` to `build-device` / `xcode` for those teams (and `--no-game-center` if the team
cannot sign Game Center); each flag omits its entitlement and writes the matching `Avalanche*Enabled` Info.plist
flag false. `logs` accepts `--perf`, repeatable `--env K=V` and game arguments after `--` for unattended device
demos.

```sh
# the paired Apple TVs (name, UDID, model, tvOS version, connection)
tvos-bundler devices

# the ISO to a signed IPA: extract when needed, stage, archive, export
tvos-bundler build-device --iso "$AVALANCHE_GAME_DATA/ssx.iso"
# -> Game-Data/Device/ProjectAvalanche.ipa and ProjectAvalanche.xcarchive

# or an unsigned IPA you install yourself (no Apple ID, no team)
tvos-bundler build-device --iso "$AVALANCHE_GAME_DATA/ssx.iso" --no-sign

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

## Fast device loop (dev data over the LAN)

The full bundle carries `GameData` (~4.7 GB, ~13,000 files), so every `build-device` copies it into the `.app` and the
archive, `-exportArchive` zips a multi-GB IPA, and `install` uploads all of it. For day-to-day iteration, `dev-data`
serves `Stage/GameData` from the Mac over the local network and `dev` builds an app whose bundle carries only the
binary and shell (~125 MB): on launch the app mirrors the tree into `Library/Caches/ProjectAvalanche/DevData`,
downloading only files whose BLAKE3 changed since the last sync (`Engine/apps/game/src/devdata.rs`). The engine's roots
are plain paths, so `tvos.rs` points `--big-root`, `--dlc-root`, `--tu-root`, `--odr-index` and the derived
`Cache/Textures` at that mirror.

```sh
# terminal 1: serve Game-Data/Stage/GameData and a manifest of its files (prints the URL, runs until Ctrl-C)
tvos-bundler dev-data

# terminal 2: stage when needed, build the small dev .app, install it, capture the console for two minutes
tvos-bundler dev --device "Living Room" --seconds 120
```

- The first launch downloads the whole tree (~4.7 GB over the LAN; the server hashes it once and caches the result in
  `Stage/.devdata-cache.tsv`). Later code-only runs download nothing and install only the ~125 MB `.app`; a changed data
  file downloads just that file, and files the manifest no longer lists are removed from the mirror. The console
  (`--seconds`) shows the sync progress.
- **Fresh-container first sync:** the in-app sync of ~18,569 files takes longer than tvOS's 20 s launch watchdog, so
  `dev` seeds a container that has no `Library/Caches/ProjectAvalanche/DevData/.sync.tsv` itself: it copies the staged
  `GameData` and the server manifest state over CoreDevice before launching (first run takes a few minutes; later runs
  see `.sync.tsv` and go back to the fast in-app changed-file sync). A manually installed dev build without that seed
  can do the same once (substitute the port and bundle id):
  ```sh
  curl -s http://<Mac-IP>:8000/manifest -o /tmp/devseed.sync.tsv
  xcrun devicectl device copy to --device "Living Room" --domain-type appDataContainer \
    --domain-identifier org.projavalanche.tvos.<team> --remove-existing-content true \
    --source Game-Data/Stage/GameData --destination Library/Caches/ProjectAvalanche/DevData
  xcrun devicectl device copy to --device "Living Room" --domain-type appDataContainer \
    --domain-identifier org.projavalanche.tvos.<team> --source /tmp/devseed.sync.tsv \
    --destination Library/Caches/ProjectAvalanche/DevData/.sync.tsv
  ```
  The next run reports `0 downloaded (...) kept` and boots normally.
- `dev` writes `Stage/devdata.json` (the server URL) into the dev `.app` and renders the Xcode project without the
  `GameData` folder reference; `xcodebuild build` signs the `.app` and `devicectl install app` installs that directory
  directly — no `archive`, `-exportArchive` or IPA. `--dev-data <URL>` overrides the default
  `http://<LocalHostName>.local:8000`; `--port` follows the server's port; `--no-stage` reuses the stage as it is.
- On the Apple TV, allow the local-network prompt the first time. `SSX_DEV_DATA=<url>` overrides the bundled
  `devdata.json`, and `SSX_DEV_DATA=off` ignores it. A dev build has no `GameData` in its bundle: if the server is
  unreachable it logs the sync error and cannot boot. A full `build-device` carries no `devdata.json` and still boots
  from its own bundle.
- The mirror lives in `Library/Caches`, which tvOS may purge; the next launch re-syncs what is missing (the `.sync.tsv`
  state file there records the last manifest). For a standalone run without the Mac, keep using `build-device` +
  `install` as above.
- `dev` without `--seconds` launches without capturing the console. The same dev data works in the Simulator:
  `tvos-bundler xcode --config sim --dev-data http://127.0.0.1:8000` then `tvos-bundler sim` (the Simulator reaches
  the Mac's `dev-data` server on `127.0.0.1`).

## Game Center achievements and iCloud sync

The game's 56 achievements (50 base, 6 Mount Eddie DLC; `Engine/assets/achievements.toml`, stored as
`ssxvprofile.achievements.toml` beside the profile) are reported to **Game Center** when the signed app carries
`com.apple.developer.game-center`: the app shell (`src/main.m`) authenticates `GKLocalPlayer`, presents Game
Center's sign-in controller if Game Center asks for one, and reports each unlocked achievement as 100% complete
once per launch. The identifier is the entry's `game_center` string, or its numeric id as a string when unset;
`SSX_GAME_CENTER=off` disables the reporting for an A/B run.

With `com.apple.developer.ubiquity-kvstore-identifier`, the profile, its ghost file and the achievements are
**synced across the player's Apple TVs through iCloud key-value storage** (`NSUbiquitousKeyValueStore`,
`Engine/apps/game/src/tvos.rs` + `src/tvos_cloud.rs`): keys `ProjectAvalanche.Cloud.Save.v1`,
`ProjectAvalanche.Cloud.Ghosts.v1` and `ProjectAvalanche.Cloud.Achievements.v1` hold sealed values (an 8-byte
saved-at time in milliseconds, then the length-prefixed LZFSE mirror body; each value capped at 900 KiB of the
store's 1 MB quota). The profile and ghosts are last-writer-wins by that saved-at time; achievements merge as a
union. External-change notifications pull changes while the app runs, and `SSX_ICLOUD=off` skips the sync while
keeping the local `NSUserDefaults` mirror.

`--no-game-center` / `--no-icloud` omit the entitlements and set the matching Info.plist flag false (the
Simulator app is unsigned, so both flags are false there). The Extended Virtual Addressing entitlement
(`--no-extended-va`) is independent of both.

## Memory and textures

tvOS enforces a ~2 GiB dirty-memory (`phys_footprint`) per-process cap even on the 8 GB Apple TV 4K 4th gen; the `increased-memory-limit` entitlement is ignored, while `extended-virtual-addressing` is set by `ProjectAvalanche.entitlements.tmpl` for large mappings. Read-only sources/cache entries are mapped with `ssx-files::paged::MappedFile`; decoded UI images and RAM sound sections use unlinked `MAP_SHARED` files (`PagedBytes`/`PagedFloats`); attachment-only UI stencil is `TRANSIENT_ATTACHMENT` (Metal memoryless). `SSX_MEMORY_LOG`, `SSX_MEMORY_WATERMARK_MB` and `SSX_GPU_WATERMARK_MB` log the dirty/clean/graphics breakdown and reclaim before Jetsam (see `docs/tvos-porting.md` §16 and `docs/tvos-flags.md`).

tvOS Metal does not offer BC texture compression, so the disc's DXT blocks arrive as RGBA8 unless prebaked. `tvos-bundler stage` (and `build-sim`/`build-device`) prebakes ASTC LDR entries into `Stage/GameData/Cache/Textures/`:

- Coverage (M2): plane `.xpr`/`.dds` textures whose larger side is over 256 px or whose decoded RGBA mip chain is over 256 KiB. Cubes are prebaked face-major; volumes stay on the decoded path for now. `--no-astc` skips the prebake, `--astc-max-side` (default 1024) caps the prebaked chain.
- Encoder (M4): the Mac-side ARM astcenc via the `ctt-astcenc` 0.7.0 crate (`Engine/apps/tvos-bundler` only; the tvOS app links no encoder and only reads the cache). The AVTC container (`ssx-content/src/texture/cache.rs`, v2) stores the block/channel and encoder identity in the key and a blake3 trailer.
- Block sizes (M3): colour 6x6 `UnormSrgb`, normals 5x5 `Unorm`, data 6x6 `Unorm`, front-end/UI `.dds` 4x4 (text and alpha crispness); a texture whose base dimensions are not multiples of the desired block (wgpu requires compressed dimensions to be multiple of the block) falls back to 8x8 for colour/data and 4x4 for normals, or 4x4 when 8x8 does not fit, and textures whose dimensions fit no block stay RGBA8. Cubes are prebaked face-major; volumes stay decoded for now. Overrides for A/B during `stage`: `SSX_ASTC_COLOR_BLOCK`, `SSX_ASTC_NORMAL_BLOCK`, `SSX_ASTC_DATA_BLOCK` (`4x4`, `5x5`, `6x6`, `8x8`).
- Runtime (M6): tvOS honours the prebaked **ASTC_LDR** cache by default even when the adapter also reports BC (PR-5 fix); `SSX_TEXTURE_FORMAT=bc|astc|rgba` overrides it and `SSX_BC_TEXTURES=off|fallback` forces the CPU path. A prebaked entry is read without decoding the source XPR/DDS; anything else falls back to the decoded path.
- Cap (M7): the texture side cap starts at 512 px on tvOS (`SSX_TEXTURE_CAP` overrides, `off` disables); a memory warning tightens it lock-free to 256 px and lowers the upload budgets (8 MiB/frame → 2 MiB/frame) and decode pool budget (4 MiB in-flight).
- Warnings (M1/M5/M8): the app shell (`src/main.m`) installs an application delegate and a notification observer; both call `avalanche_tvos_memory_warning()`. `SSX_TEST_MEMORY_WARNING_AT=<seconds>` / `SSX_TEST_MEMORY_WARNING=1` triggers the same path without system pressure. The response releases the UI library's decoded images (re-decoded on demand from the file source), work-ahead caches, the mid-ground/globe assets when off the globe, the post LUT, and the mixer's decoded RAM sound cache (a sound decodes again on demand when next started) — never walking assets or entities.
- Front end / movies: `UiFrame` carries only the library images the frame draws (a shared 1×1 placeholder fills the other slots), `Ahead`/`MoviesAhead` cancel and clear on a warning, and VP6 movies map their file read-only with `memmap2` (clean file-backed pages) instead of reading the whole movie into anonymous memory. PNG/JPEG (mods and UI extras, which the tvOS app does not load, since it runs `--no-mods`) still decode through the Rust decoders; ImageIO downsampling is not linked. `NSPurgeableData` (M5) is not applied: the device measurement gate after phases 3–4 decides whether any session-long CPU cache remains material.

## Device validation (Living Room)

The refactor's phase 5 checklist on the paired Apple TV (the simulator's memory gauge is always green, so warnings must be simulated there):

1. `tvos-bundler build-device` then `tvos-bundler install --device "Living Room"` (pin `--bundle-id` on both if they differ); the startup log must show the new marker (`textures: tvos-memory 2026-12-21 [...] target ...`, `memory: tvos-memory ... starting: resident ...`). Confirm the installed bundle id with `devicectl device info apps`.
2. `tvos-bundler logs --device "Living Room" --seconds 180` across boot → front end → two drops; record peak `resident()` and `os_proc_available_memory()` at each milestone (logged at start, level arrival, level stats, suspension, resume and exit).
3. Trigger a warning with Device Hub (Device > Simulate Memory Warning) or `SSX_TEST_MEMORY_WARNING_AT=30` (via `--env`); the log must show one handled warning with the footprint and the released UI/globe/audio caches, and the game must continue. Test Home/suspend/resume.
4. Pull crash logs (`xcrun devicectl device copy from --device "Living Room" --domain-type systemCrashLogs --username mobile --source . --destination <dir>`) and confirm no new ProjectAvalanche Jetsam.
5. Record before/after peak footprint, ASTC block/quality notes (with `SSX_ASTC_*_BLOCK` A/B), stage time/bundle delta and any cap change (`SSX_TEXTURE_CAP`). The free Apple ID's 7-day install uses `install --resign-only`.

Status: the code and simulator-facing hooks above are implemented; the Living Room run and its before/after numbers are pending the physical device. Volumes and ImageIO downsampling remain outside this pass (they stay on the decoded/rust paths); `NSPurgeableData` awaits the measurement gate.

## Shell sources, frameworks and HDR/MetalFX

The app shell is `src/main.m` (scene/Game Center/iCloud/memory-warning/thermal-state observers) and `src/hdr.m` (the
main-thread `AVDisplayManager` display criterion, `UIScreen.currentEDRHeadroom` poller and display-switch observer).
The MetalFX `MTLFXFrameInterpolator` / `MTLFXTemporalScaler` bridge (tvOS 27.2+, runtime `supportsDevice:` gated) is
the shared `Engine/platform/apple/src/framegen.m`, compiled into both the tvOS and macOS app targets.
`xcodegen/project.yml.tmpl` links `AVKit` and `CoreMedia` beside the existing frameworks and weak-links `MetalFX` on
the device SDK only (`OTHER_LDFLAGS[sdk=appletvos*]`); the Simulator SDK has no MetalFX framework, so `framegen.m`
compiles as an unsupported no-op there and the app still starts on tvOS 26. `SHELL_SRC` compiles every `.m` file in
this folder; `APPLE_SRC` compiles the shared bridge.

The tvOS build enables HDR/EDR output by default when supported (`SSX_EDR=0` forces the SDR 8-bit path) and defaults
`SSX_UPSCALE` to `metalfx` (`metalfx-fg` frame generation stays opt-in; `off` forces the plain 1080p path). `metalfx`
renders native 1080p frames directly without the scaler and only activates the MetalFX temporal scaler when the
thermal governor drops to 900p (tvOS 27.2+ and runtime support; otherwise resolves to `off`). The build reads
whole-frame GPU times from Metal completion handlers (T55) and logs the thermal state (`SSX_THERMAL=log|govern`). The
flags are documented in `docs/tvos-flags.md` and the architecture in `docs/tvos-porting.md` §7.12/§7.16.

## Notes

- The platform-level lessons from this port (constraints, hacks and workarounds) are collected in
  `docs/tvos-porting.md`, written so they can be reused on other games' tvOS ports.
- Deployment target: tvOS 26.0 (the engineer's Apple TV 4K).
- The app icon and the top-shelf backdrop are the user's art in
  `Engine/platform/tvos/src/Assets.xcassets/App Icon & Top Shelf Image.brandassets` (a layered `App Icon.imagestack`, plus
  `Top Shelf Image` 1920x720 and `Top Shelf Image Wide` 2320x720 at 1x/2x). App Store distribution is out of scope.
- `GameData/` is a folder reference in the Xcode project, so the app bundle holds the data as one folder. It is read-only.
- The save and settings live in the app's `Library/Caches/ProjectAvalanche`; slice S8 mirrors the save, ghosts and
  achievements into `NSUserDefaults` so a cache purge does not lose them, and the iCloud entitlement adds the
  cross-Apple-TV key-value sync.
