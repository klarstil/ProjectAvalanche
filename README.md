<h1 align="center">
  <a href="https://projavalanche.com/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
      <source media="(prefers-color-scheme: light)" srcset="docs/logo-light.svg">
      <img alt="Project Avalanche, the SSX 2012 PC port" src="docs/logo-light.svg" width="480">
    </picture>
  </a>
</h1>

<p align="center"><b>SSX (2012) on PC.</b> A native Windows and Linux port of EA's snowboarding game, written in Rust.</p>

<p align="center">
  <a href="https://github.com/MnkyArts/ProjectAvalanche/releases/latest/download/ProjectAvalanche-windows-x64.zip"><img alt="Download SSX 2012 PC port for Windows" src="https://img.shields.io/badge/download-Windows-0078D4?logo=windows&logoColor=white"></a>
  <a href="https://github.com/MnkyArts/ProjectAvalanche/releases/latest/download/ProjectAvalanche-linux-x64.tar.gz"><img alt="Download SSX 2012 PC port for Linux" src="https://img.shields.io/badge/download-Linux-FCC624?logo=linux&logoColor=black"></a>
  <a href="https://projavalanche.com/"><img alt="Website: projavalanche.com" src="https://img.shields.io/badge/website-projavalanche.com-0A9AC0"></a>
  <a href="https://discord.com/invite/XrFGQEfwdJ"><img alt="Discord" src="https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white"></a>
  <a href="https://github.com/MnkyArts/ProjectAvalanche/actions/workflows/build.yml"><img alt="Build" src="https://github.com/MnkyArts/ProjectAvalanche/actions/workflows/build.yml/badge.svg"></a>
</p>

<p align="center">
  <a href="https://recomplauncher.com/game/projectavalanche"><picture><source media="(prefers-color-scheme: dark)" srcset="https://recomplauncher.com/assets/press/launcher/badge-light.svg"><img alt="Get it on RecompLauncher" src="https://recomplauncher.com/assets/press/launcher/badge-dark.svg" height="48"></picture></a>
</p>

Project Avalanche is an unofficial, open-source PC port of SSX (2012), EA's snowboarding game for Xbox 360 and
PlayStation 3. It is a reimplementation, not an emulator, a decompilation or a static recompilation: the game's file
formats and behaviour were reverse-engineered from the retail Xbox 360 disc and rebuilt as new code in Rust on the
[Bevy](https://bevy.org) engine. It runs natively on Windows and Linux and sets up its game data from your own Xbox 360
disc image.

The port is built with help from Claude and is playable from start to finish: the boot movies, the menus and a new
profile, World Tour and Explore, the rider physics decoded from the game's own code, the HUD, the music, speech and
sound effects, the results and your saved progress. Players have finished all nine World Tour chapters and ridden
every track on the disc in Explore. The DLC tracks have seen less play. Each release fixes details that still differ
from the console, so please report what you find on the
[issue tracker](https://github.com/MnkyArts/ProjectAvalanche/issues). Behaviour that isn't decoded yet is
approximated and marked in the code (see [Open questions in the code](#open-questions-in-the-code)).

**You need your own copy of the game:** an ISO image dumped from your retail Xbox 360 disc of SSX (2012). No game
data is included in this repository or in its downloads.

**Website:** [projavalanche.com](https://projavalanche.com/) has the [download page](https://projavalanche.com/download/),
a guide to [playing SSX 2012 on PC](https://projavalanche.com/play-ssx-2012-on-pc/), the
[changelog](https://projavalanche.com/changelog/) and the [FAQ](https://projavalanche.com/faq/). The
[wiki](https://github.com/MnkyArts/ProjectAvalanche/wiki) covers hosting a server, writing Luau scripts and making
mods, maps and gamemodes.

## Features

- The whole career (World Tour), and Explore on every track of the disc with medals, leaderboards and your own
  personal best ghost.
- Rider physics decoded from the original executable: carving, tricks, boost and rewinds, checked against the
  console.
- Online drops on the official servers, or on a dedicated server you host yourself (Windows or Linux, headless).
  Servers on your own network show up in the LAN tab.
- The DLC (Mount Eddie, Japan and the bonus packs), title updates 1.02 and 3.02 and the level-15 update, all from
  your own dumps.
- Mods: custom maps, resources and gamemodes with Luau scripts.
- A launcher that sets the game up from your ISO, extracts it once (about 4.7 GB) and keeps itself up to date.
- Gamepad or keyboard, and Discord Rich Presence (you can switch it off).

## SSX 2012 decomp, recomp or emulator?

If you have looked for a way to play SSX (2012) on PC, you have probably come across emulators and the idea of an
SSX 2012 decomp or recomp. Project Avalanche is a different kind of port. The table shows how they compare:

| | How it works | EA's code in the download | Native PC program |
|---|---|---|---|
| Emulator (Xenia, RPCS3) | runs the unchanged console game in software that imitates the Xbox 360 or the PS3 | the console executable, as it is | no, a console is emulated |
| Decomp (decompilation) | turns the game's machine code back into C or C++ source, function by function | source reconstructed from EA's code | yes, once the source is ported |
| Recomp (static recompilation) | translates the console's PowerPC code into C++ ahead of time | EA's code in translated form | yes |
| **Project Avalanche** (reimplementation) | reverse-engineers the formats and the behaviour, then writes a new program that reads your disc's data | **none**: new Rust code under the MIT License | yes, on Windows and Linux |

The original game is still the reference. We read its executable in Ghidra and its scripts and shaders from the
disc to learn how it behaves, then write that behaviour as our own code. That is also why the port can have things
the console version never had: a Linux version, servers you host yourself and mods. More on the website:
[SSX 2012 decomp](https://projavalanche.com/ssx-2012-decomp/) and
[SSX 2012 recomp](https://projavalanche.com/ssx-2012-recomp/).

## Play SSX 2012 on Windows

1. Download the Windows build (the `ProjectAvalanche-windows-x64` artifact of a CI run, or a release) and
   unpack it anywhere: `Project Avalanche.exe`, `avalanche-game.exe` (the game), `avalanche-movie.exe` (the game's
   decoder of mods' movies, which it starts in a sandbox of its own) and the `fonts` folder must stay in the same
   folder.
2. Start **Project Avalanche.exe**. On the first start, click the large **SET UP GAME DATA** tile, then
   **Select SSX (2012) Xbox 360 ISO…**, and pick your own disc image (an `.iso` dumped from the retail Xbox 360
   disc). The image is only read, never changed.
3. Click **Extract game data**. The game's archives and movies are extracted once (about 4.7 GB) to
   `%LOCALAPPDATA%\Project Avalanche\GameData` (or a folder you choose); you can cancel and resume later.
4. Click the large **PLAY SSX (2012)** tile (the launcher returns to it when the setup is done). The game starts
   in its own window; progress is saved to `%LOCALAPPDATA%\Project Avalanche\Saves\ssxvprofile`. The launcher
   stays open and shows the game's output under **Extras, Output**.
5. **Extras, Tools** starts the asset viewer (fly camera) or a test ride on a single track, drop and rider:
   development tools that need `asset-viewer.exe`, built from the source, next to the launcher; it is not in
   the download.

Every choice is remembered in `%LOCALAPPDATA%\Project Avalanche\settings.json`. The launcher's pictures come
from your own game data once it is set up; your own PNGs in `%LOCALAPPDATA%\Project Avalanche\LauncherArt\`
replace them.

## Play SSX 2012 on Linux

1. Download the Linux build (the `ProjectAvalanche-linux-x64` artifact of a CI run, or a release) and
   unpack `ProjectAvalanche-linux-x64.tar.gz` into a folder of its own (it has no top-level folder:
   `mkdir ProjectAvalanche && tar -xzf ProjectAvalanche-linux-x64.tar.gz -C ProjectAvalanche`):
   `project-avalanche` (the launcher), `avalanche-game` (the game), `avalanche-movie` (the game's decoder of mods'
   movies) and the `fonts` folder must stay in the same folder.
2. Start `./project-avalanche` and set up the game data as on Windows (steps 2 to 4 above). The data goes to
   `~/.local/share/project-avalanche/GameData` (`$XDG_DATA_HOME/project-avalanche`; `PROJECT_AVALANCHE_HOME`
   overrides it), the progress to `~/.local/share/project-avalanche/Saves/ssxvprofile`.

It needs a GPU with a Vulkan driver, ALSA for sound (PipeWire and PulseAudio provide it), Wayland or X11, and the
XDG desktop portal for the ISO file picker. The build is made on Ubuntu 24.04 (x86-64) and runs on distributions
with that glibc or newer.

**Portable mode.** An empty file `portable.txt` beside the launcher keeps everything (settings, profiles, mods and,
by default, the game data) in the folder `PortableData` beside it instead of the system's folder; at its first start
the launcher offers to copy your files in from the system's folder, which it leaves as it is. Installed through
RecompLauncher, the game keeps them in RecompLauncher's data folder for it. `PROJECT_AVALANCHE_HOME` names a folder
over both. **Extras, Files** says which folder is in use and why.

## Play SSX 2012 on macOS

The macOS app is built from source on a Mac; it is not one of the downloads. **The app contains your own disc's
data: never share it.**

You need a Mac with **Xcode** and the command line tools (`xcode-select --install`), **XcodeGen**
(`brew install xcodegen`), a Rust toolchain with the macOS target (`rustup target add aarch64-apple-darwin`), and
your own SSX (2012) Xbox 360 ISO. The app targets macOS 27.0, where MetalFX frame interpolation's APIs are
available.

1. Build the standalone bundler (`Engine/apps/macos-bundler`), the Mac-side tool that turns your ISO into a
   self-contained `.app`:
   ```sh
   cd Engine && cargo build -p macos-bundler --release && cd ..
   ```
2. Build the app. `build` extracts the disc the first time, stages the data lower-cased (with the shipped fonts,
   `launch.json` and the staged DLC), builds the `avalanche-game` static library, generates the XcodeGen macOS
   project and outputs `Game-Data/Stage/macos/DerivedData/Build/Products/Release/ProjectAvalanche.app`:
   ```sh
   Engine/target/release/macos-bundler build --iso "$AVALANCHE_GAME_DATA/ssx.iso"
   ```
   A local build has no team: it is unsigned (ad-hoc signed so arm64 runs) and its Game Center/iCloud capability
   flags are off. `--team <TEAM ID>` opts into Xcode automatic signing with those entitlements; `--no-game-center`
   and `--no-icloud` omit them. `GameData` is bundled inside `Contents/Resources/GameData` and the fonts in
   `Contents/Resources/fonts`; saves and settings live in `~/Library/Application Support/Project Avalanche`. The
   mod/intro movie decoder `avalanche-movie` is built and bundled beside the executable; the generated project (`Game-Data/Stage/macos/ProjectAvalanche.xcodeproj`) opens in Xcode too.
3. Run it with a console capture:
   ```sh
   Engine/target/release/macos-bundler run --seconds 60 \
     --env SSX_MEMORY_LOG=10 \
     -- --boot-movie skip --launch exp_alps_grandgolliat_drop_1_race@12 --autoplay
   ```
   The console goes to `Game-Data/demos/macos/<timestamp>/console.log`; `--env K=V` passes a switch and arguments
   after `--` go to the game. `--app <path>` runs an already built `.app`.
4. DLC (optional): a `Game-Data/dlc.zip` is installed by `stage` (and `build`) automatically; pass `--dlc <file|folder>`
   for another dump or `--no-dlc` to leave it out. The app mounts it at startup; `SSX_DLC=off` / `SSX_TU=off` skip it.
5. Rendering and telemetry match the tvOS app where macOS supports them: HDR/EDR (`SSX_EDR=0` disables), MetalFX
   upscaling/frame interpolation (`SSX_UPSCALE=metalfx|metalfx-fg`, `SSX_FRAMEGEN=auto|0|1`, runtime support probe),
   the thermal governor (`SSX_THERMAL=log|govern`, driven by `NSProcessInfo.thermalState`) and memory footprint /
   pressure logging (`SSX_MEMORY_LOG`, memory-pressure dispatch source). macOS uses BC textures; the bundler does not
   prebake ASTC.

The app shell, signing/iCloud notes and the full layout are in `Engine/platform/macos/README.md`. Developer ID
signing and notarization are not part of this build.

## Play SSX 2012 on tvOS

The tvOS build is made from source on a Mac; it is not one of the downloads. **The app and any IPA made from it
contain your own disc's data: never share them.**

You need a Mac with **Xcode** and its tvOS platform (Xcode > Settings > Platforms > tvOS) and the command line
tools (`xcode-select --install`), **XcodeGen** (`brew install xcodegen`), a Rust toolchain with the tvOS targets
(`rustup target add aarch64-apple-tvos aarch64-apple-tvos-sim`), your own SSX (2012) Xbox 360 ISO, and an Apple TV
with **Developer Mode** on (Settings > System > Developer), paired in Xcode > Window > Devices and Simulators,
with an Apple ID signed in under Xcode > Settings > Accounts.

1. Build the bundler (`Engine/apps/tvos-bundler`), the Mac-side tool that turns your ISO into a tvOS app:
   ```sh
   cd Engine && cargo build -p tvos-bundler --release && cd ..
   ```
2. Build the app. `build-device` extracts the disc the first time, stages the data lower-cased for the Apple TV's
   case-sensitive volume (with the shipped fonts and the prebaked ASTC texture cache), generates the Xcode
   project, archives it and exports the signed IPA to `<game data>/Device/ProjectAvalanche.ipa`:
   ```sh
   Engine/target/release/tvos-bundler build-device --iso "$AVALANCHE_GAME_DATA/ssx.iso"
   ```
   The app is signed with the Extended Virtual Addressing, Game Center and iCloud key-value store entitlements
   (see below). A free (Personal Team) Apple ID cannot sign them: pass `--team <TEAM ID> --no-extended-va
   --no-game-center --no-icloud` (or leave out only the capabilities your team cannot sign). The app's bundle
   id is then `org.projavalanche.tvos.<team>`, lower-cased. `--no-sign` exports an unsigned IPA instead. The
   folders live under `$AVALANCHE_GAME_DATA` (default `Game-Data` in the main checkout); a re-stage reuses the
   prebaked texture cache.
3. Install and launch on the Apple TV. `install` backs up the save already on the TV
   (`Game-Data/save-backups/<timestamp>/`), installs the IPA and launches the app; it is on the Home screen
   afterwards:
   ```sh
   Engine/target/release/tvos-bundler devices
   Engine/target/release/tvos-bundler install --device "Living Room" \
     --bundle-id org.projavalanche.tvos.<team>
   ```
   The generated project (`Game-Data/Stage/xcode/ProjectAvalanche.xcodeproj`) opens in Xcode too: pick the
   Apple TV as the run destination and press Run.
4. DLC (optional): a `Game-Data/dlc.zip` is installed into the app bundle by `stage` (and `build-device`)
   automatically; pass `--dlc <file|folder>` for another dump or `--no-dlc` to leave it out. The app mounts it at
   startup, and `SSX_DLC=off` (or `SSX_TU=off`) skips it for an A/B run. See
   [SSX 2012 DLC, title update and level 15](#ssx-2012-dlc-title-update-and-level-15).
5. Watch the console and measure. `logs` starts the app, prints its console for the given time, then pulls the
   system's crash logs (a `JetsamEvent` is a memory kill). `--perf` collects the perf tables (`perf.tsv`,
   `hitches.tsv`, `pipelines.tsv`) beside `console.log` and ends the run on wall-clock time; `--env K=V` passes
   a switch (`docs/tvos-flags.md`); arguments after `--` go to the game:
   ```sh
   Engine/target/release/tvos-bundler logs --device "Living Room" \
     --bundle-id org.projavalanche.tvos.<team> --seconds 120 --perf \
     --env SSX_MEMORY_LOG=10 \
     -- --boot-movie skip --launch exp_alps_grandgolliat_drop_1_race@12 --autoplay
   ```
6. Keep your save and renew the install. Progress is mirrored into the TV app's `NSUserDefaults`, so a cache
   purge does not lose it; `restore-save --from <backup folder>` puts a backed-up save back. A free Apple ID's
   install expires after **7 days**: `install --resign-only --team <TEAM ID>` re-exports and re-signs the last
   archive without rebuilding it.

**Achievements, Game Center and iCloud.** The port's 56 in-game achievements (50 base and 6 Mount Eddie DLC,
stored beside the profile as `ssxvprofile.achievements.toml` and shown with the game's own unlock notifications)
are reported to **Game Center** when a player is signed in: the app authenticates `GKLocalPlayer` (presenting
Game Center's sign-in screen when it asks for one) and reports each unlocked achievement as completed using its
`game_center` identifier in `Engine/assets/achievements.toml` (the numeric id when unset). On code-signed builds
with the iCloud key-value store entitlement, the profile, its ghost file and the achievements are also **synced
across the player's Apple TVs through iCloud**: the profile and ghost copies are last-writer-wins by their
saved-at time (a newer save from another TV replaces an older local one at the next launch or change
notification), and achievements merge as a union. Both services are on by default for device builds; omit the
entitlements with `--no-game-center` / `--no-icloud`, or skip them at launch with `SSX_GAME_CENTER=off` /
`SSX_ICLOUD=off`. Every save is also mirrored into `NSUserDefaults` on the TV, so a cache purge keeps the
profile, ghosts and achievements even without iCloud.

The platform notes, the app shell and the full device checklist are in `Engine/platform/tvos/README.md` and
`docs/tvos-porting.md`.

**HDR, MetalFX and thermals.** The tvOS build opts into HDR/EDR output when the OS supports it (`SSX_EDR=0` forces
the SDR 8-bit path): an `Rgba16Float` extended-linear Display P3 swapchain, a 1920×1080 window and Metal drawable
(`winit` T59, so the TV performs the 4K upscale and the renderer never targets 3840×2160), an EDR display mapper over
the unchanged SSX code-space look, an isolated linear UI texture, and a hardware GPU timing source (Metal
command-buffer completion handlers, whole-frame). `SSX_UPSCALE=metalfx` is the tvOS default: native 1080p frames
render directly (no scaler) and the governor may drop to 900p, where MetalFX temporal upscales back to 1080p;
`metalfx-fg` opts into frame interpolation (tvOS 27.2+; explicit ping-pong previous-color textures and deterministic
30 Hz render / 60 Hz present). The thermal governor (`SSX_THERMAL=log|govern`, default `govern`) logs
`NSProcessInfo.thermalState` and, after a 3 s level-load warmup, sheds particles and then drops the MetalFX render
from 1080p to 900p only when the MetalFX scaler is available (no 810p). FIFO present pacing is the sole pacer on tvOS
(`bevy_framepace` and `SSX_FPS_CAP` are gone; `SSX_PRESENT_MIN_MS` remains opt-in). The full flag list is in
`docs/tvos-flags.md`.

### Measured on the Apple TV

Numbers from a physical **Apple TV 4K (4th generation, Apple A19 GPU, 8 GB unified memory, tvOS 27.2.1 24K157)**
on 2026-12-22 (before the 2026-12-23 1080p-drawable change: those runs rendered at 1920×1080 and presented at
3840×2160; the current build presents at 1920×1080 and lets the TV upscale). They used a 60 fps cap and the 512 px
texture cap. The signed IPA was 4.1 GB (Personal Team, `--no-extended-va`); the staged data carried 3051 prebaked ASTC
entries (527.7 MiB), and reusing an unchanged prebake cache took 8.4 s. The device reported `BC yes, ASTC yes,
ASTC HDR yes` and at the time selected **BC** as the texture target (the prebaked ASTC cache was bypassed unless
`SSX_TEXTURE_FORMAT=astc`; since the PR-5 ASTC fix tvOS honours the prebaked ASTC_LDR cache by default and
`SSX_TEXTURE_FORMAT=bc` is the escape hatch). Startup reported 1976–1981 MiB available (the ~2 GiB dirty `phys_footprint` cap
applies), a 117–135 MiB initial footprint and 433–447 MiB at the front end (graphics 203 MiB). Boot to the front
end took about 2.0–2.6 s.

- **Siberia drop (helicopter ride, `exp_siberia_boris_drop_4_trick@12`, 100 s):** **55.4 fps** average in the
  perf table, 18.72 ms average frame (17.53 ms median, 26.48 ms p95, 31.19 ms p99); the 5-second fps log read
  57–60 with two 30 fps dips. Peak footprint **1056 MiB** (graphics 580 MiB), 1042 MiB headroom. The simulated
  memory warning released 17.8 MiB UI, 66.3 MiB globe and 271.5 MiB RAM sounds, settling at 1016 MiB with
  1082 MiB headroom. No Jetsam.
- **Mount Eddie DLC drop (`exp_dlc_mnt_eddie_drop_2_trick@12`, 100 s):** **50.0 fps** average, 20.82 ms average
  frame (17.96 ms median, 31.45 ms p95, 32.42 ms p99), with four 29.7–29.9 fps log samples. Peak footprint
  **1173 MiB** (graphics 708 MiB), 925 MiB headroom; the warning's reclaim took it to 1119 MiB with 979 MiB
  headroom. No panic or Jetsam.
- **Himeast death zone (`exp_himeast_lhotse_drop_1_survive@12`, 100 s):** **56.1 fps** average, 18.58 ms average
  frame (18.07 ms median, 25.30 ms p95, 31.80 ms p99). Peak footprint 1013 MiB in the periodic log (986 MiB at
  the warning); graphics 552 MiB, 1112 MiB headroom; reclaim took it to 920 MiB with 1178 MiB headroom. No
  Jetsam.
- **Clean 100 s Mount Eddie run (no forced warning):** peak footprint **1198 MiB** (dirty 384 MiB, clean 415 MiB,
  graphics 724 MiB), 900 MiB headroom; **49.1 fps** average, 21.13 ms average frame (18.14 ms median, 32.18 ms
  p95, 32.84 ms p99). With the 60 fps limiter off it stayed vsync-bound at 56–60 fps and peaked at **1216 MiB**
  footprint (graphics 741 MiB), 882 MiB headroom.
- **Forced ASTC run (`SSX_TEXTURE_FORMAT=astc`, Siberia helicopter, 80 s):** the prebaked path was used (cube
  reflection `ASTC 8x8 srgb`, 256 px, 9 mips, prebaked ASTC); footprint 904–1120 MiB, graphics 508–706 MiB,
  **53.6 fps** average, exit code 0. No Jetsam.

Across all runs `devicectl` found no `JetsamEvent` for the app. Those runs predate T55: the perf tables then
carried no GPU times because Metal reported no timestamp queries inside encoders. Since T55 the
`MTLCommandBuffer` completion handler (`GPUStartTime`/`GPUEndTime`) fills `perf.tsv`'s `gpu_frame`/`gpu_p95` and the
overlay's `Detailed` GPU line with whole-frame completion times (the per-pass columns stay 0). Device validation runs
on 2026-12-24/26 confirmed the 1920×1080 window and drawable, the default tvOS `metalfx` mode renders native 1080p
directly (no scaler) and its missed-vsync governor steps to 900p, where the default ride held 18 of 20 windows at 120
frames/2 s (one at 119, first transition 105; 16.68 ms average, p95 ≤16.88 ms, GPU 13.65–16.48 ms). Native 1080p with
the governor off stayed at 1080p with 8 of 24 windows at 120 and p99 33 ms in 10 (GPU p95 17.6–18.8 ms); a steady Time
Profiler trace found no CPU bottleneck. Metal API + GPU validation surfaced zero-length mesh tangents producing
`INF or NAN detected in interpolant 'world_tangent'` on `pbr_opaque_mesh_pipeline`; `77f145b` sanitizes zero/non-finite
tangents to the all-zero vec4 (unit-tested), with device re-validation pending the Apple TV reconnecting (global
validation's footprint reaches ~1.98 GiB; normal runs have no memory warnings or Jetsam). The A–E matrix (snow
off/on) shows `metalfx-fg` is net-negative at 1080p and 900p on this device (25/23.6 ms average frame, raw MetalFX GPU
~17 ms under load) so it stays opt-in; 900p `metalfx-fg` alternation/reset cadence and its 1600×900→1920×1080 path
were verified. HUD logging (`MTL_HUD_LOG_ENABLED=1`) works, and xctrace Metal System Trace measured the temporal
scaler phases at ~4.7 ms/frame (pre 0.9 / mid 2.0 / post 1.7 ms) versus the main opaque pass ~1.2 ms. The native
macOS app also rebuilt and ran clean `metalfx` autoplay rides (EDR headroom 1.2/16.0, MetalFX support, native
2992×1878 fullscreen, no render errors); a 900p `metalfx-fg` real-clock recording showed balanced
real↔interpolated adjacent-frame differences and only the startup history resets. The full matrix tables and traces are in
`Game-Data/demos/S5/2026-12-26-matrix`; `SSX_FRAMEGEN_TSV`, `SSX_METAL_CAPTURE` (with `MTL_CAPTURE_ENABLED=1`),
`SSX_METAL_HUD` and `SSX_THERMAL_FORCE=900` provide the profiling instrumentation.

## SSX 2012 DLC, title update and level 15

The port plays the DLC, the title update and the level-15 update from **your own** copies of them. Nothing is
downloaded and no game content is shared. All three are in the launcher under **Settings, Game Data** (scroll down
past the disc image and the language). Set the game data up first: the DLC and title-update buttons stay grey until
then. Changes apply the next time the game starts, and nothing needs to be extracted again.

**DLC** (section *Downloadable content*): the Japan range, Mount Eddie, the Presell Pack, and the Eddie and Mac packs.

1. Dump the DLC from your Xbox 360: the content packages (`LIVE`, `CON` or `PIRS` files), as their folder (for
   example `DLC- 4541096D`) or a `.zip` of it.
2. Click **Install folder…** or **Install .zip…** and pick it. One folder or zip can hold several packages; a title
   update inside it is installed as a title update.
3. Each package is checked (its STFS hash tree) and copied to the `DLC` folder in the launcher's data folder
   (`%LOCALAPPDATA%\Project Avalanche\DLC` on Windows, `~/.local/share/project-avalanche/DLC` on Linux). Your
   originals are never changed. A damaged package is not installed, and a package whose data does not decode is
   listed but not loaded.

**On tvOS** there is no launcher. `tvos-bundler stage` installs `Game-Data/dlc.zip` into the app's `GameData/DLC`
when that file exists; pass `--dlc <file|folder>` for another dump, or `--no-dlc` to leave it out. The app mounts it at
startup, and `SSX_DLC=off` skips it for an A/B run. The DLC lives inside the app bundle (read-only, never purged); a
changed zip is picked up by the next `stage`. The Mount Eddie and Presell Pack dump is about 467 MB extracted.

Each installed package has a switch to turn it off and a **Remove** button (it goes to the system trash). The DLC's
tracks, riders, outfits, boards and texts then show up in the game as on the console. The DLC's Global Events needed
EA's servers and cannot be played.

**Title update** (section *Title update*): versions **3.02** (July 2012) and **1.02** (February 2012). Install it with
**Install package…** (a single file), **Install folder…** or **Install .zip…**. You can install both, but only one
applies: the newest one that is switched on, because each is a complete rebuild, not an add-on. 3.02 brings the
patched menus, scripts and texts, the drop screen's **Freeride** (the run loops through the helicopter pickup), the
3-2-1 GO! heat and a New Zealand track fix. 1.02 changes only code. They go to `DLC/Title Updates` in the same folder.

**Level 15** (section *Level 15 data (tuner pack and profile)*): the level-15 update was not a title update but a
tuner pack that a level-15 profile carries in its save. Click **Install a level-15 save or tuner pack…** and pick the
save (`ssxvprofile`) or the pack. You get 15 rider levels instead of 10, the store's level tables and the changed
drops. The pack is kept as `Tuner/tuner.bin`; a save is also copied over your profile (`Saves/ssxvprofile`) after the
launcher asks you, so back up your own profile first if you want to keep it. **Remove…** deletes only the tuner
file, not the profile.

## Updates

The launcher checks the project's [latest release](https://github.com/MnkyArts/ProjectAvalanche/releases/latest) when
it starts; a newer version is shown under **Extras, Updates** (the running version is in the footer and on
**Extras, About**). It downloads the release's archive, checks it against the SHA-256 GitHub publishes, unpacks it
beside the launcher and restarts. Your settings, saves and game data stay where they are; only the launcher, the
game, the server and the `fonts` folder's files are replaced. `--no-update-check` (or `SSX_NO_UPDATE_CHECK=1`) turns
the check off. Installed through RecompLauncher, the launcher only says that a newer version is out: RecompLauncher
installs it.

**After an update from an older version.** Game data set up by v0.2.0 or earlier has no content index, which joining a
server needs: the launcher says so and **Settings, Game Data, Repair game data** reads your disc image again, keeps
every file that is already right and writes only what is missing or differs. An installation updated by launcher
0.2.0 lacks `avalanche-movie` and the `fonts` folder, and one updated by launcher 0.4.2 or earlier lacks the mod tools
(`ssx-assets`, `ssx-script-check`, `ssx-map-check`, `ssx-shader-check` and `THIRD_PARTY_NOTICES-tools.txt`, new in
0.4.3; the older updater skips files it does not know): **Extras, Updates, Repair the installation** downloads this
version's release again and puts them back the same verified way. Later updates replace them with the rest.

The downloads above always take the latest release: the Windows `.zip` for a manual install, the Linux
`.tar.gz`; the launcher uses its own `ProjectAvalanche-windows-x64.tar.gz` /
`ProjectAvalanche-linux-x64.tar.gz` assets.

## Online play and dedicated servers

Online drops run on dedicated servers. Join one from the game's Internet tab (the public server list), from the LAN
tab, or by its address. Players and servers need the same version, because the network protocol changes between
releases.

**On your computer:** the launcher's **HOST** page sets up a server folder (the rules it needs come from your own game
data, about 21 MB), starts the dedicated server as its own program, shows its output, joins it with the game and stops
it with the launcher. It is on the game's Internet tab (the project's master server) unless you switch off **Listed on
the public server list**; friends on your network find it in the LAN tab, and anyone can join by your address.

**On a server machine:** the dedicated server (`ProjectAvalanche-server-windows-x64` / `ProjectAvalanche-server-linux-x64`,
or `cargo build --release -p avalanche-server`) runs headless: no GPU, sound or display.

1. `avalanche-server setup /path/to/your/ssx.iso --out data` takes the rules from your own disc image (21 MB of it).
2. Copy `server.toml.example` to `server.toml`, edit it, and run `avalanche-server check`.
3. Start `avalanche-server`. It listens on port 27450 (UDP for the game, TCP for the join) and 27451 (UDP, the query);
   `bind = "::"` listens on IPv6 and IPv4; `[port_mapping] enabled = true` maps the ports on your router (off by
   default). It is listed on the public server list unless `[discovery] public = false` (then it sends the master
   server no heartbeat; every server follows the master's resource blocklist). It makes its keys in `data/` at the first start and logs to `data/logs/server.log`.

A systemd unit, a Windows service note and a Docker example are in `Engine/assets/server/deploy/` (the systemd unit
and the Windows note are in the server downloads too).

**A master server** (the list of public servers; built from the source, not in the downloads): on
[Coolify](https://coolify.io), create a resource from this repository, keep the build pack **Docker Compose** (or
choose **Dockerfile**), set the domain, and press Deploy. `docker-compose.yaml` and `Dockerfile` at the root are
configured for Coolify's proxy, which holds the certificate. On a plain host, `Engine/assets/master/deploy/` has a
systemd unit, a certbot hook and a Compose file for direct TLS.

## Mods

Custom maps, resources and gamemodes are packages with a `resource.toml`, scripted in Luau. You can install mods for
yourself, and a server can run them for its players. The wiki covers
[installing mods](https://github.com/MnkyArts/ProjectAvalanche/wiki/Installing-Mods),
[making a mod](https://github.com/MnkyArts/ProjectAvalanche/wiki/Making-a-Mod),
[a map](https://github.com/MnkyArts/ProjectAvalanche/wiki/Making-a-Map) and
[a gamemode](https://github.com/MnkyArts/ProjectAvalanche/wiki/Making-a-Gamemode), and
[resources on a server](https://github.com/MnkyArts/ProjectAvalanche/wiki/Server-Resources).

## Discord Rich Presence

While the game runs and the Discord app is open on the same computer, your Discord profile shows what you are doing
in Project Avalanche: the menus, the mode and event, the drop and its mountain (or the map), a timer and your
result, with buttons to get the game and to join its Discord server. The game talks only to the Discord app on your
computer and sends nothing else: not your name, your save, your rider or the server you play on. It is on by
default; **Settings, Discord** turns it off (the game then does not connect to Discord at all). A change applies the
next time the game starts.

## Controls

An Xbox-style gamepad with the game's own layout is recommended: the game was made for a pad. The keyboard
works too; the launcher lists the keys under **Settings, Controls**:

| | Keys |
|---|---|
| In the menus | Enter = START, Space = A, Backspace = B, X, Y, arrow keys = D-pad, Q / E = LB / RB, W A S D = left stick (the globe), F1 skips a movie |
| On the mountain | arrow keys or W A S D = left stick (steer, tuck, brake), Numpad 8 / 4 / 6 / 2 = right stick, Numpad 5 = right stick click (classic controls: oxygen), Space = A (jump), I / J / L / K = Y / X / B / A, Shift = RT, Ctrl = LT, E = RB (standard controls: wingsuit and oxygen), Backspace = LB (rewind), Esc = START (pause) |

## SSX 2012 on PC: questions

### Can I play SSX 2012 on PC?

Yes. SSX (2012) came out only on Xbox 360 and PlayStation 3, and EA never released a PC or Steam version. Project
Avalanche runs it natively on Windows and Linux. You need an ISO image of your own retail Xbox 360 disc; the
launcher sets the game data up from it.

### Should I use Xenia or RPCS3 instead?

An emulator such as Xenia (Xbox 360) or RPCS3 (PlayStation 3) runs the console version inside an emulated console.
Project Avalanche runs SSX (2012) as a native Windows or Linux program, with online play on dedicated servers and
mods. It reads an Xbox 360 disc image; the PlayStation 3 version is not used.

### Is there an SSX 2012 decomp or recomp?

Project Avalanche is neither. It contains no decompiled EA code and no PowerPC code translated from the Xbox 360
executable. If you were looking for a decomp or a recomp to play the game natively on PC, this gives you that result
without shipping EA's code. The table in [SSX 2012 decomp, recomp or emulator?](#ssx-2012-decomp-recomp-or-emulator)
shows the difference.

### Is this related to the SSX Tricky or SSX 3 decomps?

No. The decompilation and recompilation projects for the earlier SSX games on PlayStation 2 are separate efforts.
Project Avalanche covers SSX (2012) only.

### Which systems does it run on?

Windows x64 and Linux x86-64, plus a headless dedicated server for both. The Apple TV (tvOS) and native macOS builds
are made from source on a Mac (see [Play SSX 2012 on macOS](#play-ssx-2012-on-macos) and
[Play SSX 2012 on tvOS](#play-ssx-2012-on-tvos)).

### Is Project Avalanche affiliated with EA?

No. It is an independent community project, not affiliated with, endorsed or sponsored by Electronic Arts.

## Build from source

You need Rust (stable, 1.97.1 or newer, from [rustup](https://rustup.rs)), a C++ compiler (Luau, the scripts' engine,
is built from source) and [NASM](https://nasm.us) 2.14 or newer on the `PATH` (the mod movies' AV1 decoder assembles
its x86-64 kernels with it). On Linux, Bevy also needs a few system libraries; on Debian or Ubuntu (`build-essential`
brings the C++ compiler):

```sh
sudo apt-get install build-essential pkg-config libasound2-dev libudev-dev libwayland-dev libxkbcommon-dev \
  libgtk-3-dev nasm
```

On Windows: `winget install NASM.NASM` (or `choco install nasm`), then add `C:\Program Files\NASM` to the `PATH`.

Then, in `Engine/`:

```sh
cargo build --release -p avalanche-game -p avalanche-launcher -p ssx-movie   # the game, the launcher, the movie decoder
cargo build --release -p asset-viewer                           # optional: the asset viewer
cargo build --release -p avalanche-server                       # optional: the dedicated server (headless)
target/release/project-avalanche                                # the launcher: set up the game data, then Play
```

The launcher expects `avalanche-game` (and `asset-viewer`) next to it in `target/release/`, and the game its movie
decoder `avalanche-movie` (without it a mod's movie is refused with that reason). On Linux it keeps
its data in `~/.local/share/project-avalanche` (`$XDG_DATA_HOME/project-avalanche`; `PROJECT_AVALANCHE_HOME`
overrides it). Once the data is set up, the game also starts on its own:
`target/release/avalanche-game --big-root <data folder>/GameData/big` (`--help` lists the options).

**Mod movies on macOS.** Keep `avalanche-movie` beside the game. The helper uses VideoToolbox for hardware AV1
decoding when available. It uses rav1d for monochrome, full-range or odd-sized clips and when hardware decoding
cannot start. Both paths run in the same sandbox. The helper opens its hardware session before the sandbox is
sealed and passes video data to it only afterwards. If macOS rejects the sandbox policy, playback stops. The
parent checks the helper's memory footprint every 100 ms and stops it above 768 MiB. This check allows brief
spikes between samples. The original disc movies use a separate playback path.

The checks the CI runs (a snapshot also builds the Windows and the Linux download, and a `v*` tag releases
both):

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p ssx-movie --all-targets --features sandbox-probe -- -D warnings
cargo test --workspace
cargo test -p ssx-movie --features sandbox-probe --test sandbox   # the movie decoder's sandbox (Linux x64, Windows, macOS)
```

## Open questions in the code

Comments marked `TODO(guess)` mark behaviour that is approximated rather than decoded from the original game;
each names the game-code address or the open question that would settle it. Contributions that decode one are
welcome. Comments marked `PORT(choice)` record the port's own decisions where the original has nothing to decode
(the PC's input and windows, the launcher, mods and online play), each with what the console had instead.

## Contributing

Bug reports, accuracy reports and decoded guesses are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md), the
[Code of Conduct](CODE_OF_CONDUCT.md) and the [security policy](SECURITY.md). Questions and help with the setup:
the [Discord server](https://discord.com/invite/XrFGQEfwdJ).

## Repository layout

The Rust workspace is in `Engine/`:

| Path | |
|---|---|
| `apps/game` | the game, `avalanche-game`: movies, front end, levels, HUD and audio in one window |
| `apps/launcher` | the launcher, `project-avalanche`: the game data setup from your disc image, the options, Play |
| `apps/asset-viewer` | the asset viewer, `asset-viewer`: a track's terrain and objects with a fly camera, test rides (a development tool) |
| `apps/avalanche-server` | the dedicated multiplayer server, `avalanche-server`: headless, the join over HTTP, the game over UDP, `setup` of the rules from your own disc image, `check`, IPv6, port mapping (opt-in) |
| `apps/avalanche-master` | the master server, `avalanche-master`: the list of public servers (authenticated heartbeats, a reachability check, expiry, blocklists); the project runs it at `https://masterlist.liamrbsn.com`, the one master every program uses (no setting names another) |
| `apps/avalanche-publish` | the publisher of the launcher's updates, `avalanche-publish`: from the finished packages to a build's files, patches and lists, checked against everything published before; it writes what a person signs and takes the signatures (`ci/`: the steps of the publishing workflows). A tool, in no download |
| `crates/ssx-core` | the foundations every other crate shares: the world's conventions and units, common identifiers, how text from outside the program is shown (no Bevy) |
| `crates/ssx-files` | the files the programs write, replaced whole or not at all across a crash or a power cut: a partial file synced, renamed over the old one, the folder synced |
| `crates/ssx-formats` | parsers for the disc's file formats |
| `crates/ssx-assets` | the game data: extraction from the disc image and conversion |
| `crates/ssx-physics` | the collision world and the rider's physics |
| `crates/ssx-rules` | the game's rules data for the simulation and the dedicated server: the tracks' vault records, placements, locators and trigger volumes, the riders' tuning, the events and the trick table |
| `crates/ssx-lua` | a Lua 5.1 implementation for the game's scripts |
| `crates/ssx-ui` | the Scaleform player: the menus and the HUD |
| `crates/ssx-bevy` | the game on Bevy: rendering, audio, the game shell |
| `crates/ssx-content` | the content system for mods: content ids, the layered registry, package manifests (`resource.toml`), record patches, the packages' checks |
| `crates/ssx-movie` | the mods' movies: AV1 pictures through rav1d or macOS VideoToolbox in the sandboxed `avalanche-movie` helper, Vorbis sound through symphonia, read by `ssx-content`'s WebM reader |
| `crates/ssx-gameplay` | the multiplayer rules the server applies: instances and their rounds, the chat's and the poses' checks |
| `crates/ssx-script` | the mods' Luau scripts: the sandboxed runtime on `mlua` (Luau), the budgets, the API, the client host the game runs |
| `crates/ssx-net-proto` | the multiplayer wire: the pose sample, the join's sealed request and answer, the keys, the names |
| `crates/ssx-net` | the multiplayer network layer on lightyear: the protocol, the server's sessions and guards, the client |
| `crates/ssx-net-join` | the client's join: the player's identity key, the servers' keys trusted on first use, the join over HTTP |
| `crates/ssx-net-ops` | the dedicated server's operation: the ban store and the operator's mutes (`bans.toml`), the access control list (`acl.toml`) with its groups and resources' permission requests, the console's command grammar; every file read strictly and written whole |
| `crates/ssx-net-lan` | the machine's network interfaces for LAN discovery (broadcast addresses, on-link checks) |
| `crates/ssx-net-portmap` | the dedicated server's port mapping on the router: UPnP IGD, PCP and NAT-PMP (opt-in), every answer bounded and checked |
| `crates/ssx-modindex` | the project's mod index (format 1): the strict reader of the signed `index.json` the website publishes, every limit and JSON path as the website's own reader has them, and its Ed25519 signature check; bytes in, values out |
| `crates/ssx-update` | the launcher's next updater, not in use yet: signed lists of every build read strictly and judged, what has to be downloaded, and the change of the install folder behind a journal, so that a cut at any moment leaves the old version or the new one |
| `crates/ssx-install` | the install folder: which folders the program and the unpacked game data may go into, with the reason for every no, what a folder already holds, and how it is made ready for a build (`avalanche-setup`: the same for Setup) |
| `tools/installer` | Setup for Windows: the Inno Setup scripts, their texts in English and German, the program that makes Setup out of finished files and the one that tries it |
| `crates/ssx-winres` | the Windows programs' version data (product, description, version and build number), for the build scripts |
| `crates/ssx-discord` | Discord Rich Presence: the Discord app's local connection (a Unix socket or a Windows named pipe), the activity the game shows, a thread of its own within Discord's rate limit; every reply read as hostile input; off unless the launcher's switch is on |
| `vendor/` | eight third-party crates (lightyear's, bevy_replicon) as published, with the fixes their files mark "Project Avalanche patch" (`vendor/PATCHES.md`); the workspace uses them through `[patch.crates-io]` |

## AI Disclaimer

AI tools were used to assist with parts of the development and documentation of this project.

- Findings are verified against the retail disc wherever possible, including whole-disc verification for every parser, cross-checks against the game's code, and comparisons with reference decoders. However, errors may still exist. Treat the code and documentation as works in progress. Assumptions that have not yet been fully decoded are marked with `TODO(guess)` in the code.
- All analysis was performed using the maintainer's own copy of the game. No original game data, assets, or proprietary code are included in this repository or its builds.

### A Final Note

The use of AI in this project is intentional, and we have no plans to apologize for it or justify our choice of development tools.

If AI involvement is a dealbreaker for you, that's perfectly fine. There are other projects to explore, and you're always welcome to create your own alternative.

We welcome constructive feedback, bug reports, and technical discussions. Personal opinions about which tools developers should or shouldn't use, however, are not a project concern.

Nobody is required to use this port, and nobody needs anyone else's approval to build it. :)

## Credits

Built on the work of others. Their code was read as a lead or used as a reference to check against; every claim
was re-checked on the retail disc and the port's code is our own.

SSX community:

- [SSX-Library](https://github.com/GlitcherOG/SSX-Library) and
  [SSX Collection Multitool](https://github.com/GlitcherOG/SSX-Collection-Multitool) (GlitcherOG and
  contributors): the community's research into the SSX (2012) formats on the PS3 disc: the BIG archives, the
  GEOM models, the attribute vaults, the skinned models' scene files (CRSF).
- [bigfile](https://github.com/SSXModding/bigfile) and [SSXTools](https://github.com/SSXModding/SSXTools)
  ([SSXModding](https://github.com/SSXModding)): EA BIG archives and RefPack compression.
- The SSX wiki at [ssx.computernewb.com](https://ssx.computernewb.com/wiki/Formats/Common:BIG): the BIG
  format.

Xbox 360:

- [Xenia](https://github.com/xenia-canary/xenia-canary) (xenia-canary): the GPU's texture tiling and formats,
  XPR, LZX, XEX loading, the XMA packet headers, the kernel import tables, and the PowerPC / VMX128 opcode
  tables our disassembler uses.
- [Velocity](https://github.com/hetelek/Velocity) (hetelek): STFS and XEX notes.
- [extract-xiso](https://github.com/XboxDev/extract-xiso) (XboxDev): the lead for our XDVDFS disc reader, and
  its cross-check.
- [XeXtractor](https://github.com/XboxChef/XeXtractor) (XboxChef): the XEX2 structures, the base file's
  decryption and decompression.

Audio and video:

- vgmstream: the EA audio containers (SNR / SNS, ABK / AST, SBR / SBS, the Pathfinder MPF / MUS), EALayer3
  and the EA movies' audio; through it, Zench's ealayer3.
- FFmpeg: the EA movie container, the VP6 decoder and its codec tables, the WMA Pro / XMA decoder (read for
  the algorithm); and the reference our movie and MP3 decoding was checked against.
- mpg123, minimp3 and nanomp3 (a minimp3 port): reference decoders for our MPEG audio decoding.
- symphonia (`symphonia-bundle-mp3`): its tables were the lead when transcribing the MP3 layer III tables.

Flash and Scaleform:

- The SWF 10 file format specification (Adobe): the tags, the shapes and the AVM1 actions.
- Ruffle: its AVM1 implementation as reading material; Ruffle's and the JPEXS Free Flash Decompiler's tag
  lists for Scaleform's own tags.

Other references:

- Lua 5.1 (Lua.org, PUC-Rio): the reference manual and the sources our Lua implementation follows; the
  `lua5.1` interpreter produced reference outputs for the tests.
- Microsoft's DDS documentation (`DDS_HEADER`, `DDS_PIXELFORMAT`).
- libmspack: the LZX conventions our LZX decoder was compared with; the `lzxd` crate: the cross-check of our
  LZX decoder.

Reverse engineering:

- Ghidra (NSA) for the analysis of the game's executable, served to our tools by
  [GhidraMCP](https://github.com/bethington/ghidra-mcp).
- [ImHex](https://github.com/WerWolv/ImHex) (WerWolv) and [Kaitai Struct](https://github.com/kaitai-io/kaitai_struct):
  hex and structure work.
- [skate-3-rust-engine](https://github.com/SK8-ENGINE/skate-3-rust-engine) (SK8-ENGINE): ideas from a
  comparable Rust / Bevy port of an EA Xbox 360 game; the Skate 3 tools it carries were leads for the
  animation and collision formats: the ABIN animation importer from
  [skate-3-trick-toolkit](https://github.com/chasmlol/skate-3-trick-toolkit) (chasmlol) and the collision mesh
  reader of the Skate 3 Custom Engine Layer contributors.

The engine:

- [Bevy](https://bevy.org), egui / eframe (the launcher), and the other Rust crates listed in
  `Engine/Cargo.lock`.
- The launcher's font is Saira Condensed, under the SIL Open Font License
  (`Engine/apps/launcher/assets/fonts/OFL.txt`).
- The fallback fonts the game and the launcher draw other scripts with are the Noto fonts (Noto Sans, Arabic,
  Hebrew, Devanagari, Thai and Noto Sans CJK JP), under the SIL Open Font License (`Engine/assets/fonts/OFL.txt`,
  their sources in `Engine/assets/fonts/fonts.toml`).

## License

The port's own code is under the [MIT License](LICENSE). That covers our code only: SSX (2012) and everything on
its disc belong to Electronic Arts and are not part of this repository or its builds; the launcher's font (Saira
Condensed) is under the SIL Open Font License (`Engine/apps/launcher/assets/fonts/OFL.txt`), and so are the Noto
fallback fonts (`Engine/assets/fonts/OFL.txt`); the Rust crates we build on keep their own licenses.

Unofficial project, not affiliated with Electronic Arts. SSX is a trademark of Electronic Arts.
