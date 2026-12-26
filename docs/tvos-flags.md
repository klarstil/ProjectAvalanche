# tvOS Metal texture & frame-pacing flags

Reference for the environment switches and CLI flag added by the tvOS Metal
texture optimization work (`docs/tvos-porting.md` §7). Most are opt-in diagnostics
or A/B switches; unset, the game behaves exactly as before.

Set them for a simulator run with `tvos-bundler sim --env SSX_...=...`, for the macOS app with
`macos-bundler run --env SSX_...=...`, for the game directly as environment variables, or via `launch.json`. The
tvOS app also reads `SSX_DLC` / `SSX_TU` / `SSX_DEV_DATA` (see `Engine/platform/tvos/README.md`); the macOS app reads
`SSX_DLC` / `SSX_TU` / `SSX_DEV_DATA` too (see `Engine/platform/macos/README.md`).

---

## Game switches (`SSX_*`)

| Flag | Values | Default | Effect |
|---|---|---|---|
| `SSX_PRESENT_MIN_MS` | positive number (ms), e.g. `16.67` | unset (off) | Bridges to `WGPU_METAL_MIN_FRAME_DURATION_MS`; paces presentation with `presentDrawable:afterMinimumDuration:` (patched `wgpu-hal` T52). |
| `SSX_GPU_OPTIMIZED_CONTENTS` | `0`, `false`, `off`, `no` (case-insensitive) | unset (allow) | Bridges to `WGPU_METAL_ALLOW_GPU_OPTIMIZED_CONTENTS=0`; Metal sets `allowGPUOptimizedContents = false` on textures (patched `wgpu-hal` T53). |
| `SSX_OPTIMIZE_GPU_TEXTURES` | `0`, `false`, `off`, `no` (case-insensitive) | unset (on) | Registers the render-world system (`MetalOptimizePlugin`) that encodes a one-shot `MTLBlitCommandEncoder.optimizeContentsForGPUAccess:` for each newly prepared `GpuImage` (patched `wgpu-hal` T54). |
| `SSX_EDR` | `0`, `off`, `false` (case-insensitive) disables; anything else enables | on (tvOS) | tvOS HDR/EDR output: `Rgba16Float` swapchain with the extended-linear Display P3 color space (falling back to extended-linear sRGB), the EDR display mapper (`edr.wesl`) and the isolated linear UI texture. `0` forces the SDR/8-bit path. |
| `SSX_EDR_PAPER_WHITE` | positive number (default `1.15`) | `1.15` | The SDR white level of the EDR display mapper (SDR content sits at `paper_white` linear; highlights use headroom above it). |
| `SSX_EDR_KNEE` | `0.05`–`0.95` (default `0.80`) | `0.80` | Where the EDR highlight shoulder starts. |
| `SSX_HDR_UI` | `0`, `off`, `false` disables; anything else enables | on (when EDR is on) | Isolated linear-premultiplied `Rgba16Float` UI texture composited over the linear scene; `0` keeps the legacy `Rgba8Unorm` UI path. |
| `SSX_UPSCALE` | `off`, `fsr`, `metalfx`, `metalfx-fg` | `metalfx` on tvOS (resolves to `off` without MetalFX temporal support); `off` elsewhere | MetalFX mode. The renderer never upscales above 1080p (the TV upscales 1080p to 4K): `metalfx` renders native 1080p frames directly and runs the temporal scaler only for the governor's 900p fallback to 1080p; `metalfx-fg` interpolates at the current render resolution (1080p native, or 900p upscaled to 1080p under the governor); `fsr` only upscales a 900p fallback to 1080p. |
| `SSX_FRAMEGEN` | `0`, `off`, `false`; `1`, `on`, `true`; `auto` (default) | `auto` | MetalFX frame-generation switch: `auto` enables frame interpolation when `SSX_UPSCALE=metalfx-fg` is requested and the interpolator is supported; `0` turns interpolation off (`metalfx-fg` resolves to `metalfx`), `1` forces the supported path. Also disabled on a fixed clock (`--record`/benchmark/screenshots). |
| `SSX_FRAMEGEN_RENDER_HEIGHT` | lines `540`–`2160` (default `1080`) | `1080` | Legacy internal render-height hint; the tvOS renderer is capped at 1080p (desktop builds may still use lower values). |
| `SSX_SNOW_TRACKS` | `off`, `heightfield` | unset (tile system) | `off` disables snow tracks; `heightfield` selects the 2048² `Rg16Float` toroidal `[depth, berm]` heightfield (256 m cell, 0.125 m texel, 40 m rider falloff, 2-sample 1-step POM + screen-derivative normals) stamped from `CasterContact` (including landing impulse and tangent slip) instead of the tile/lookup system. Logs the mode, center material publishes, and periodic stamp/upload/carve/contact timing. |
| `SSX_THERMAL` | `off`, `log`, `govern` (default) | `govern` | Dynamic pacing governor: `govern` sheds particle emission first, then (only when the MetalFX temporal scaler is available) drops the render from 1080p to 900p when the smoothed frame time exceeds 18 ms (jumping straight to 900p above 24 ms), GPU time exceeds 22 ms, at least 3 of the last 120 frames missed a present interval (raw frame > 20 ms, so repeated 33 ms frames count even when the smoothed time stays low), or the thermal state is `Serious`/`Critical`. A 3 s warmup after each level load ignores the load hitch and single outliers; recovery requires 3 s cool (frame < 16.8 ms, GPU < 18 ms). `log` only logs transitions, `off` disables. Never renders above 1080p or below 900p. |
| `SSX_THERMAL_FORCE` | `900`, `1`, `true` | unset (off) | Forces the 900p fallback while the MetalFX scaler is available (for the matrix's 900→1080 runs); ignores cool recovery. |
| `SSX_FRAMEGEN_TSV` | path (relative to the app's Caches folder or absolute) | unset (off) | Profiling story: writes a per-frame TSV (presented source, heavy tick, drawable and render sizes, present interval, drawable acquire wait, encode/present CPU ms, wgpu whole-frame GPU ms, raw MetalFX GPU ms, reset reason, per-stage MetalFX GPU ms) and switches the raw MetalFX command buffers to one labeled command buffer per stage. |
| `SSX_FRAMEGEN_PROFILE` | set to any value | unset (off) | Splits the raw MetalFX command buffers into labeled per-stage command buffers with completion handlers (same as `SSX_FRAMEGEN_TSV` without the TSV file). |
| `SSX_METAL_CAPTURE` | `.gputrace` path (absolute, e.g. inside the app's Caches folder) | unset (off) | Starts an `MTLCaptureManager` GPU trace at `SSX_METAL_CAPTURE_FRAME` (default 120) for `SSX_METAL_CAPTURE_FRAMES` (default 10) MetalFX frames. The app must also run with `MTL_CAPTURE_ENABLED=1` or Metal reports `Capture layer is not inserted`. |
| `SSX_METAL_CAPTURE_FRAME`, `SSX_METAL_CAPTURE_FRAMES` | non-negative integers | `120`, `10` | Capture start frame and frame count for `SSX_METAL_CAPTURE`. |
| `SSX_METAL_HUD` | `1`, `on`, `true`, `yes` | unset (off) | Read by `tvos-bundler xcode`/`build-device` when rendering `Info.plist`: sets `MetalHudEnabled` to true for the Metal Performance HUD (the app can also set `MTL_HUD_ENABLED=1`, `MTL_HUD_LOG_ENABLED=1`, `MTL_HUD_ENCODER_TIMING_ENABLED=1` in its environment). |
| `SSX_ODR` | `off`, `0`, `false` (case-sensitive) | unset (auto) | Skips passing `--odr-index` to the game on tvOS, so a staged `GameData/Odr/index.tsv` is not requested. |
| `SSX_DEV_DATA` | a URL (`http://host:port`), or `off`, `0`, `false` (case-sensitive) | unset (the bundle's `devdata.json` when present) | Dev loop: the app mirrors `Stage/GameData` from the Mac's `tvos-bundler dev-data` server into `Library/Caches/ProjectAvalanche/DevData` and uses it as its data root; `off` ignores the server and `devdata.json` and uses the bundle's `GameData`. |
| `SSX_GAME_CENTER` | `off`, `0`, `false` (case-sensitive) | unset (on when the app carries the Game Center entitlement) | Skips `GKLocalPlayer` authentication and achievement reporting in the app shell (`src/main.m`). |
| `SSX_ICLOUD` | `off`, `0`, `false` (case-sensitive) | unset (on when the app carries the iCloud key-value entitlement) | Skips the `NSUbiquitousKeyValueStore` merge/push; the local `NSUserDefaults` save mirror stays on. |
| `SSX_MEMORY_LOG` | positive number (seconds), or `1`/`on`/`true`/`yes` (10 s) | unset (off) | Logs the `task_vm_info` footprint breakdown (dirty internal + compressed, clean external, graphics ledger, limit headroom) on that interval. |
| `SSX_MEMORY_WATERMARK_MB` | positive MiB, e.g. `128` | `128` | Headroom (`limit_bytes_remaining`) that triggers the proactive reclaim/tighten path once per crossing (re-arms after recovery). |
| `SSX_GPU_WATERMARK_MB` | positive MiB, e.g. `1200` | `1200` | Graphics ledger footprint (`ledger_tag_graphics_footprint`) that triggers the same proactive reclaim. |
| `SSX_TEST_WATERMARK` | `1`, `on`, `true`, `yes` | unset (off) | Forces the proactive watermark reclaim once (for the Simulator, where `limit_bytes_remaining` reports no limit). |

### EDR, MetalFX frame generation, thermal and pacing (tvOS)

- **Display pacing.** On tvOS `bevy_framepace` is no longer built in and `SSX_FPS_CAP` is gone: the app ticks at
  60 Hz and `PresentMode::Fifo` is the sole pacer (`Display`'s `SSX_PRESENT_MODE` override still works). `FramePace`
  drops its winit wait while the window's present mode waits for refresh, and logs `the tvOS display paces the
  presents (FIFO); the frame cap's wait is dropped` if a cap was set. `SSX_PRESENT_MIN_MS` remains the opt-in
  `presentDrawable:afterMinimumDuration:` cadence (`T52`).
- **EDR/HDR.** With `SSX_EDR` on (the default on tvOS), `bevy_render` chooses an `Rgba16Float` surface with the
  extended-linear Display P3 color space (or extended-linear sRGB when P3 is unavailable); `wgpu-hal` T56 maps
  `ExtendedDisplayP3` to `kCGColorSpaceExtendedLinearDisplayP3` and sets `CALayer.preferredDynamicRange`; `winit` T59
  sets the tvOS view's `contentScaleFactor` to 1 so the window physical size and Metal drawable are 1920×1080 (the TV
  performs the 4K upscale); the main-thread shell (`Engine/platform/tvos/src/hdr.m`) asks `AVDisplayManager` for a
  1920×1080 HEVC PQ BT.2020 60 Hz display criterion (a hint) and polls
  `UIScreen.currentEDRHeadroom`/`isDisplayModeSwitchInProgress` into lock-free atomics. The 3-D post
  chain renders the code-space SSX look unchanged and adds the EDR shoulder from the pre-Hable scene
  (`render/post/edr.wesl`); the isolated linear UI texture (`SSX_HDR_UI`) and the 2-D `edr_encode` pass composite in
  linear Display P3. `SSX_EDR=0` forces the SDR 8-bit path.
- **GPU timing (T55).** Metal has no `TIMESTAMP_QUERY_INSIDE_ENCODERS`, so `wgpu-hal` T55 reads
  `MTLCommandBuffer.GPUStartTime`/`GPUEndTime` in a completion handler. The perf table's `gpu_frame`/`gpu_p95` and the
  overlay's `Detailed` GPU number are whole-frame completion times (`views`/`cull`/`shadow`/`main`/`post` stay 0), and
  the benchmark report says "measured (whole-frame completion)". `WGPU_METAL_GPU_TIMING=0` turns the handlers off.
- **Upscaling / frame generation.** The renderer caps output at 1080p and lets the TV upscale to 4K; the HDR display
  criterion therefore requests 1920x1080 HEVC PQ/BT.2020 at 60 Hz. `SSX_UPSCALE=metalfx-fg` enables frame
  interpolation at the current render resolution: at native 1080p the interpolator runs without a temporal scaler,
  while a 900p governor fallback runs the temporal scaler (900→1080) for real frames and the interpolator
  (depth/motion 900, output 1080) for the interpolated frame; no spatial scaler is used. The interpolator follows
  Apple's sample contract: `requiresPrevColorTexture` is YES with an explicit ping-pong `prevColorTexture` (two real
  slots at output size), jitter is passed in image-space pixels, and history resets only on cuts, the first frame and
  resizes. Heavy and light ticks alternate deterministically (30 Hz render / 60 Hz present, independent of
  `Time<Fixed>`); each heavy encode queues the interpolated then real frame and the 60 Hz present pass consumes one
  frame per tick, so a hitch cannot skip frames or reset history. `SSX_FRAMEGEN=auto` (the default) enables
  interpolation when `metalfx-fg` is requested and the interpolator is supported (`SSX_FRAMEGEN=0` resolves
  `metalfx-fg` to `metalfx`; it also stays off on a fixed clock). The MetalFX bridge is
  `Engine/platform/apple/src/framegen.m` (tvOS 27.2+ / macOS 27.0, runtime `supportsDevice:` check; the startup log names the
  supported scalers). Unsupported platforms, `SSX_EDR=0`, or a failed scaler creation log `framegen: upscale requested
  metalfx -> active off` and run the existing `off` path.
- **Command-buffer labels and profiling.** wgpu labels its scene/present command buffers and encoders; the raw
  MetalFX path labels its command buffers (`ssx_framegen_frame`, `ssx_framegen_temporal`, `ssx_framegen_real`,
  `ssx_framegen_interp`, `ssx_framegen_copy_real`) so the Metal Performance HUD and Instruments attribute cost. The
  finished post composite is copied into a dedicated `ssx_metalfx_scene` `Rgba16Float` target in `post_rest` before
  the UI and present cameras render (they share the window main textures and overwrite them with the presented
  composite/fade); MetalFX encodes that copy rather than the shared window texture.
  `SSX_FRAMEGEN_TSV`/`SSX_FRAMEGEN_PROFILE` split the raw work into per-stage command buffers with completion
  handlers and write the per-frame profiling TSV (`acquire_ms` is the drawable wait measured around `prepare_windows`).
  `SSX_METAL_CAPTURE` captures a GPU trace of consecutive frames.
- **Textures.** tvOS now defaults to the prebaked **ASTC_LDR** cache (`SSX_TEXTURE_FORMAT=bc` is the escape hatch);
  `SSX_TEXTURE_FORMAT=astc|rgba` still overrides.
- **Snow tracks.** The tile/lookup system stays the default. `SSX_SNOW_TRACKS=heightfield` selects the rider-centred
  heightfield A/B path: a 2048² `Rg16Float` `[depth, berm]` map stamped from `CasterContact` (depth, spray, landing
  impulse, tangent slip), uploaded as dirty rectangles, shaded with screen-derivative normals and a 2-sample 1-step POM
  plus untouched-snow early-out inside a 40 m falloff. The shader switches on `SnowTrackParams.height.w`; the periodic
  log reports stamped texels, uploads, carve texels, cell clears, contact state and ms/frame. `SSX_SNOW_TRACKS=off`
  keeps both disabled.
- **Thermals / dynamic resolution.** `Engine/platform/tvos/src/main.m` observes
  `NSProcessInfoThermalStateDidChangeNotification`; the governor defaults to `govern`: after a 3 s warmup grace that
  ignores the level-load hitch and single outliers, particles shed first (0.65 emission), then (only when the MetalFX
  temporal scaler is available) the render drops from 1080p to 900p with MetalFX upscaling back to 1080p (the TV
  upscales to 4K) and 0.5 emission; a steady 60 Hz (frame < 16.8 ms, GPU < 18 ms) restores in reverse after 3 s cool.
  The isolated UI camera stays on the 1080p window target during the 900p fallback, and `render_scale::follow` marks
  each retargeted camera's `Projection` changed so Bevy refreshes its target size in the same frame (otherwise the UI
  camera's target size lagged a frame and its shared main texture paired a 900p color target with a 1080p depth
  target at the step). `perf.tsv` reports `thermal` and `render_h` (the actual height the display path renders at —
  `ActiveRenderHeight`); the detailed overlay shows the thermal state and render height. `SSX_THERMAL_FORCE=900`
  forces the 900p fallback while the MetalFX scaler is available (for the matrix's 900→1080 `metalfx-fg` runs; it
  ignores cool recovery). At native 1080p the `metalfx` mode bypasses the MetalFX path entirely (no scaler, scene
  capture or isolated UI); it only activates for the 900p fallback or frame interpolation, and its update systems run
  after `render_scale::follow` so the retarget and camera handoff happen in the same frame.

### `SSX_PRESENT_MIN_MS`

- **Where:** `apply_metal_env()` in `Engine/crates/ssx-bevy/src/shell/level.rs`, called
  from `render_plugin()` before the renderer initializes.
- **How:** If the value parses as an `f64` and is `> 0`, sets
  `WGPU_METAL_MIN_FRAME_DURATION_MS` to the same string (the ms value). An explicit
  `WGPU_METAL_MIN_FRAME_DURATION_MS` already in the environment wins.
- **What it does:** The vendored `wgpu-hal` Metal `Queue::present` reads the
  variable once and, when set, calls
  `MTLCommandBuffer.presentDrawable:afterMinimumDuration:` (or
  `MTLDrawable.presentAfterMinimumDuration:` on the `present_with_transaction`
  path) with `ms / 1000` seconds, instead of `presentDrawable:` / `present`
  (patch T52). Use it to lock a deterministic cadence: `16.67` ≈ 60 Hz,
  `33.33` ≈ 30 Hz, `41.67` ≈ 24 Hz. It only affects the Metal backend.

### `SSX_GPU_OPTIMIZED_CONTENTS`

- **Where:** same `apply_metal_env()`, plus the vendored `wgpu-hal`
  `metal/device.rs` (`Device::create_texture`).
- **How:** If the value is `0`/`false`/`off`/`no` (trimmed, lower-cased) and
  `WGPU_METAL_ALLOW_GPU_OPTIMIZED_CONTENTS` is not already set, it sets that
  variable to `0`.
- **What it does:** With `allowGPUOptimizedContents = false`, Metal skips
  twiddling / lossless (and lossy) compression of the texture contents — useful
  to A/B whether GPU optimization helps static sampled textures or costs more
  than it saves on textures rewritten from the CPU every frame (movie frames,
  etc.). Any other value (or unset) leaves Metal's default (`true`). Only
  affects textures created after the renderer starts, on the Metal backend.

### `SSX_OPTIMIZE_GPU_TEXTURES`

- **Where:** `Engine/crates/ssx-bevy/src/render/optimize.rs` (`MetalOptimizePlugin`),
  added in `Engine/crates/ssx-bevy/src/shell/game_mode/mod.rs`.
- **What it does:** Unless set to `0`/`false`/`off`/`no`, a render-world system in
  `RenderSystems::PrepareAssets` (after `prepare_assets::<GpuImage>`) tracks
  newly prepared `GpuImage`s and, for each, reaches the `MTLTexture` via
  `wgpu::Texture::as_hal::<hal::api::Metal>()` and encodes
  `optimize_contents_for_gpu_access` (the vendored `wgpu-hal` T54 method) on its
  own `CommandEncoder`, then submits it to the render queue — off the render
  graph's encoder.
- **Caveat:** Bevy uploads textures into `.private` Metal textures, which Metal
  already optimizes implicitly, so the switch remains for A/B measurements.
  Off Apple targets it is a no-op.

### `SSX_ODR` and `--odr-index`

- **Where:** `Engine/apps/game/src/tvos.rs` (`env_off("SSX_ODR")`), the
  `--odr-index <FILE>` clap arg in `Engine/apps/game/src/lib.rs`, and
  `GameContent::mount_odr` in `Engine/crates/ssx-assets/src/content/store.rs`.
- **What it does:** The tvOS entry point adds `--odr-index
  <bundle>/GameData/Odr/index.tsv` when the bundler staged one; game setup calls
  `GameContent::mount_odr(index)`, which requests each pack's tags on tvOS via
  `NSBundleResourceRequest` (in `ssx-content::odr`) and mounts its content at
  `Layer::Base`. On non-tvOS builds the pack directory is read directly as a dev
  fallback. `SSX_ODR=off` (or `0`/`false`) suppresses the automatic
  `--odr-index` argument.
- **`OdrIndex` format** (`Engine/crates/ssx-content/src/odr.rs`): one pack per
  line, tab-separated `name<TAB>tag,tag<TAB>dir<TAB>priority`; blank lines and
  lines starting with `#` are ignored. `dir` is relative to the index's folder.
- **Bundler staging:** `tvos-bundler stage` copies an optional `data/odr/` tree
  (the index plus pack folders) to `GameData/Odr/` beside `big`/`disc`. Without
  a `data/odr/` tree, ODR stays off.

### `SSX_DEV_DATA` and `devdata.json`

- **Where:** `Engine/apps/game/src/devdata.rs` (`configured_url`), `Engine/apps/game/src/tvos.rs`
  (`data_root`), and the server in `Engine/apps/tvos-bundler/src/devdata.rs` (`tvos-bundler dev-data`).
- **What it does:** When set to a URL (`http://host:port`), the app syncs the server's manifest into
  `Library/Caches/ProjectAvalanche/DevData` before building its arguments and passes that mirror as
  `--big-root` (with its `DLC`, `Odr/index.tsv` and derived `Cache/Textures`). Only files whose size or
  BLAKE3 differs are downloaded; `.sync.tsv` there records the last manifest and stale files are removed.
  Unset, the bundle's `devdata.json` (written by `tvos-bundler dev` or `xcode --dev-data`) supplies the URL;
  `off`/`0`/`false` ignores both and uses the bundle's `GameData`. A failed sync falls back to the bundle when
  it carries `GameData/big`, otherwise the app logs the error (a dev build has no bundled data). The
  local-network permission is the `NSLocalNetworkUsageDescription` entry in `Info.plist.tmpl`.
- **Server:** `tvos-bundler dev-data [--stage DIR] [--port 8000]` serves `GET /manifest`
  (`ssx_content::devdata::DevManifest`: `# pj-devdata 1 <generation>` then `path\tsize\tblake3`) and
  `GET /file/<percent-encoded path>`. The used files are under `Stage/GameData/`; an unused local-network
  connection cannot reach anything else.

### `SSX_GAME_CENTER` and `SSX_ICLOUD`

- **Where:** `Engine/platform/tvos/src/main.m` (`AvalancheGameCenterEnabled`) and
  `Engine/apps/game/src/tvos.rs` (`icloud_enabled`).
- **What they do:** `SSX_GAME_CENTER` set to `off`/`0`/`false` skips `GKLocalPlayer` authentication and
  `GKAchievement` reporting; `SSX_ICLOUD` set the same way skips the `NSUbiquitousKeyValueStore` reads, merges
  and pushes (the `NSUserDefaults` save mirror stays on). Both features are gated first on the bundler-written
  Info.plist flags (`AvalancheGameCenterEnabled`, `AvalancheICloudEnabled`), which match the entitlements the
  signed app carries: `--no-game-center` / `--no-icloud` clear them and the Simulator app has both false.

### `SSX_MEMORY_LOG`, `SSX_MEMORY_WATERMARK_MB`, `SSX_GPU_WATERMARK_MB`

- **Where:** `Engine/crates/ssx-bevy/src/memory.rs` (`log_memory`, `watermark_check`,
  `footprint_snapshot`).
- **What they do:** `footprint_snapshot()` reads `task_vm_info` (`phys_footprint`, `internal`,
  `compressed`, `external`, `ledger_tag_graphics_footprint`, `limit_bytes_remaining`) plus
  `os_proc_available_memory()`. `SSX_MEMORY_LOG` prints it on a timer. The watermark system checks once a
  second and, when headroom falls to `SSX_MEMORY_WATERMARK_MB` or the graphics ledger exceeds
  `SSX_GPU_WATERMARK_MB`, fires the existing warning/reclaim path (`note_warning` → `tighten()` +
  `MemoryWarning` → `respond_warnings`) once per crossing; it re-arms after the process recovers past
  twice the headroom watermark (or three quarters of the GPU budget). It never walks assets/entities.
- **`SSX_TEST_WATERMARK=1`:** forces the watermark branch on platforms without a process memory limit (the
  Simulator), logging `memory: proactive reclaim: SSX_TEST_WATERMARK forced ...` and running the normal warning
  response so the reclaim path can be verified deterministically.
- **Effect:** use these to separate dirty from clean pages after the tvOS `mmap`/`MAP_SHARED` changes
  and to prove the proactive reclaim fires before a Jetsam `per-process-limit` (see
  `docs/tvos-porting.md` §16).

---

## Underlying `WGPU_METAL_*` variables

These are read directly by the vendored `wgpu-hal` (patch IDs T52/T53 in
`Engine/vendor/PATCHES.md`). Prefer the `SSX_*` switches above, which set them
for you; an explicit `WGPU_METAL_*` in the environment takes precedence over the
`SSX_*` bridge.

| Variable | Values | Default | Effect |
|---|---|---|---|
| `WGPU_METAL_MIN_FRAME_DURATION_MS` | positive number (ms) | unset (stock `presentDrawable:`) | Minimum presentation interval for `presentDrawable:afterMinimumDuration:` (T52). |
| `WGPU_METAL_ALLOW_GPU_OPTIMIZED_CONTENTS` | `0`, `false`, `off`, `no` (case-insensitive) disables; anything else allows | allow (`true`) | Sets `MTLTextureDescriptor.allowGPUOptimizedContents` (T53). |
| `WGPU_METAL_GPU_TIMING` | `0`, `false`, `off`, `no` disables; anything else enables | on | Completion-handler `GPUStartTime`/`GPUEndTime` timing (T55). |

---

## Related existing switches

Not added here, but nearby and often used alongside: `SSX_PRESENT_MODE`
(`fifo`/`mailbox`/`immediate`), `SSX_FRAME_LATENCY` (`1`–`3`), `SSX_TEXTURE_FORMAT` (`bc`/`astc`/`rgba`;
tvOS defaults to the prebaked ASTC_LDR cache since PR-5), `SSX_TEXTURE_CAP`, `SSX_ASTC_*_BLOCK`,
`SSX_DLC`/`SSX_TU`. `SSX_FPS_CAP` was removed with `bevy_framepace` (FIFO is the tvOS pacer). See
`Engine/platform/tvos/README.md` and `docs/tvos-porting.md` §7.
