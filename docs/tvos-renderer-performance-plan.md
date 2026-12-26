# tvOS renderer performance + stability plan (1080p native, TV upscales to 4K)

Status: implemented; device validation ran 2026-12-24..26 (see the results section at the end).

Goal: a stable 60 Hz presentation at native 1080p with HDR/EDR, ASTC, heightfield snow tracks and optional
MetalFX frame interpolation, without renderer-side upscaling above 1080p. If pacing cannot hold 60 Hz at
1080p, the only fallback is 900p rendered and MetalFX-upscaled to 1080p; never render or present 4K from the
app.

## Findings from the latest device run

Evidence: `Game-Data/demos/S5/2026-12-23T12-08-23Z` plus earlier runs in `Game-Data/demos/S5/`.

1. **The app is still upscaling to 4K itself.** winit reports the tvOS window/monitor as `3840x2160`
   (`UIScreen` is 1920x1080 points at scale 2). Bevy configures the surface from `window.physical_size`
   (`Engine/vendor/bevy_render-0.20.0/src/view/window/mod.rs`), and `RenderScale` renders an offscreen
   1080p/900p target and composites it into the 4K window:
   - `display: the frame is rendered at 1920x1080 and scaled to the window's 3840x2160`
   - `display: the frame is rendered at 1600x900 and scaled to the window's 3840x2160`
   - `temporal scaler created 1600x900 -> 3840x2160`, `spatial scaler created 1600x900 -> 3840x2160`
2. **`AVDisplayManager.preferredDisplayCriteria` cannot force 1080p output.** Apple's docs say it is a hint
   and only applies when the user has Match Content enabled. It must not be the mechanism that guarantees
   1080p. The drawable/surface itself must be 1080p; the compositor/TV scales it.
3. **The thermal/governor fired on the startup hitch and stayed at 900p.**
   `thermal: state nominal (was nominal), GPU 6.44 ms, frame 145.26 ms, render height 900 (step 1)` fired
   immediately after level load. Resolution changes recreate MetalFX objects and reset history. The
   `perf.tsv` `render_h` column also did not match the governor state (`900` in logs vs `1080` expected in
   output).
4. **Frame-interpolation cadence is unstable.** Latest run: `838` real-heavy vs `354` interpolated-light
   frames and `11` `frame interpolation skipped on a slow frame` events. Each skip sets
   `interp_ready = false`, so the next encode resets interpolation history (`first interpolation`). That
   produces visible quality jumps/flicker. Heavy/light selection is tied to `Time<Fixed>` steps and Bevy's
   app loop; when one heavy frame slips, extra fixed steps make consecutive heavy frames and suppress light
   frames.
5. **MetalFX FI API use drifted from Apple's sample.**
   - We set `requiresPrevColorTexture = NO` and pass `prevColorTexture = nil`. Apple's docs and the MetalFX
     sample/reference use explicit ping-pong `prevColorTexture` when `shouldResetHistory` is false; the
     `requiresPrevColorTexture` docs say the default is YES and a valid `prevColorTexture` is required then.
   - History resets are triggered by slow-frame skips instead of only real cuts.
6. **Performance measurements do not cover the full GPU workload.**
   - T55 (`GPUStartTime`/`GPUEndTime`) tracks wgpu command buffers, while the raw `framegen.m` MetalFX
     command buffers are separate. `gpu_frame` therefore misses FI/TS/spatial work.
   - The separate TS/FI gauges latch at different points and do not include the combined command buffer's
     full cost.
   - No Metal Performance HUD metrics, encoder-level GPU timing, or `xctrace` traces were captured.
7. **Existing baseline data is still useful:**
   - `SSX_UPSCALE=off`, `SSX_SNOW_TRACKS=off` at 1080p: solid 60 Hz (`120 frames/2 s`, `ft_avg 16.68`,
     `p95 16.9`, `gpu_frame ~16.5 ms`).
   - Temporal-scaler-only without snow: ~20–23 ms `gpu_frame`, ~40 fps.
   - Old 6-sample heightfield shader without upscaler: `gpu_frame ~27 ms`, ~40 fps.
   - Latest FI + heightfield at 900p→4K upscaling: ~70–100 frames/2 s (35–50 fps), `p95 ~33 ms`, raw
     MetalFX ~15–16 ms per heavy frame.
   - Conclusion: the 1080p scene baseline is right at the 60 Hz budget (16.5 ms), so any extra work must be
     measured against the true 1080p drawable, not a 4K upscale path.
8. **Repeated `world check ... centre region black` screenshot errors and device `contact false` periods**
   are correctness/diagnostic questions to investigate separately with GPU capture/screenshot checks.

## Research/API references consulted

- Skills: `using-metalfx-frame-interpolation` (+ `references/present-thread.md`),
  `using-metalfx-temporal-upscaler`, `presenting-metal-drawables` (+ `frame-pacing.md`,
  `hdr-colorspace.md`, `render-loop-detail.md`), `managing-metal4-synchronization`,
  `using-metal-validation`, `debugging-rendering-issues`.
- Apple docs:
  - `MTLFXFrameInterpolator`, `MTLFXFrameInterpolatorDescriptor`, `MTLFXFrameInterpolatorBase`:
    `inputWidth/Height` = input depth/motion texture, `outputWidth/Height` = output color texture,
    `shouldResetHistory`, `prevColorTexture`, `requiresPrevColorTexture` (default YES; when NO, internally
    managed), `jitterOffsetX/Y`, `motionVectorScaleX/Y` (motion vector points to previous pixel).
  - `MTLFXSpatialScaler`: set `colorTexture`, `inputContentWidth/Height`, `outputTexture`, then encode.
  - `AVDisplayManager` / `AVDisplayCriteria`: `preferredDisplayCriteria` is a hint and requires user Match
    Content settings.
  - Metal Performance HUD docs: `MTL_HUD_ENABLED=1`, `MTL_HUD_LOG_ENABLED=1`,
    `MTL_HUD_ENCODER_TIMING_ENABLED=1`; per-frame logs, frame interval, present delay, GPU time, encoder GPU
    time, MetalFX scaling/FI metrics, GPU timeline.
- Local code: `Engine/vendor/wgpu-hal-30.0.2/src/metal/surface.rs` (`setDrawableSize` uses
  `config.extent`), `bevy_render-0.20.0/src/view/window/mod.rs` (surface configured from window physical
  size), `winit-0.30.13` tvOS iOS view/window, `Engine/vendor/wgpu-hal-30.0.2/src/metal/mod.rs` T55/T56,
  `Engine/crates/ssx-bevy/src/render/framegen*.rs`, `render_scale.rs`, `thermal.rs`, `hdr.m`, `pace.rs`.

## Plan

### Phase 0 — Measurement and instrumentation first

Before changing the renderer behavior, get complete, comparable numbers.

1. **Enable Metal Performance HUD logging on device.**
   - Try `--env MTL_HUD_ENABLED=1 --env MTL_HUD_LOG_ENABLED=1 --env MTL_HUD_ENCODER_TIMING_ENABLED=1`.
   - If env vars are ignored on tvOS, add `MetalHudEnabled` to the built Info.plist for debug runs.
   - Verify with logs/HUD: layer size/scale, present mode (direct/composited), frame interval, present delay,
     GPU time, encoder GPU time/top labeled encoders, MetalFX scaling input/target resolution, frame
     interpolator on/off, FPS/frame interval histogram.
2. **Label all Metal command buffers and encoders** so HUD top-label metrics and Instruments can attribute
   cost:
   - wgpu scene passes/post/UI (existing labels where available),
   - present composite pass,
   - raw temporal scaler, frame interpolator, spatial scaler, blit/copy, and combined FX command buffer,
   - add labels around the wgpu internal present command buffer.
3. **Add a profiling/debug path** (behind an env flag, not the default path):
   - exact per-stage GPU intervals via separate labeled command buffers/completion handlers when profiling,
   - CPU timing around encode/submit/acquire/present,
   - per-frame story in a TSV: presented source (real/interpolated/fallback), drawable resolution,
     render resolution, present interval, drawable wait, FI reset reason, GPU totals for wgpu + raw FX.
   - optional `MTLCaptureManager` capture hook for consecutive frames.
4. **Capture `xctrace` traces** on the device (Metal System Trace, Game Performance / Time Profiler) for the
   fixed test ride; export and inspect GPU utilization/frequency, command buffer gaps, present timing and
   CPU stacks.
5. **Run the measurement matrix** with a level-start warmup excluded:
   - A: `SSX_UPSCALE=off`, `SSX_SNOW_TRACKS=off`
   - B: `SSX_UPSCALE=off`, `SSX_SNOW_TRACKS=heightfield`
   - C: `SSX_UPSCALE=metalfx` (900p fallback path if forceable), snow off/on
   - D: `SSX_UPSCALE=metalfx-fg` native 1080p, snow off/on
   - E: `SSX_UPSCALE=metalfx-fg` 900→1080, snow off/on
   - Each run: p50/p95/p99 frame interval, missed-vsync counts, HUD GPU/frame interval/present delay, raw FX
     GPU, memory, thermal, drawable/layer size, reset counts.
6. **Reproduce and record flicker** with deterministic input/camera sequence; capture consecutive presented
   frames (GPU capture or high-frame-rate capture) and compare real vs interpolated frames, motion vectors,
   jitter values, and history resets.

### Phase 1 — Fix the output/display contract

1. **Make the actual drawable/surface 1920x1080.**
   - Preferred: patch vendored winit tvOS `WinitView` to set `contentScaleFactor = 1` (logical bounds stay
     1920x1080; physical/window size becomes 1920x1080). Add a new `T##` patch documented in
     `Engine/vendor/PATCHES.md`.
   - Alternative if winit scaling disrupts UI/input: cap the Bevy surface configuration extent/ExtractedWindow
     to 1920x1080 on tvOS, keeping all viewports/window-relative calculations consistent.
   - Verify with Metal HUD layer size/scale and a startup log of window physical/logical size.
2. **Remove renderer-side upscaling above 1080p.**
   - No 3840x2160 targets, no 4K present composite. At native 1080p do not run temporal/spatial scalers.
   - At 900p fallback only, MetalFX upscales 900→1080 for presentation; output never exceeds 1080p.
   - Keep `AVDisplayManager` 1080p criteria only as a nice-to-have hint (not required for correctness).
3. **Audit UI and HDR paths at 1080p drawable:** isolated UI texture, EDR present composite, fade, camera
   ordering, screenshot capture and `world check`; fix any HDR/readback mismatch found.

### Phase 2 — Correct MetalFX frame interpolation + presentation cadence

1. **Match Apple's sample/API contract.**
   - `requiresPrevColorTexture = YES` and explicit ping-pong `prevColorTexture` (unless a dedicated test
     proves internal management is correct; default to the documented sample path).
   - Descriptor sizes: input = depth/motion size (render resolution), output = color/output size (1080).
   - Color and previous color textures at output size; depth/motion at render size.
   - Motion vector scale configured so vectors point to previous pixel in the interpolator's expected space;
     jitter passed exactly as used to render the color input; verify motion vectors exclude jitter and that
     scaling matches `current − previous` UV convention.
   - Reset `shouldResetHistory` only on real cuts (first frame, camera warp/discontinuity, resize, level
     transition, mode switch), never on slow frames or cadence hiccups.
2. **Fix presentation scheduling.**
   - Stop using `Time<Fixed>` fixed-step accumulation to decide heavy vs light present.
   - Implement the sample-style dual-frame presentation model (triple-buffered real/interpolated targets,
     dedicated present queue/thread with MTLEvent + pacing, present interpolated then real per rendered pair)
     or an equivalent deterministic 30 Hz render / 60 Hz present scheduler that does not skip/duplicate
     frames and does not reset interpolation history on a hitch.
   - If frame interpolation is net-negative at native 1080p after measurement (FI GPU cost vs saved scene
     render), keep it off by default at 1080p rather than dropping resolution to fund it.
3. **Verify flicker gone** with consecutive-frame GPU capture/screen recording and frame-diff checks; check
   static camera (zero motion vectors), pure translation, pure rotation, camera cuts.

### Phase 3 — Governor and heightfield tuning

1. **Governor fixes.**
   - Add warmup grace after level load (ignore the first load hitch and single large outliers).
   - Trigger on sustained missed on-glass frame intervals (or present-delay/frame-interval metric), not a
     single frame delta; add hysteresis and stability requirements.
   - 1080p → 900p only (no 810p, no 4K), only when MetalFX upscaler is available; log every transition and
     reflect the actual render height in `perf.tsv`.
   - Do not recreate scalers or reset FI history unnecessarily during transitions; drain/coordinate safely.
2. **Heightfield cost.**
   - Keep the 2-sample 1-step POM + screen-derivative normals early-out; measure real GPU cost with HUD
     encoder timing/Instruments.
   - If material-center publishing (`apply_height_params` every 4 m) causes CPU/render churn, move the center
     to a small dynamic uniform/buffer or reduce update frequency without shifting tracks.
   - Investigate the black-center screenshot checks and `contact false` intervals using GPU capture.

### Phase 4 — Acceptance criteria

- Drawable/surface is 1920x1080 (confirmed by Metal HUD and logs); no 3840x2160 renderer targets/scalers.
- Test ride holds stable 60 Hz: p95 frame interval ≤16.9 ms, p99 at 16.7 ms, no repeated 33 ms intervals,
  zero unexpected interpolation history resets, stable real/interpolated alternation.
- No visible flicker between real and interpolated frames in GPU capture/screen recording.
- Native 1080p path is the default; 900p MetalFX→1080p fallback only if measured necessary, and never
  oscillates without hysteresis.
- No Metal validation/shader validation errors, no Jetsam events, memory/thermal within budget, no 4K
  renderer upscaling anywhere in the device logs or HUD.

## Device validation results (2026-12-26)

Runs lived in `Game-Data/demos/S5/2026-12-26-matrix` (real `--autoplay` rides, 55–60 s each, Apple TV 4K 4th gen,
1920×1080 drawable).

- **Default tvOS mode (`metalfx`, governor govern, cool device, run M):** started on the native 1080p direct path and
  stepped to 900p during the ride start (`thermal:` logs: 1080p step 0 → 900p step 1 as missed frames accumulated).
  All 20 ride windows then recorded `render_h=900`: 18 windows at exactly 120 frames/2 s, one at 119, the first
  transition window 105; 16.68 ms average, p95 16.75–16.88 ms, GPU 13.65–16.48 ms, exit 0, no validation errors and no
  Jetsam event.
- **Native 1080p direct path (governor off, today's steady run):** 24 ride windows, all `render_h=1080`; 8 at 120
  frames/2 s, 14 at ≥119, p99 33 ms in 10 windows; GPU 14.3–18.5 ms average, p95 17.6–18.8 ms with spikes. The
  occasional missed vsync persists without MetalFX, so the governor's 900p step is currently what produces the stable
  60 Hz result. The earlier A–E `off`/`metalfx` 1080p runs showed the same ~117 frame/2 s pattern.
- **A–E matrix (snow off / heightfield):**
  - Forced 900p `metalfx` at nominal: 120 frames in most windows, ~15.5 ms GPU; heightfield cut snow CPU from
    ~1.4–1.9 ms/frame to 0.01–0.05 ms/frame with similar GPU and live stamping (`contact true` on ground, `contact
    false` only in air/NIS). The tile snow system's smoothed log was ~1.0–1.5 ms/frame in today's steady ride.
  - `metalfx-fg` is net-negative on this device: native 1080p ~80 frames/2 s (25.0 ms average frame, raw MetalFX GPU
    ~17 ms), 900p ~85 frames/2 s (23.6 ms average). It stays opt-in. Its 900p path (1600×900→1920×1080 scaler +
    interpolator) runs cleanly with alternating real/interpolated frames and only the startup resets.
  - Back-to-back runs pushed the Apple TV into `Serious`/`Critical` thermal state; every mode slowed
    (`off` 1080p ~105 frames/2 s, 900p ~96 frames/2 s), recorded in the `thermal` column.
- **Native-path UI/fade regression (fixed in `99fb821`):** the HDR UI pass, fade pass and motion-vector prepass gated on
  `UpscaleMode::is_metalfx()` alone. When the mode was selected but `MetalFxSizes.active` was false (native 1080p on
  tvOS, desktop-size fullscreen on macOS), they skipped UI compositing/screen fades and added an unused prepass.
  `MetalFxSizes::active()` now gates all three; the native direct run logs no isolated UI or MetalFX present camera and
  the macOS native smoke run composites normally.
- **Device validation / tangent NaN fix:** global API + GPU validation (`MTL_DEBUG_LAYER=1`, `MTL_SHADER_VALIDATION=1`,
  report to stderr) surfaced 194 reports of `Invalid Metal usage: INF or NAN detected in interpolant 'world_tangent'`
  on `pbr_opaque_mesh_pipeline` (`main_opaque_pass_3d`) during ~4 s of the ride. The cause was game meshes (rock
  boulders, helicopter, bots) carrying zero xyz tangents with a non-zero sign, which passed Bevy's
  `any(vertex_tangent != vec4(0))` guard and reached `normalize(0)`; fixed in `77f145b` by sanitizing zero/non-finite
  tangents to the all-zero vec4 (unit-tested). Global validation adds ~2 GiB footprint (~1.98 GiB, 46–115 MiB headroom;
  signal 9 from memory pressure at ~58 s, no ProjectAvalanche JetsamEvent; normal runs have no memory warnings or
  Jetsam). Targeted validation (`MTL_SHADER_VALIDATION_DEFAULT_STATE=none`,
  `MTL_SHADER_VALIDATION_ENABLE_PIPELINES=pbr_opaque_mesh_pipeline`) is the lower-memory re-check; the device re-run is
  pending because the Apple TV went offline after the Mac moved to a new subnet (earlier validation runs before this
  fix should not be cited as error-free).
- **Time Profiler / Metal trace / HUD / GPU capture:** the first Time Profiler capture covered level load/NIS (dominated
  by audio decode and rider/bot loading). A new 8 s steady-ride Time Profiler capture (native 1080p, governor off) shows
  no CPU bottleneck: render thread ≈1.38 s/8 s, four compute pools mostly parked with snow tracks ≈0.2 s/8 s total,
  audio mixer ≈0.80 s/8 s, main thread mostly parked; whole-frame GPU p95 was 17.6–18.8 ms with spikes matching the
  missed frames, so native 1080p is GPU-limited. The Metal System Trace (900p metalfx) shows temporal scaler phases
  ~4.7 ms/frame (pre ~0.9, mid ~2.0, post ~1.9 ms) vs main opaque ~1.2 ms. `MTL_HUD_LOG_ENABLED=1` prints the
  `metal-HUD:` frame-interval/GPU series. `SSX_METAL_CAPTURE` works with `MTL_CAPTURE_ENABLED=1`; the `.gputrace`
  output textures (1920×1080 RGBA16F) were decoded and are valid scene images. Full encoder-level breakdown and a
  human visual flicker comparison remain open (the capture has one state per texture, not a per-frame sequence).
- **Thermal recovery:** the 900p ride stayed at 900p despite 120-frame windows because recovery requires 3 s of cool
  seconds with every frame's GPU below 18 ms; the 900p run's GPU p95 was 17.6–18.8 ms with occasional spikes over 18 ms,
  which reset the cool timer. Holding 900p avoids oscillation; 900→1080 recovery remains unobserved on device (covered
  by unit tests; `SSX_THERMAL_FORCE=900` ignores recovery by design).
- **macOS smoke test / flicker recording:** rebuilt the native app and ran 30–38 s `metalfx` autoplay rides
  (`SSX_THERMAL=govern`). EDR reported headroom 1.2 (potential 16.0), MetalFX reported temporal scaler + interpolator +
  Metal 4 FX support, the fullscreen 2992×1878 output stayed on the native direct path (no scaler/present camera), and
  the app exited cleanly with no render errors. A `--window 1920x1080 --render-height 900` run with
  `SSX_UPSCALE=metalfx-fg --record-clock real --record` captured 1099 frames; real→interpolated vs interpolated→real
  adjacent-frame MAD (160×90 gray) had matched medians 5.09 vs 4.91 and p95 15.8 vs 15.3, with no one-sided
  high-motion spikes and only the four startup history resets (the recorder repeated ~20% of slots due capture
  jitter, so this is supporting evidence rather than a frame-by-frame visual sign-off). `--render-height 1080` at
  1920×1080 stayed native direct; macOS still defaults `SSX_UPSCALE=off` and fullscreen display resolution (`--window`
  and `--render-height` remain available; decide whether to default a 1080 cap).
- **Screenshots / world check:** float linear-P3 captures are now converted to sRGB; ride shots are no longer dark.
  The `world check` failures at 3 s were NIS frames with `BLN_DisableWorldRender` (dark cinematic, not a covered
  world); gameplay ride shots pass after the conversion. Heightfield `contact false` logs coincide with NIS/air.
- **Remaining open points:** native 1080p rides still miss occasional vsyncs (GPU-limited; governor's 900p step
  produces the stable 60 Hz result); the automated FI flicker diff is clean but a human visual sign-off remains;
  900→1080 recovery and its cool-timer spike policy need a decision; heightfield remains opt-in (tile snow is
  ~1.0–1.5 ms/frame smoothed; heightfield-center publishing updates 8 terrain materials per 4 m step —
  observed across the heightfield matrix logs, no dedicated per-update timing; decide default after visual parity);
  global shader validation's ~2 GiB overhead means the targeted pipeline allow-list is the right check, and the
  post-`77f145b` device re-validation is pending the Apple TV reconnecting; macOS render-height cap decision remains;
  the fast dev loop's in-app first sync exceeds the 20 s launch watchdog on a fresh container, so `tvos-bundler dev`
  now seeds the mirror over CoreDevice once before launching (the auto-seed code is implemented and the seeded skip
  path is verified; the fresh-container seed path itself has not been re-run end to end).
