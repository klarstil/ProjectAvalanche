# tvOS Metal texture & frame-pacing flags

Reference for the environment switches and CLI flag added by the tvOS Metal
texture optimization work (`docs/tvos-porting.md` §7). Most are opt-in diagnostics
or A/B switches; unset, the game behaves exactly as before.

Set them for a simulator run with `tvos-bundler sim --env SSX_...=...`, for the
game directly as environment variables, or via `launch.json`. The tvOS app also
reads `SSX_DLC` / `SSX_TU` (see `Engine/platform/tvos/README.md`).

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
| `SSX_UPSCALE` | `off`, `fsr`, `metalfx`, `metalfx-fg` | `off` | The single low-resolution upscaler: `fsr` (FSR 1 EASU/RCAS; disabled under EDR), `metalfx` (MetalFX temporal scaler), `metalfx-fg` (temporal scaler + frame interpolator). FSR and MetalFX are never scheduled together. |
| `SSX_FRAMEGEN` | `0`, `off`, `false`; `1`, `on`, `true`; `auto` (default) | `auto` (off until the PR-3 device gate passes) | MetalFX frame generation opt-in; also disabled on a fixed clock (`--record`/benchmark/screenshots). |
| `SSX_FRAMEGEN_RENDER_HEIGHT` | lines `540`–`2160` (default `1080`) | `1080` | The internal render height fed to the temporal scaler/frame interpolator. |
| `SSX_THERMAL` | `off`, `log` (default), `govern` | `log` | Thermal governor: `log` logs `NSProcessInfo.thermalState`/GPU transitions, `govern` sheds render resolution (1080 → 900 → 810) when hot or GPU > 14.5 ms, `off` disables. |
| `SSX_ODR` | `off`, `0`, `false` (case-sensitive) | unset (auto) | Skips passing `--odr-index` to the game on tvOS, so a staged `GameData/Odr/index.tsv` is not requested. |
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
  `ExtendedDisplayP3` to `kCGColorSpaceExtendedLinearDisplayP3` and sets `CALayer.preferredDynamicRange`; the main-thread
  shell (`Engine/platform/tvos/src/hdr.m`) asks `AVDisplayManager` for a 3840×2160 HEVC PQ BT.2020 60 Hz display
  criterion and polls `UIScreen.currentEDRHeadroom`/`isDisplayModeSwitchInProgress` into lock-free atomics. The 3-D post
  chain renders the code-space SSX look unchanged and adds the EDR shoulder from the pre-Hable scene
  (`render/post/edr.wesl`); the isolated linear UI texture (`SSX_HDR_UI`) and the 2-D `edr_encode` pass composite in
  linear Display P3. `SSX_EDR=0` forces the SDR 8-bit path.
- **GPU timing (T55).** Metal has no `TIMESTAMP_QUERY_INSIDE_ENCODERS`, so `wgpu-hal` T55 reads
  `MTLCommandBuffer.GPUStartTime`/`GPUEndTime` in a completion handler. The perf table's `gpu_frame`/`gpu_p95` and the
  overlay's `Detailed` GPU number are whole-frame completion times (`views`/`cull`/`shadow`/`main`/`post` stay 0), and
  the benchmark report says "measured (whole-frame completion)". `WGPU_METAL_GPU_TIMING=0` turns the handlers off.
- **Upscaling / frame generation.** `SSX_UPSCALE` selects exactly one path (`off`, `fsr`, `metalfx`, `metalfx-fg`);
  FSR is disabled under EDR, and `SSX_FRAMEGEN=1` opts into the MetalFX frame interpolator once the device gate has
  passed (it stays off on a fixed clock). The MetalFX bridge is `Engine/platform/tvos/src/framegen.m` (tvOS 27.2+,
  runtime `supportsDevice:` check; the startup log names the supported scalers). MetalFX requests resolve at runtime:
  unsupported platforms, `SSX_EDR=0`, or a failed scaler creation log `framegen: upscale requested metalfx -> active
  off` and run the existing `off` path; `metalfx-fg` without `SSX_FRAMEGEN=1` or an interpolator resolves to
  `metalfx`.
- **Textures.** tvOS now defaults to the prebaked **ASTC_LDR** cache (`SSX_TEXTURE_FORMAT=bc` is the escape hatch);
  `SSX_TEXTURE_FORMAT=astc|rgba` still overrides.
- **Thermals.** `Engine/platform/tvos/src/main.m` observes `NSProcessInfoThermalStateDidChangeNotification`;
  `SSX_THERMAL=log` (default) logs state/GPU/headroom changes, `govern` sheds particles first and then the render
  height 1080 → 900 → 810 after 1 s hot (`Serious`/`Critical` or the rolling GPU completion time above 14.5 ms),
  restoring in reverse after 3 s cool. `perf.tsv` reports `thermal` (0–3) and `render_h`, and the detailed overlay
  shows the thermal state and render height.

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
