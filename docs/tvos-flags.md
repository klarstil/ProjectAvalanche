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
| `SSX_ODR` | `off`, `0`, `false` (case-sensitive) | unset (auto) | Skips passing `--odr-index` to the game on tvOS, so a staged `GameData/Odr/index.tsv` is not requested. |
| `SSX_GAME_CENTER` | `off`, `0`, `false` (case-sensitive) | unset (on when the app carries the Game Center entitlement) | Skips `GKLocalPlayer` authentication and achievement reporting in the app shell (`src/main.m`). |
| `SSX_ICLOUD` | `off`, `0`, `false` (case-sensitive) | unset (on when the app carries the iCloud key-value entitlement) | Skips the `NSUbiquitousKeyValueStore` merge/push; the local `NSUserDefaults` save mirror stays on. |
| `SSX_MEMORY_LOG` | positive number (seconds), or `1`/`on`/`true`/`yes` (10 s) | unset (off) | Logs the `task_vm_info` footprint breakdown (dirty internal + compressed, clean external, graphics ledger, limit headroom) on that interval. |
| `SSX_MEMORY_WATERMARK_MB` | positive MiB, e.g. `128` | `128` | Headroom (`limit_bytes_remaining`) that triggers the proactive reclaim/tighten path once per crossing (re-arms after recovery). |
| `SSX_GPU_WATERMARK_MB` | positive MiB, e.g. `1200` | `1200` | Graphics ledger footprint (`ledger_tag_graphics_footprint`) that triggers the same proactive reclaim. |
| `SSX_TEST_WATERMARK` | `1`, `on`, `true`, `yes` | unset (off) | Forces the proactive watermark reclaim once (for the Simulator, where `limit_bytes_remaining` reports no limit). |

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

---

## Related existing switches

Not added here, but nearby and often used alongside: `SSX_PRESENT_MODE`
(`fifo`/`mailbox`/`immediate`), `SSX_FRAME_LATENCY` (`1`–`3`),
`SSX_FPS_CAP` (tvOS frame limiter), `SSX_TEXTURE_FORMAT` (`bc`/`astc`/`rgba`),
`SSX_TEXTURE_CAP`, `SSX_ASTC_*_BLOCK`, `SSX_DLC`/`SSX_TU`. See
`Engine/platform/tvos/README.md` and `docs/tvos-porting.md` §7.
