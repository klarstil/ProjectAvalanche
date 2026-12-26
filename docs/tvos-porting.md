# Porting a game to tvOS: constraints, hacks, and workarounds

A field guide distilled from the Project Avalanche tvOS port (SSX 2012, Apple TV 4K / A19, tvOS 26).
It is written in platform terms — UIKit, Metal, GameController, AVFoundation, APFS, Xcode, `devicectl` —
so it applies to any engine, language, or rendering stack. Observations specific to this port are phrased as
"this port"; the rule itself is platform-level.

Status of the evidence (December 2026): many items were proven on the target hardware; some are
simulator-proven or code-proven and still pending the physical-device gate. Each item says which. Treat the
memory numbers as the most solid data and the device-validation items as the ones to re-run on your own TV.

Target assumptions:

- Apple TV 4K (AppleTV18,1 / A19, 8 GB unified memory, 128 GB NVMe, `MTLGPUFamily.apple10` / Metal 4),
  tvOS 26 SDK baseline; tvOS ≥ 27.1 enforces the ~2 GiB per-process dirty-memory cap described in §16.
- Metal rendering, one full-screen window, a gamepad-first game.
- Development installs (free or paid Apple ID), not App Store distribution.

---

## How to read this

Every entry has the same shape:

- **What tvOS does** — the platform behaviour.
- **Symptom** — how it shows up.
- **Workaround** — what to do instead.
- **Rule** — the portable takeaway.
- **Evidence** — verified / measured / pending.

---

## 0. The short version

1. **Treat memory as the primary design constraint, not a tuning pass.** tvOS kills a foreground app near a
   ~2 GiB physical footprint. There is no warning, only a `JetsamEvent`.
2. **Do not ship BC textures.** tvOS Metal does not support BC. Use ASTC LDR, prebaked on the build machine.
3. **Budget 2–4× less resident memory than the desktop build**, then cut again. A texture format change is worth
   more than every other optimization combined.
4. **Put immutable game data in the app bundle.** The bundle is read-only and never purged; `Library/Caches`
   is the only practical writable home and it can be purged.
5. **Adopt the UIScene lifecycle.** Apps linked against the tvOS 26 SDK trap at launch without it.
6. **Consume the controller's B/Menu yourself** with a `GCEventViewController`; otherwise B exits the app.
7. **Never request a GPU feature the adapter does not report.** Device creation fails or traps.
8. **Stage data for the device's case-sensitive APFS**, not the simulator's case-insensitive volume.
9. **Assume no fork/exec, no terminal, no system keyboard, no mouse, no monitor, no App Store file access.**
10. **Build a thin signed app shell around your existing runtime**, and drive everything from a host-side
    bundler; do not port your desktop launcher to tvOS.
11. **Log to both OSLog and stderr**, or your Simulator console will be empty.
12. **Prove the installed binary with a build marker**, and pull Jetsam logs after every device run.
13. **The ~2 GiB cap is on dirty `phys_footprint`** (anonymous + compressed + IOKit/IOAccelerator), not
    RSS. Clean file-backed pages are free: `mmap` immutable data read-only and use `MAP_SHARED` for large
    mutable CPU caches (§16.2–§16.4).
14. **`increased-memory-limit` is ignored on tvOS**; `extended-virtual-addressing` widens the address
    space without raising the physical cap. Mark transient render targets `.memoryless` (§16.5).
15. **Fixed GPU pools and tile memory** beat hoping: budget ~900–1200 MiB of streamed GPU dirty memory,
    keep ≥200 MiB headroom, and log the dirty/clean/graphics breakdown (§16.8).

---

## 1. Hardware and OS budget

### 1.1 The ~2 GiB per-app kill

**What tvOS does.** The kernel kills a foreground app when its physical footprint approaches roughly 2 GiB.
The observed Project Avalanche kill (`JetsamEvent-2026-12-20-133531.ips`) records
`reason: "highwater"`, ~167,121 resident pages (≈2.55 GiB high-water), ~124,919 internal physical pages
(≈1,952 MiB), and ~4,427 free system pages (≈69 MiB) at the kill.

**Symptom.** The app disappears with no crash report and no exception. A `JetsamEvent` is written instead.
The system may kill before delivering a memory warning.

**Workaround.** Design to a lower number than you think. This port's mitigation was:
ASTC textures, a 512 px decoded-texture cap (256 px after a warning), bounded upload/decode budgets, and an
explicit reclaim list. See §8.

**Rule.** Measure `phys_footprint`, not RSS, and keep steady-state headroom. Memory warnings are best-effort;
do not rely on them as the primary mechanism.

**Evidence.** Measured on the living-room Apple TV.

### 1.1.1 The hard dirty-memory cap on tvOS 27.1

**What tvOS ≥ 27.1 does.** Even on the 4th-generation Apple TV 4K with 8 GB of unified RAM, there is no
official API, entitlement or toggle to raise or disable Jetsam's ~2 GiB `per-process-limit`. tvOS ignores
`com.apple.developer.kernel.increased-memory-limit`, and `os_proc_available_memory()` still reports a ~2 GB
ceiling. The cap is on *dirty* `phys_footprint`; clean file-backed pages, `MAP_SHARED` page-cache pages and
`.memoryless` tile attachments do not count against it. The rest of the 8 GB stays available to the unified
buffer cache outside the process limit. `com.apple.developer.kernel.extended-virtual-addressing` is honoured
and widens the virtual address space for large mappings.

**Workaround.** Budget dirty memory explicitly; move immutable data to read-only mappings, large mutable
CPU caches to `MAP_SHARED` temp files, and transient render attachments to `.memoryless`; cap GPU pools and
keep headroom. See §16 for the worked budget and workarounds.

**Rule.** Design against dirty `phys_footprint`; the entitlement that helps is virtual-addressing, not a
larger memory limit.

**Evidence.** Documented for tvOS ≥ 27.1 / A19; this port adopted the entitlement, footprint breakdown and
file-backed caches (see §16).

### 1.2 No crash report, only Jetsam

**What tvOS does.** A memory kill is not a signal or an exception. It produces a system crash log of type
`JetsamEvent`, not an app crash report.

**Symptom.** "It just closed", with nothing in the app's console.

**Workaround.** Pull the system crash logs:

```sh
xcrun devicectl device copy from \
  --device "<name|udid>" \
  --domain-type systemCrashLogs \
  --username mobile \
  --source . \
  --destination ./crashlogs
```

Then inspect `JetsamEvent-*.ips` for `reason`, page counts, and the process name.

**Rule.** Add a device-log collection step to your test procedure. Absence of a crash report is not absence of a
memory kill.

**Evidence.** Used on device.

### 1.3 The simulator cannot reproduce memory pressure

**What tvOS Simulator does.** Its memory gauge stays green. It neither delivers real warnings nor OOM-kills the
app. Its GPU is a software/host variant (`MTLSimDevice`), and a simulator crash is a different failure mode.

**Symptom.** A build that runs "fine" for an hour in the Simulator dies on the TV in two minutes.

**Workaround.**
- Simulate the warning explicitly: Xcode/Device Hub "Simulate Memory Warning", plus an app-level debug hook.
- Measure footprint in the Simulator only as a relative signal.
- Treat the physical device as the gate.

**Rule.** Never sign off memory work on the Simulator.

**Evidence.** Verified.

### 1.4 Free Apple ID: 7-day installs

**What tvOS does.** A development-signed app from a free Apple ID expires after 7 days. Free accounts also have
a limited number of new App IDs per period, and reported entitlement restrictions (for example, the
"Increased Memory Limit" entitlement is dropped for free accounts).

**Symptom.** The app stops launching after a week; Xcode refuses to create another App ID.

**Workaround.**
- Keep the archive and re-export/re-sign it instead of rebuilding: `install --resign-only` in this port.
- Use a **stable bundle id** derived from the signing team, not a random one per build.
- Prefer a paid team for long-running device validation if possible.

**Rule.** Treat the bundle id as a scarce resource and make re-signing a first-class operation.

**Evidence.** Reported by a prior tvOS port and adopted here; 7-day expiry is documented by Apple.

### 1.5 Bundle size and install ceiling

**What tvOS does.** App Store tvOS apps have a reported ~4 GB limit. Development installs have an unverified
ceiling. This port's bundle is ~4.7 GB across ~13,000 files.

**Symptom.** Large development installs may fail or take a long time; App Store distribution is out of reach
without pruning.

**Workaround.**
- Ship immutable data as one folder reference, not thousands of resources (§2.4).
- Prune unused languages, speech, and DLC packages.
- Keep source textures alongside prebaked ones only while needed; measure bundle growth.
- Move bulk or scene-scoped assets to On-Demand Resources or a CDN (see §4.5); keep the main bundle lean.
- For the day-to-day device feedback loop, keep the data out of the bundle entirely: `tvos-bundler dev-data` serves
  `Stage/GameData` from the Mac and `tvos-bundler dev` installs a ~125 MB dev `.app` whose launch mirrors only
  changed files into `Library/Caches` (`Engine/apps/game/src/devdata.rs`; §9.1). Keep the full-bundle
  `build-device`/`install` path for standalone runs and the device gate.
- Do not target the App Store for a data-heavy port.

**Rule.** Decide early whether the target is development installs or distribution; they have different data
budgets.

**Evidence.** Reported cap; bundle size measured here; large-install success pending the device gate.

### 1.6 No fork/exec, no subprocess features

**What tvOS does.** The tvOS SDK's libc omits `fork(2)` and `exec(3)`. `posix_spawn` exists, but a game console
platform has no shell. Features built on child processes cannot work.

**Symptom.** Link errors such as `cannot find function 'fork'` in a dependency, or a feature that silently
fails at runtime.

**Workaround.**
- Compile subprocess paths out on tvOS (`fork`, `exec*`, `Command`, shell-outs).
- Replace external tools with in-process libraries, or move the work to the build machine.
- Audit dependencies that spawn children (video decoders, update checkers, crash handlers).

**Rule.** Any feature described as "runs a helper binary" is unavailable. Do that work on the host at build
time or in-process.

**Evidence.** Verified: the tvOS SDK lacks the symbols; a vendored `nix` had to gate them out.

### 1.7 No JIT and no unsigned dynamic code

**What tvOS does.** tvOS does not permit JIT compilation or loading unsigned executable code. A runtime that
generates machine code at runtime, or loads a plugin built outside the signed bundle, cannot work.

**Symptom.** A JIT-based scripting engine fails to allocate executable pages; a plugin loader cannot open its
library; App Review rejects the binary if distribution is the goal.

**Workaround.**
- Use an interpreter or ahead-of-time compilation for scripting (this port ships a Lua interpreter, not a JIT).
- Link every native dependency into the signed app; no desktop-style plugin loading.
- If a feature depends on JIT, cut it or move it to the host.

**Rule.** Signed, AOT code only. Audit scripting engines, emulators, and plugin systems before committing to a
port.

**Evidence.** Platform policy; not exercised by this port's shipped tvOS build (scripts are off).

---

## 2. Project shape: a thin shell around your runtime

### 2.1 Static library + minimal Objective-C/Swift app

**What tvOS needs.** A signed `.app` with an Xcode-produced main executable and an `Info.plist`. A plain
executable copied into a hand-made bundle is fragile to sign.

**Symptom.** A language toolchain's own executable link can fail against the tvOS SDK (in this port:
`ld: library 'dispatch' not found`), while the same code links fine as a static library from Xcode.

**Workaround.** Build your runtime as a **static library** exporting one C entry point, and have a tiny
`main.m`/`main.swift` call it:

```objc
extern void my_game_main(void);

int main(int argc, char *argv[]) {
    @autoreleasepool {
        my_game_main();
    }
    return 0;
}
```

Link with `-force_load <libgame.a>` so the exported entry point's object is kept even though nothing references
it before `main` does. Add the C++ runtime and system libraries your stack needs (`-lc++`, `-lz`, `-lresolv`,
`-lcompression` for LZFSE in this port).

**Rule.** Let Xcode own the executable and signing; expose one `extern "C"` entry point from your runtime.
Use `-force_load`, not `-all_load`.

**Evidence.** Verified; this is the shape of the working app.

### 2.2 Generate the Xcode project

**What tvOS needs.** A project with a tvOS app target, a shared scheme (or `xcodebuild -scheme` has nothing to
build), and correct per-target settings.

**Workaround.** Generate `project.yml` with XcodeGen (or an equivalent templating step) from a host-side tool.
Settings that matter:

```yaml
settings:
  base:
    ENABLE_BITCODE: NO            # bitcode is gone
    ENABLE_USER_SCRIPT_SANDBOXING: NO
    ARCHS: arm64
    ONLY_ACTIVE_ARCH: NO
    TVOS_DEPLOYMENT_TARGET: "26.0"
    TARGETED_DEVICE_FAMILY: "3"   # Apple TV
```

Link the frameworks you actually use; this port links Metal, QuartzCore, UIKit, Foundation, CoreFoundation,
CoreGraphics, CoreVideo, CoreAudio, AudioToolbox, AVFoundation, GameController, Security,
UniformTypeIdentifiers, and `libc++.tbd`.

Ship an asset catalog with the layered app icon and the top-shelf images. A static top-shelf backdrop is enough
for a first port; a dynamic shelf requires a TVServices extension (a second target, usually in Swift).

**Rule.** Generate the project rather than maintaining it by hand: one stage folder = one project = one build.

**Evidence.** Verified.

### 2.3 The app shell owns lifecycle and memory warnings

**What tvOS does.** UIKit delivers lifecycle and memory callbacks through the application/scene delegate. A
windowing layer may call `UIApplicationMain` with `nil` delegates (this port's windowing layer does), leaving no
place to receive them.

**Workaround.** Install your own delegate and observers from the earliest scene callback, and keep a strong
reference (the application's `delegate` is weak):

```objc
@interface GameAppDelegate : UIResponder <UIApplicationDelegate>
+ (instancetype)shared;
@end

@implementation GameAppDelegate
+ (instancetype)shared {
    static GameAppDelegate *shared = nil;
    if (!shared) shared = [[GameAppDelegate alloc] init];
    return shared;
}
- (void)applicationDidReceiveMemoryWarning:(UIApplication *)application {
    game_memory_warning();
}
@end
```

Also observe `UIApplicationDidReceiveMemoryWarningNotification` on the main queue. UIKit can deliver both for
one warning; coalesce them in the runtime.

**Rule.** The shell is the only place that can see UIKit events. Keep it tiny but authoritative; cross the
language boundary with one C function per event.

**Evidence.** Verified; both paths fire and are coalesced.

### 2.4 Folder reference for game data

**What Xcode does.** Adding a directory to "Copy Bundle Resources" normally flattens or enumerates it. For
~13,000 data files that is slow and bloats the resource index.

**Workaround.** Add the data directory as a **folder reference** (blue folder). The bundle then contains one
`GameData/` directory, and the runtime reads it by path. Everything under the stage's `GameData/` ships
automatically.

**Rule.** Ship immutable data as a directory reference and resolve it at runtime from `Bundle.main.resourceURL`.

**Evidence.** Verified; the project template comments this explicitly.

### 2.5 Launch arguments live in the bundle

**What tvOS does.** There is no terminal and no shell to pass arguments. `simctl launch -- <args>` can add
arguments in the Simulator, and `devicectl` can launch, but a shipped app has no command line.

**Workaround.** Write a `launch.json` (an array of strings) into the bundle at stage time, read it at startup,
then append any process arguments so simulator/device launches can still override test flags.

**Rule.** Bundle your "command line" as data; treat process arguments as a test-only overlay.

**Evidence.** Verified.

### 2.6 Resolve the writable home before anything else reads it

**What tvOS does.** There is no XDG home and no `~/Library/Application Support` for the app. The sandbox's
`HOME` points into the app container; the practical writable directory is `Library/Caches`.

**Symptom.** Path helpers fall through to a desktop branch and return a non-writable location; settings and
saves silently fail.

**Workaround.** At the very start of the entry point:

```swift
let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
let home = caches.appendingPathComponent("MyGame", isDirectory: true)
setenv("MYGAME_HOME", home.path, 1)
```

Also add a tvOS branch to the path helper itself, so a caller that arrives without the environment variable is
still correct.

**Rule.** One writable folder, resolved from `NSSearchPathForDirectoriesInDomains(.cachesDirectory, ...)`, set
before any subsystem initializes.

**Evidence.** Verified.

### 2.7 Fonts and other external resources beside the executable

**What tvOS does.** An app's `current_exe` path lives inside `<App>.app`. A runtime that looks for `fonts/`
beside the executable finds it only if the project copies it there as a folder.

**Workaround.** Copy the folder reference into the app bundle root (not into `GameData/`) and keep the same
lookup order: `<executable dir>/fonts`, then fallback searches.

**Rule.** Any "next to the binary" resource must be a bundle-root folder reference.

**Evidence.** Verified.

---

## 3. Lifecycle

### 3.1 UIScene is mandatory on the tvOS 26 SDK

**What tvOS does.** Apps linked against the tvOS 26 SDK must adopt the UIScene lifecycle. UIKit traps at launch
with `UIApplicationEvaluateRuntimeIssueForNoSceneLifecycleAdoption` otherwise.

**Symptom.** Instant launch trap, before your code logs anything.

**Workaround.** Declare the scene manifest and a scene delegate in `Info.plist`:

```xml
<key>UIApplicationSceneManifest</key>
<dict>
  <key>UIApplicationSupportsMultipleScenes</key><false/>
  <key>UISceneConfigurations</key>
  <dict>
    <key>UIWindowSceneSessionRoleApplication</key>
    <array>
      <dict>
        <key>UISceneConfigurationName</key><string>Default Configuration</string>
        <key>UISceneDelegateClassName</key><string>GameSceneDelegate</string>
      </dict>
    </array>
  </dict>
</dict>
```

If your windowing layer creates its window before a scene exists (a common pre-scene design), attach it as
soon as a scene connects:

```swift
func scene(_ scene: UIScene,
           willConnectTo session: UISceneSession,
           options: UIScene.ConnectionOptions) {
    for window in UIApplication.shared.windows where window.windowScene == nil {
        window.windowScene = scene as? UIWindowScene
        window.makeKeyAndVisible()
    }
}
```

Do it both in the scene delegate and (if possible) in the windowing layer before `makeKeyAndVisible`, to cover
both orderings.

**Rule.** Adopt scenes explicitly; do not assume the windowing library predates or handles them.

**Evidence.** Verified; both the shell and the vendored windowing layer were patched.

### 3.2 App exit does not end the process

**What tvOS does.** The iOS/tvOS event loop ignores `ControlFlow::Exit` (the platform equivalent of "stop the
run loop"). Asking the app to exit can leave it running.

**Symptom.** The game "quits" but the process and its audio/GPU stay alive; test harnesses hang.

**Workaround.** On tvOS, handle the exit request yourself: flush logs and call `exit(code)`. This port ends
the process directly, the same trade it makes after a lost GPU device. Do not rely on the platform loop to
tear the process down.

**Rule.** Own termination. Do not rely on the platform loop's exit condition.

**Evidence.** Verified.

### 3.3 Backgrounding and suspension

**What tvOS does.** The app is suspended when the user leaves it. GPU/audio work must stop; caches may be
reclaimed. There is no persistent background execution for a game.

**Workaround.**
- On `WillSuspend`/`Suspended`: drop movies, suspend animated backdrops, pause audio, release view-only caches.
- On `WillResume`/`Running`: restore lazily.
- Never walk the asset graph on suspend or on a memory warning (§8.4).

**Rule.** Make suspend a first-class state with an explicit reclaim list, not an afterthought.

**Evidence.** Implemented; device validation pending.

### 3.4 No monitor, no screen modes, no `is_visible`

**What tvOS does.** There is no desktop monitor model. `UIScreenMode` is a no-op API; overscan compensation
does not apply; the window has safe-area insets but no status bar; there is no reliable window-visibility API.

**Symptom.**
- A "wait for a monitor entity" loop stalls the first frame.
- Render throttling believes the window is invisible and stops drawing.
- Window-size logic produces a 1600×900 logical window in the middle of a 1920×1080-point screen.

**Workaround.**
- Skip monitor waits on tvOS; take the screen the window is on.
- Exclude tvOS from `is_visible`-based throttling.
- On tvOS, set the window frame to the screen's bounds regardless of the requested size.
- Default the 3-D render height to 1080 and let the present pass upscale to 4K.

**Rule.** Delete desktop display concepts on tvOS: no monitor selection, no video modes, no window resize, no
Alt+Enter/fullscreen toggle. The app is always a full-screen surface.

**Evidence.** Verified in the windowing-layer patch and the display code.

### 3.5 Logging: OSLog alone is invisible to the simulator console

**What tvOS does.** The Apple logging path writes to OSLog. `simctl launch --console-pty` shows the process's
stderr/stdout, not OSLog. A build that logs only to OSLog looks silent.

**Symptom.** A successful run produces an empty console log, so the harness cannot detect a startup failure or a
panic, and `simctl` still reports exit code 0.

**Workaround.** Install both sinks: OSLog for Console.app/device logs, and the normal stderr formatting layer
for the simulator console. Also demote the windowing layer's per-frame diagnostic notes to `trace`: this port
saw ~2,600 `info` and ~3,100 `warn` lines in three minutes (2.1 MB), all formatted on the frame thread.

**Rule.** Log to both sinks, and keep per-frame logging out of `info`/`warn`.

**Evidence.** Verified.

---

## 4. Data, storage, and saves

### 4.1 The bundle is read-only and never purged

**What tvOS does.** The app bundle is immutable at runtime. `Library/Caches` is writable but purgeable.
`Documents` is not a usable user-facing location for a game (and a prior tvOS port reports it as not writable);
there is no file picker.

**Workaround.**
- Immutable assets (game data, fonts, DLC) go in the bundle.
- Settings and saves go in `Library/Caches/<App>`.
- Mirror critical state somewhere purge-resistant (see §4.3).

**Rule.** Classify every file as immutable-bundle or writable-Caches; there is no third category.

**Evidence.** Verified.

### 4.2 Case-sensitive APFS on device, case-insensitive on the Mac

**What tvOS does.** The device's data volume is case-sensitive. The Mac and the Simulator are
case-insensitive by default.

**Symptom.** Assets load in the Simulator and 404 on the TV. A game that lowercases asset requests will miss
every mixed-case extracted file.

**Workaround.**
- Lowercase every staged path.
- Detect collisions: two source names that differ only by case, or a file that becomes a folder's name, are
  fatal at stage time.
- If you rewrite the tree, rewrite every manifest/index/hash that describes it, or integrity checks will call
  the data damaged and content-derived IDs will change.

```text
Stage/GameData/big/...        # all lower-case
Stage/GameData/content.tsv    # rewritten to the new paths
Stage/GameData/setup.json     # content_index.blake3 updated
```

**Rule.** Stage for the target's filesystem, not the build machine's. Verify on device, not in the Simulator.

**Evidence.** Verified on device; collision checks are unit-tested.

### 4.3 Saves in Caches need a mirror

**What tvOS does.** Caches may be purged while the app is closed. `NSUserDefaults` persists but is not meant
for large blobs (roughly 1 MB practical).

**Workaround.**
- Write saves atomically (temp file, sync, rename over the old one).
- After each successful save, compress the save plus its sibling files (ghosts, records) with a system
  compressor (LZFSE via `libcompression` in this port), prefix the original length, and store it in
  `NSUserDefaults` under versioned keys.
- Cap the mirror well below the practical defaults limit (this port: 900 KiB) and refuse/log if exceeded.
- On launch, restore from `NSUserDefaults` when the Caches copy is missing.
- On the host side, back up the save container before every install, and provide a restore command.

```swift
let defaults = UserDefaults.standard
defaults.set(compressedBlob, forKey: "MyGame.Save.v1")
defaults.synchronize()
```

**Rule.** Assume Caches can vanish. Mirror the minimum irreplaceable state into a persistent store, and make
backup/restore part of the install flow.

**Evidence.** Implemented and simulator-tested; device validation pending.

### 4.4 Startup I/O is slower than you think

**What tvOS does.** Storage is slower than a desktop SSD, and directory walks are expensive. A runtime that
stats every indexed file at startup pays for it.

**Symptom.** Long boot before the first frame; a visible stall on the TV that never appears on the Mac.

**Workaround.** Skip or defer full-tree integrity checks on tvOS. Keep the index for content IDs but avoid
statting every file at launch. Load fonts and the front end before optional data.

**Rule.** Profile startup I/O on the device; desktop habits are not free here.

**Evidence.** Observed in the code path; not separately benchmarked.

### 4.5 On-Demand Resources for bulk assets

**What tvOS does.** The app bundle is immutable and has a practical size ceiling (§1.5). Apple's On-Demand
Resources (`NSBundleResourceRequest`) let you partition assets into tagged packs the OS downloads and evicts
independently. `Library/Caches` (the writable home) is purgeable and cannot be relied on.

**Symptom.** A large main bundle is slow to install and hard to keep under limits; assets in Caches vanish
without warning.

**Workaround.**
- Keep the main bundle lean (boot UI, shaders, fallback atlases) and put bulk/scene-scoped assets in tagged
  ODR packs (or a CDN).
- Partition packs by scene/state, <= 64 MB each (well under the 512 MB cap), with an accurate preservation
  priority.
- Bridge ODR to the engine's content registry: a source that requests a pack's tags on
  `NSBundleResourceRequest` (`beginAccessingResourcesWithCompletionHandler`), resolves the pack's
  `NSBundle.resourceURL`, reads content from it, and calls `endAccessingResources` on drop (scene exit).
- Treat ODR requests as latency-bearing: request off the frame loop, and cancel/debounce superseded work when
  navigation is fast.

**Rule.** Design for volatile storage: the main bundle is small and immutable, ODR packs are the bulk, and
anything in Caches may be purged at any time.

**Evidence.** Code-proven in this port: an ODR source (`ssx-content::odr`, Foundation `NSBundleResourceRequest`)
and a staged index (`GameData/Odr/index.tsv`; `data/odr/` at stage time) are wired through `--odr-index`;
device validation pending (needs asset-catalog/asset-pack tags in the Xcode project). See `docs/tvos-flags.md`.

---

## 5. Input

### 5.1 GameController is the only input source

**What tvOS does.** Controllers arrive through `GameController.framework` as `GCController` objects with
`GCExtendedGamepad` (Xbox/DS-style) or `GCMicroGamepad` (Siri Remote) profiles. There is no mouse; there is no
reliable hardware keyboard; there is no touch.

**Symptom.** An input library that only knows desktop HID/evdev/XInput reports "no gamepads" and the game is
unplayable.

**Workaround.** Implement a GameController backend:
- Scan `GCController.controllers()` at startup and on each poll (once a frame).
- Assign sequential device ids, reusing a free slot on reconnect.
- Emit a **Connected** event before any button/axis event for that id.
- Read the current extended-gamepad snapshot and diff it against the previous one; emit changed buttons/axes.
- Do the polling on the main thread (GameController expects it).

**Rule.** Map the platform's controller profiles onto your engine's standard virtual-pad layout once, then keep
all game code device-agnostic.

**Evidence.** Verified.

### 5.2 Bypass the mapping database with standard codes

**What tvOS does.** A controller has no USB vendor/product identity that a desktop mapping database can match.
Guessing a mapping from the device name is fragile.

**Symptom.** Triggers land on the wrong axes; face buttons are swapped; the d-pad is dead.

**Workaround.** Report a **standard virtual pad**:
- Face buttons → South/East/West/North.
- Bumpers → shoulder buttons.
- Triggers → analog trigger axes with `min = 0` (or trigger buttons carrying an axis event).
- D-pad → four d-pad buttons.
- Menu/Options/Home → Start/Select/Mode.
- Stick clicks → thumb buttons.
- Use a nil/zero UUID so the engine applies its default mapping instead of a database lookup.

Do **not** report triggers as Z axes if the game reads trigger buttons; that was the exact failure mode that
killed analog triggers in this project's Linux path.

**Rule.** Define one canonical pad contract and satisfy it from every platform backend.

**Evidence.** Verified; the backend uses `native_ev_codes`-equivalent codes with a nil UUID.

### 5.3 Axis conventions

**What tvOS does.** GameController reports stick-up as positive Y, triggers as 0…1, and floats with system
deadzones.

**Symptom.** Inverted steering, triggers that never reach the threshold, jitter at rest.

**Workaround.**
- Set the Y-axis reversal flag so "up" is positive in your engine.
- Quantize float axes to the engine's integer range so sub-step noise emits no event.
- Keep the game's trigger threshold explicit (this port uses 0.5).
- Check whether your engine applies a deadzone; this game deliberately disables it, so a pad with jitter may
  need your own filter.

**Rule.** Write the conventions down and test every axis and trigger on hardware.

**Evidence.** Verified.

### 5.4 Consume the Menu/B button

**What tvOS does.** The Siri Remote's Menu button and the gamepad's B button normally exit the app. The TV
button on the remote always exits and cannot be intercepted.

**Symptom.** Pressing B in a menu quits the game.

**Workaround.**
- Make the root view controller a `GCEventViewController` with `controllerUserInteractionEnabled = false`.
- Declare `GCSupportsControllerUserInteraction` false in `Info.plist`.
- Accept that the remote's Back no longer leaves the app; the TV button still does.

```swift
final class GameViewController: GCEventViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        controllerUserInteractionEnabled = false
    }
}
```

If your binding generator only exposes the macOS `GCEventViewController` (an `NSViewController` there), declare
the tvOS class yourself; it subclasses `UIViewController`.

**Rule.** Own the Menu/B gesture; decide what "back" means in your game.

**Evidence.** Verified.

### 5.5 The Siri Remote is a micro gamepad — and a `UIPress` source in the Simulator

**What tvOS does.**
- On hardware, the remote enumerates as `GCMicroGamepad` only if the app declares `MicroGamepad` in
  `GCSupportedGameControllers`.
- In the Simulator, the remote's presses arrive as UIKit `UIPress` events, not as a GameController.

**Symptom.** The remote is a pad slot with no values (hardware) or does nothing at all (Simulator).

**Workaround.**
- Declare both profiles:

```xml
<key>GCSupportedGameControllers</key>
<array>
  <dict><key>ProfileName</key><string>ExtendedGamepad</string></dict>
  <dict><key>ProfileName</key><string>MicroGamepad</string></dict>
</array>
<key>GCSupportsControllerUserInteraction</key><false/>
<key>GCSupportsMultipleMicroGamepads</key><false/>
```

- Map the micro gamepad: A → South, Menu → East (B), X → Start, touch surface d-pad → d-pad buttons, touch
  surface axes → left stick.
- In the windowing layer, implement `pressesBegan`/`pressesEnded`/`pressesCancelled` and synthesize the game's
  key events: arrows → d-pad, Select → A, Menu → B, PlayPause → Start.

**Rule.** Support the remote as a first-class fallback, and cover the Simulator's separate delivery path.

**Evidence.** Verified on hardware and Simulator.

### 5.6 The remote has no Start button

**What tvOS does.** The remote's centre button is A. A "Press Start" screen driven only by Start cannot be
passed with the remote.

**Symptom.** The intro is stuck unless a gamepad is connected.

**Workaround.** On the boot/press-start screen only, alias A to Start. Do not do it globally; A already means
"skip movie" on that screen.

**Rule.** Audit every "press the system button" prompt and provide a remote-reachable path.

**Evidence.** Verified.

### 5.7 No keyboard, clipboard, or pointer

**What tvOS does.** The windowing/UI layer has no text input, no clipboard, and no cursor. A physical keyboard
may be paired for the system UI, but your app cannot rely on receiving text.

**Symptom.** Text-entry screens are unreachable; paste shortcuts do nothing; a mouse-driven camera is stuck.

**Workaround.**
- Provide an on-screen keyboard driven by the pad (this game already had one).
- Compile out clipboard and IME paths.
- Make every function reachable by pad; treat keyboard bindings as developer conveniences only.
- Remove mouse/cursor code from the tvOS build.

**Rule.** Pad-only is the correctness bar. Keyboard support is optional and must never be required.

**Evidence.** Verified; the shell gates clipboard/IME/mouse paths.

### 5.8 Native focus engine vs. custom UI

**What tvOS does.** Native tvOS UI navigation is driven by the focus engine (`UIFocusEnvironment`), not touch.
A Metal game drawing its own menus bypasses it entirely.

**Symptom.** If you mix UIKit controls into a game surface, focus behaves unexpectedly; if you draw entirely
yourself, you must draw focus/highlight states yourself.

**Workaround.** Choose one model:
- All-custom UI: implement your own focus/highlight and pad navigation.
- Hybrid: host focusable UIKit views and let the focus engine drive them.

Do not half-adopt the focus engine.

**Rule.** Decide the UI model before building menus; it affects input, layout, and visuals.

**Evidence.** Design consequence, not a bug.

---

## 6. Audio

### 6.1 The desktop audio host is a null host on tvOS

**What tvOS does.** Audio goes through `AVAudioSession` / RemoteIO (CoreAudio). An audio library that selects
hosts by `target_os` may classify tvOS as "unknown" and fall back to a null/silent host.

**Symptom.** The game runs, the mixer consumes data, and nothing is audible. "Failed to start audio" or a null
device in the log.

**Workaround.**
- Treat tvOS like iOS for host selection: compile the CoreAudio/RemoteIO path and exclude the null host.
- Add the `AVAudioSession` binding for tvOS.
- Verify the output device name and stream configuration in a log line; do not assume.

**Rule.** Audio must be an explicit platform port with a probe, not a fallback that silently succeeds.

**Evidence.** Verified in this port's audio dependency.

### 6.2 Disable unused engine audio plugins

**What tvOS does.** Nothing special — but a custom mixer plus a built-in engine audio plugin means two audio
systems and wasted memory/threads.

**Workaround.** Compile the engine's audio plugin out on tvOS (or disable it at runtime) and keep the game's
own mixer.

**Rule.** One audio path per platform.

**Evidence.** Verified.

### 6.3 Suspend stops sound

**What tvOS does.** A suspended app must not keep playing. The system may also reclaim audio resources.

**Workaround.** On suspend: pause/stop the mixer, drop movie audio, and release decoded RAM sound caches.
Re-create or resume on foreground.

**Rule.** Audio lifecycle follows the app lifecycle.

**Evidence.** Implemented.

---

## 7. Rendering and Metal

### 7.1 No BC textures

**What tvOS does.** tvOS 26 Metal does not expose BC texture compression (`supportsBCTextureCompression` is false).
The disc/asset pipeline's DXT/BC data must be decoded or transcoded. On tvOS 27.2 with the A19 (4th-generation
Apple TV 4K), the adapter reported `BC yes, ASTC yes, ASTC HDR yes, timestamp queries yes` — BC is now a capability
to probe, not a constant; keep the runtime feature check and select the format you budget for.

**Symptom.**
- If you upload BC anyway: validation failure or a black/magenta texture.
- If you decode to RGBA8: 4 bytes/texel, and memory explodes. In this port the globe alone was 9.5 MB as BC but
  57.5 MB decoded; one tutorial level's upload was 339 MiB, and the uncapped RGBA path crossed the kill
  threshold.

**Workaround.** Transcode to **ASTC LDR**:
- Prebake ASTC on the build machine; ship a cache.
- At runtime, select the compressed target from the adapter: BC if supported (desktop) → ASTC LDR if supported
  (tvOS) → RGBA8 fallback.
- Never upload a format the adapter does not report.
- Provide an override to force RGBA8 for A/B debugging.

**Rule.** Treat GPU texture format as a per-platform capability, not a build constant.

**Evidence.** Verified: the device log reports `BC textures NO`; the ASTC path is implemented and the memory
gate is pending the device run.

### 7.2 Prebake ASTC on the host

**What tvOS does.** There is no reason to ship an encoder in the app: encoding is CPU-heavy, power-hungry, and
adds first-load latency. Apple's guidance is to optimize bundled assets for the display.

**Workaround.**
- Run an ASTC encoder (`astcenc` or a library wrapper) on the Mac during staging.
- Encode only textures above a threshold: this port uses "larger side > 256 px" or "decoded mip chain >
  256 KiB".
- Skip cubes and volumes initially; they need face/volume-aware chains.
- Cap the prebaked chain at a higher side than the runtime cap (e.g. 1024 prebaked, 512 runtime) so the cap can
  be raised later without re-staging.
- Store entries in a content-addressed cache keyed by source hash + GPU format + texture kind + shapes +
  encoder identity, with a checksum trailer.
- Write an index the runtime reads; skip unchanged entries on re-stage.

**Rule.** Do expensive asset work at build time, on the host, with a cache key that includes the encoder
version.

**Evidence.** Implemented; the encoder is ARM astcenc, driven from the host bundler in this port.

### 7.3 Block sizes and alignment

**What tvOS/Metal does.** ASTC blocks are 16 bytes. Rates:

| Block | Bytes / pixel | vs RGBA8 | Use |
|---|---|---|---|
| 4×4 | 1.00 | 4× smaller | UI, text, alpha, normals that need quality |
| 5×5 | 0.64 | 6.25× smaller | Normals |
| 6×6 | 0.444 | 9× smaller | Colour, data |
| 8×8 | 0.25 | 16× smaller | Fallback when alignment demands it |

**Symptom.** The GPU API rejects compressed textures whose dimensions are not multiples of the block size;
visual artifacts on normals or UI text.

**Workaround.**
- Per kind: colour 6×6 sRGB, normals 5×5 linear, data 6×6 linear, front-end/UI 4×4 linear (text and alpha
  crispness).
- If the base dimensions are not multiples of the desired block, fall back to a block that fits (8×8 for
  colour/data, 4×4 for normals, or 4×4 generally), else leave the texture on the RGBA path.
- For two-channel normals, encode X/Y, zero B, set A=255, reconstruct Z in the shader rather than spending
  precision on a constant channel.
- Store the block/channel in the cache entry and upload exactly that format, so sRGB vs linear semantics do not
  drift.

**Rule.** Pick block sizes per content type, validate alignment, and keep an uncompressed escape hatch.

**Evidence.** Implemented and unit-tested.

### 7.4 Do not request unsupported Metal features

**What tvOS does.** Metal (and the engine's API layer over it) exposes a feature set. Requesting a feature the
adapter does not report fails device creation or traps. tvOS notably lacks
`ADDRESS_MODE_CLAMP_TO_BORDER`; it has `POLYGON_MODE_LINE`.

**Symptom.** Startup panic in `request_device`, before the first frame.

**Workaround.**
- Build the requested feature set from the adapter's reported features.
- For border address mode, map it to `ClampToEdge` on tvOS and accept the visual difference; if it is visible,
  emulate border sampling in the shader (transparent black) instead of requesting the feature.
- Keep line polygon mode: it is supported.

**Rule.** Feature negotiation is mandatory; sampler address modes are a capability, not a constant.

**Evidence.** Verified; the port drops the feature and maps mode 6 to clamp-to-edge. The startup GPU line also
reports BC, ASTC, ASTC HDR and adapter-specific-format support, so the compressed-texture path is auditable.

### 7.5 Bindless slab limit

**What tvOS does.** Apple GPUs report a bindless argument-buffer/slab limit of 64 (the same class of limit as
macOS/iOS).

**Symptom.** Bindless materials fail validation or render incorrectly when a descriptor set exceeds the slab.

**Workaround.** Extend the Apple-specific bindless limit handling to tvOS in your renderer.

**Rule.** Audit every "Apple" or "iOS" renderer limit and decide whether tvOS needs it too.

**Evidence.** Verified.

### 7.6 Darwin open-file limit

**What tvOS does.** The Darwin kernel's file-descriptor limit is low; a renderer that opens many asset files
at once must throttle.

**Workaround.** Cap concurrent open files (this port uses 128, the kernel limit divided by two) with a
semaphore.

**Rule.** Treat open-file counts as a scarce resource on Apple platforms.

**Evidence.** Verified.

### 7.7 The magenta drawable

**What tvOS does.** Metal can present an uninitialized drawable as magenta (the same workaround exists for
macOS/iOS).

**Symptom.** Full-screen magenta flashes/frames.

**Workaround.** Clear the drawable in the upscaling/present pass before use.

**Rule.** Initialize every drawable you present.

**Evidence.** Verified.

### 7.8 Cube `textureSampleGrad` needs a cube gradient helper

**What tvOS does.** The Metal compiler rejects `metal::gradient2d(float3, float3)`. A shader translator that
emits `gradient2d` for every `textureSampleGrad` breaks cube sampling. This port hit it on a newer Metal
compiler (the tvOS 27 toolchain) with a PBR environment reflection: the pipeline failed to build and the level
drew nothing.

**Symptom.** Pipeline creation error ("no known conversion from 'float3' to 'float2'"), a black level, while
the menus (other pipelines) still work.

**Workaround.** Emit `gradientcube` for `ImageDimension::Cube`, `gradient3d` for 3D, and `gradient2d`
otherwise.

**Rule.** Shader translation is part of the port. Compile and run every pipeline variant on device.

**Evidence.** Verified; vendored shader-compiler patch.

### 7.9 Surface creation must stay on the main thread

**What tvOS does.** UIKit/Metal layer creation must run on the main thread. An engine that creates surfaces
from a worker thread can work on desktop and fail on iOS/tvOS.

**Workaround.** Add the Apple/tvOS marker that keeps surface creation on the main thread (this port's renderer
already had the iOS variant; tvOS needed the same gate).

**Rule.** Audit thread assumptions in the renderer's window/surface path.

**Evidence.** Verified.

### 7.10 There is no reliable window visibility

**What tvOS does.** Unlike desktop, there is no dependable "is this window visible/focused" signal.

**Workaround.** Exclude tvOS from visibility-based render throttling; render continuously (subject to your own
frame cap).

**Rule.** Do not throttle a console app based on desktop visibility APIs.

**Evidence.** Verified.

### 7.11 Render at 1080p, present at 4K

**What tvOS does.** An Apple TV 4K presents a 3840×2160 surface, but a 1080p game can render at 1920×1080 and
upscale in the present pass. Every pass is ~4× cheaper at 1080p.

**Workaround.** Default the 3-D render height to 1080 on tvOS; let the present pass upscale. Keep a settings
override.

**Rule.** Separate render resolution from display resolution from day one.

**Evidence.** Verified.

### 7.12 Frame pacing without a monitor

**What tvOS does.** A frame limiter that asks the window for its monitor refresh rate finds no monitor and
paces nothing. This port free-ran at 47–71 fps in the Simulator until it was replaced with a fixed cap (60, or
120 on newer hardware, with an override).

**Workaround.** Use FIFO as the sole pacer: the frame limiter's winit wait is dropped on tvOS while the present mode
waits for refresh (`pace.rs`), and `bevy_framepace` is no longer built in. For deterministic delivery under load,
present with a minimum frame interval (`presentDrawable:afterMinimumDuration:` — this port exposes it through
`SSX_PRESENT_MIN_MS`, see `docs/tvos-flags.md`), and keep vsync on (the drawable's display-sync flag is enabled
for FIFO present modes). GPU time comes from `MTLCommandBuffer.GPUStartTime`/`GPUEndTime` completion handlers
(`wgpu-hal` T55, whole-frame; Metal has no timestamp queries inside encoders) and appears in `perf.tsv` and the
overlay's `Detailed` view.

**Rule.** Never derive pacing from a display API that does not exist on the target.

**Evidence.** Verified (fixed cap); present-interval hook code-proven in this port, device measurement pending.

### 7.13 The Simulator is a performance trap

**What tvOS Simulator does.** It is a host-side renderer, not an Apple GPU. Screenshots and video capture are
4K readbacks/encodes that cost the very frames you are measuring; a single 4K screenshot can be a multi-second
hitch.

**Workaround.**
- For measurements, run the Simulator at the newest Apple TV 4K generation's **1080p variant** when available;
  a 4K window only adds present cost.
- Do not take screenshots or record video in a performance run; use console logs, perf tables, and a separate
  capture run.
- Treat Simulator fps as a smoke signal, not a frame budget.

**Rule.** Separate correctness runs (screenshots/video) from measurement runs.

**Evidence.** Verified; the harness deliberately records no video.

### 7.14 Pipeline creation happens at runtime

**What tvOS does.** Metal compiles render/compute pipelines when they are created. Creating many of them during
gameplay shows up as hitches; there is no desktop-style disk pipeline cache in a plain app.

**Workaround.**
- Create all pipelines for a level while it loads, not on first use.
- Warm up one frame of each material before revealing the scene.
- If startup time matters, reduce variant count (fewer material permutations) rather than compiling on demand.

**Rule.** Treat pipeline creation as loading work, and budget it.

**Evidence.** Code-proven in this port: shaders compile at runtime and no pipeline cache is written.

### 7.15 Texture storage modes, GPU optimization, and CPU copies

**What Metal does (Apple silicon, unified memory).** There is no `.managed` storage; only `.private`,
`.shared`, and `.memoryless`. A `.private` texture is twiddled/losslessly compressed for sampling on first use
(implicit optimization). `allowGPUOptimizedContents = false` opts out; `optimizeContentsForGPUAccess:` requests
GPU-access optimization explicitly. A drawable used only as a render attachment should stay `framebufferOnly`.
Transient depth/stencil attachments should be `.memoryless` with `StoreOp::Discard`, so tile data never spills to
system RAM. On unified memory the CPU copy (`Image.data`) and the `MTLTexture` share the same physical pool, so a
texture that keeps both is stored twice.

**Symptom.** A texture still counts against the footprint after upload; twiddle/compression overhead on textures
rewritten every frame; transient attachments spilling tile memory to RAM (bandwidth).

**Workaround.**
- Mark GPU-only textures render-world-only (`RENDER_WORLD`) so the CPU pixel buffer is released after upload;
  keep the CPU copy only for textures the CPU mutates every frame (video) or reads back (screenshots).
- Request only the usage flags a texture needs (render attachment + sampled, no stray copy flags); keep
  `framebufferOnly` true on the swapchain when the drawable is not sampled or copied.
- For textures rewritten by the CPU every frame, A/B `allowGPUOptimizedContents = false` (this port:
  `SSX_GPU_OPTIMIZED_CONTENTS=0`); for CPU-populated `.private` textures read repeatedly by the GPU, an explicit
  `optimizeContentsForGPUAccess:` blit is available (this port: `SSX_OPTIMIZE_GPU_TEXTURES=1`).
- Use `.memoryless` + `StoreOp::Discard` for transient depth/stencil attachments (a discarded,
  render-attachment-only transient is memoryless).
- Verify with the Metal Debugger attachment inspector and the footprint logs.

**Rule.** On unified memory, store the texture once: pick storage mode and usage per texture, and drop CPU copies
after upload.

**Evidence.** Code-proven in this port (render-world-only static UI textures; startup GPU log reports ASTC /
ASTC HDR / adapter-specific-format support; `framebufferOnly` and display-sync already set by the API layer for a
render-attachment surface); GPU-optimization and optimize-blit toggles pending device measurement. See
`docs/tvos-flags.md`.

### 7.16 HDR/EDR output, MetalFX upscaling and frame interpolation

**What tvOS 27 does.** `CAMetalLayer` presents extended-linear content in Display P3 (`UIScreen.currentEDRHeadroom`
reports the headroom; `CALayer.preferredDynamicRange` is the tvOS 26+ opt-in) and `AVDisplayManager` switches the TV
to an HDR mode for a 1920×1080 PQ/BT.2020 HEVC criterion (a hint; the display criterion requires Match Content). The
drawable itself is 1920×1080 (patched winit T59 sets the view's `contentScaleFactor` to 1) so the TV performs the 4K
upscale and the renderer never targets 3840×2160. MetalFX (`MTLFXTemporalScaler`, `MTLFXFrameInterpolator`) is
available from tvOS 27.2 (`supportsDevice:` gates it per device); there is still no timestamp query inside encoders,
but `MTLCommandBuffer.GPUStartTime`/`GPUEndTime` give a whole-frame GPU time.

**Workaround / architecture (code-proven, device pending).**
- **Surface and color space (`bevy_render` T57, `wgpu-hal` T56):** tvOS with EDR enabled prefers `Rgba16Float` and
  `ExtendedDisplayP3` (mapped to `kCGColorSpaceExtendedLinearDisplayP3`, not the nonlinear constant) and falls back to
  `ExtendedSrgbLinear`. `display_hdr_info` reports the cached headroom atomic; `acquire_texture` waits briefly while
  `isDisplayModeSwitchInProgress`. `hdr.m` sets the HDR display criterion and forwards headroom/switch state to Rust.
- **Display mapper (`render/post/edr.wesl`):** the SSX code-space chain (Hable, LUT, hooks, FXAA) stays unchanged; the
  final composite scales the SDR base by `paper_white`, adds the headroom shoulder derived from the pre-Hable scene in
  linear Display P3, and writes >1.0 values to the `Rgba16Float` target. `post_downsample`/`post_bloom` clamp radiance
  to 64. The isolated linear `Rgba16Float` UI target (`SSX_HDR_UI`) composites over the scene; the 2-D front end,
  movie and globe cameras run through the `edr_encode` pass before the UI composite.
- **GPU timing (T55):** `Queue::submit` attaches an `MTLCommandBuffer` completion handler that folds `GPUStartTime` /
  `GPUEndTime` into a lock-free earliest-start / latest-end pair; the drained value is their span
  (`max(GPUEndTime) − min(GPUStartTime)`, Apple's recommended whole-frame GPU interval — command buffers on one queue
  overlap, so summing their durations overcounts). `perf.tsv` and the perf overlay show that number (per-pass splits
  stay 0). The benchmark report distinguishes "measured (whole-frame completion)".
- **MetalFX (PR-3):** `Engine/platform/apple/src/framegen.m` wraps the descriptors/scaler/interpolator (runtime
  availability + `supportsDevice:`), weak-linked on the device SDK only (`-weak_framework MetalFX`); the Simulator SDK
  has no MetalFX framework, so the bridge compiles as an unsupported no-op there (verified: the simulator startup log
  reports temporal scaler false, frame interpolator false, and `SSX_UPSCALE=metalfx` resolves `requested metalfx ->
  active off`). `render/framegen.rs` probes support at RenderStartup, requests fallback to `off` until the probe and
  EDR are present, and keeps the SDR 60 Hz path as the fallback; a failed scaler creation also drops the mode back.
  `MotionVectorPrepass` is added to the level camera only when the resolved mode is MetalFX, and the
  terrain/object/character prepass fragments write velocity with Bevy's `calculate_motion_vector` (Bevy stores
  `current − previous` UV delta; the render path flips the sign and scales by the input size for MetalFX's pixel
  delta convention); the interpolator's jitter is converted to MetalFX's image-space pixel shift. The renderer caps
  presentation at 1080p and lets the TV upscale to 4K: winit T59 makes the window and drawable 1920x1080, `hdr.m`
  requests a 1920x1080 HEVC PQ/BT.2020 60 Hz display criterion (a hint), and `render_scale` keeps the scene/output at
  1080p (only the MetalFX path may drop to 900p under the governor and MetalFX-upscale back to 1080p). `metalfx` is
  the tvOS default: at native 1080p `MetalFxSizes.active` is false (no scaler, scene capture, isolated UI or present
  camera; the level camera renders the window directly like `off`), and the MetalFX path activates only for the
  governor's 900p fallback (or frame interpolation); `FrameGenPlugin`'s follow systems run after
  `render_scale::follow` so the retarget and camera handoff happen in one frame. `SSX_UPSCALE=metalfx-fg` runs frame
  interpolation at the current render resolution: the interpolator follows
  Apple's sample contract (`requiresPrevColorTexture` YES with explicit ping-pong `prevColorTexture` over two real
  1080p slots; descriptor input = depth/motion render size, output = 1080p), so at native 1080p it runs without a
  temporal scaler and a 900p fallback runs the temporal scaler (900→1080) for real frames and the interpolator
  (depth/motion 900 → output 1080) for the interpolated frame, with no spatial scaler. Heavy and light ticks
  alternate deterministically (30 Hz render / 60 Hz present, independent of `Time<Fixed>`); each heavy encode pushes
  `[interpolated, real]` to a present queue and the 60 Hz `MetalFxPresentCamera` pass consumes one frame per tick
  and composites it with the isolated UI and `ScreenFade` (`render/post/metalfx_present.wgsl`). A slow frame does not
  reset history: resets happen only on cuts, the first frame and resizes. Paused games render real frames without
  interpolation. The encoder logs `framegen:` lines with scaler/texture dimensions, upscale on/off, reset reason,
  combined raw MetalFX GPU time and the selected present source, and simulator runs verify the unsupported fallback
  (`requested metalfx-fg -> active off`).
- **Scene capture:** the finished post composite is copied into a dedicated 1080p `Rgba16Float` target
  (`ssx_metalfx_scene`) in `post_rest`, before the UI and present cameras run. Those cameras share the window's main
  textures with the level camera, so presenting the composite/fade (for example the level-start white fade) overwrote
  the texture that `post_rest` handed to MetalFX, feeding the presented image back into MetalFX and latching a white
  frame. MetalFX now reads the private capture copy (temporal scaler and frame interpolator both).
- **Instrumentation:** wgpu labels its scene/present command buffers and encoders; the raw MetalFX path labels its
  command buffers (`ssx_framegen_frame`, `ssx_framegen_temporal`, `ssx_framegen_real`, `ssx_framegen_interp`,
  `ssx_framegen_copy_real`). `SSX_FRAMEGEN_TSV` / `SSX_FRAMEGEN_PROFILE` split the raw work into per-stage labeled
  command buffers with completion handlers and write a per-frame TSV (presented source, heavy tick, drawable/render
  sizes, present interval, drawable acquire wait, encode/present CPU ms, wgpu GPU ms, raw MetalFX GPU ms, reset
  reason, per-stage GPU ms). `SSX_METAL_CAPTURE` captures a `.gputrace` from `SSX_METAL_CAPTURE_FRAME` for
  `SSX_METAL_CAPTURE_FRAMES` frames (the app also needs `MTL_CAPTURE_ENABLED=1`; without it Metal reports `Capture
  layer is not inserted`); `SSX_METAL_HUD=1` puts `MetalHudEnabled` into the built Info.plist, or the app can take
  `MTL_HUD_ENABLED=1 MTL_HUD_LOG_ENABLED=1 MTL_HUD_ENCODER_TIMING_ENABLED=1` at launch. Device checks on 2026-12-26:
  `MTL_HUD_LOG_ENABLED=1` prints the `metal-HUD:` frame-interval/GPU series; xctrace Metal System Trace shows the
  temporal scaler phases at roughly pre 0.9 ms + mid 2.0 ms + post 1.9 ms per frame (about 4.7 ms total) versus the
  main opaque pass ~1.2 ms; `SSX_METAL_CAPTURE` with `MTL_CAPTURE_ENABLED=1` wrote a 12-frame `.gputrace` whose
  decoded 1920×1080 outputs are valid scene images (not white).
- **Thermals / dynamic resolution (PR-5):** `main.m` observes `NSProcessInfoThermalStateDidChangeNotification`;
  `render/thermal.rs` defaults to `govern` (use `SSX_THERMAL=log` for diagnostics, `off` to disable). A 3 s warmup
  after each level load ignores the load hitch and single outliers. Sustained hot conditions (`Serious`/`Critical`,
  smoothed frame time > 18 ms for 1 s, GPU > 22 ms, or at least 3 of the last 120 raw frames missing a 60 Hz interval
  — a frame over 20 ms, so repeated 33 ms frames count even when the smoothed time stays below 18 ms) multiply
  particles first (0.65), then — only when the MetalFX
  temporal scaler is available — drop the render from 1080p to 900p (jumping straight to 900p above 24 ms/frame) and
  restore in reverse after 3 s cool (frame < 16.8 ms, GPU < 18 ms). `perf.tsv` carries `thermal` and `render_h`
  (the actual rendered height, published by the display path as `ActiveRenderHeight`); the detailed overlay adds a
  `thermal <state> · <height>p` line. MetalFX encode skips a job whose scaler/interpolator size key no longer matches
  the target, so a resolution transition cannot feed mismatched textures. On the device the 900p ride's GPU p95 was
  17.6–18.8 ms with occasional frames over 18 ms, resetting the 3 s cool timer, so recovery to 1080p was not observed
  during the ride (the fallback holds 900p without oscillating; recovery is unit-tested and `SSX_THERMAL_FORCE=900`
  deliberately ignores recovery).
- **900p fallback retarget:** when the governor steps to 900p, the level camera switches to the 1600×900 `RenderScale`
  image and `MetalFxGpu.scene` resizes to match, while the isolated `MetalFxUiCamera` stays on the 1080p window target
  so the UI is not rendered at 900p. `render_scale::follow` marks each retargeted camera's `Projection` changed in
  the same frame so Bevy's `camera_system` refreshes its target size immediately; without that the UI camera kept
  the old 1080p target size for one frame while its main texture was shared with the level camera's 900p target,
  and the Core2d pass paired a 1600×900 color attachment with a 1920×1080 depth attachment (wgpu validation error on
  the transition).
- **Native-path gating:** MetalFX can be selected (`SSX_UPSCALE=metalfx`) while the scene renders at the native output
  size, where `MetalFxSizes.active` is false and no scaler/present camera runs. The HDR UI pass, screen-fade pass and
  `MotionVectorPrepass` now gate on `MetalFxSizes::active(mode, sizes)` instead of `UpscaleMode::is_metalfx()`, so the
  native tvOS 1080p and macOS desktop-fullscreen paths composite UI and fades normally and skip the unused prepass.
- **Screenshots, EDR and world check:** the window texture is linear Display P3 scaled by `paper_white`; the screenshot
  observer now converts `Rgba16Float` captures back through the inverse Display P3 matrix, divides by `paper_white` and
  applies the sRGB transfer function before building the 8-bit PNG (previously the raw linear values were written and
  every capture looked near-black, making the centre-region world check fail). Ride shots taken while the NIS sets
  `BLN_DisableWorldRender` are not world-checked (a dark cinematic is expected); the gameplay shots pass the check.
  The heightfield's periodic `contact false` log appears only during the NIS and in air; it stamps normally (`contact
  true`) as soon as the rider lands.
- **Device validation (2026-12-24..26):** the A–E matrix ran with `--autoplay` (real riding). At native 1080p with the
  governor off, a steady ride stayed at `render_h=1080` for 24 windows (8 at 120 frames/2 s, 14 at ≥119, p99 33 ms in
  10 windows; GPU p95 17.6–18.8 ms), so the occasional missed vsync is GPU-limited. The default tvOS `metalfx` run
  stepped to 900p before the steady windows (20 ride windows: 18 at 120, one at 119, first transition window 105;
  16.68 ms avg, p95 ≤16.88 ms, GPU 13.65–16.48 ms, exit 0). `metalfx-fg` is net-negative on this device at both
  1080p and 900p (25/23.6 ms average frame; raw MetalFX GPU ~17 ms under load), staying opt-in; its 900p path
  (1600×900→1920×1080 scaler + interpolator) runs cleanly with alternating real/interpolated frames and only the
  startup resets. Back-to-back runs drive the Apple TV into `Serious`/`Critical` thermal state; those runs are
  recorded in `perf.tsv`'s `thermal` column and are slower for every mode.
- **Metal validation, profiles and macOS smoke:** launching with `MTL_DEBUG_LAYER=1` and `MTL_SHADER_VALIDATION=1`
  (report to stderr) logged both validation layers enabled and surfaced 194 reports of `Invalid Metal usage: INF or
  NAN detected in interpolant 'world_tangent'` on `pbr_opaque_mesh_pipeline` during ~4 s of the ride. Game meshes
  (rock boulders, helicopter, bots) carry zero xyz tangents with a non-zero sign, which bypassed Bevy's
  `any(vertex_tangent != vec4(0))` guard and hit `normalize(0)`; `77f145b` sanitizes zero/non-finite tangents to the
  all-zero vec4 and unit-tests it. Global validation raised footprint to ~1.98 GiB / 46–115 MiB headroom and ended in
  signal 9 from memory pressure (no ProjectAvalanche JetsamEvent; normal runs have no memory warnings or Jetsam); use
  `MTL_SHADER_VALIDATION_DEFAULT_STATE=none` + `MTL_SHADER_VALIDATION_ENABLE_PIPELINES=pbr_opaque_mesh_pipeline` for a
  lower-memory re-check (device re-run pending the Apple TV reconnecting on the new subnet). A steady 8 s native-1080p
  Time Profiler trace shows no CPU bottleneck (render thread ~1.38 s/8 s, snow tracks ~0.2 s/8 s total, audio mixer
  ~0.8 s/8 s); GPU whole-frame spikes align with the missed frames. The native macOS app rebuilt and ran `metalfx`
  autoplay rides with EDR headroom 1.2/16.0, MetalFX support, the 2992×1878 fullscreen native path (no scaler/present),
  no render errors, and a clean exit; a `metalfx-fg` 900p run recorded 1099 frames on the real clock and adjacent
  real↔interpolated MAD was balanced (medians 5.09 vs 4.91, p95 15.8 vs 15.3, no one-sided spikes; only the four
  startup resets; ~20% repeated slots from capture jitter). macOS still defaults `SSX_UPSCALE=off` and fullscreen
  display resolution (`--window 1920x1080`, `--render-height` available).
- **Budget matrix:** see the merged plan's §9 and `docs/tvos-flags.md`; output is capped at 1080p (the TV upscales to
  4K), with 900p only as the governor fallback.

**Rule.** Gate HDR/MetalFX on runtime capability and keep the SDR 60 Hz path as both default and fallback; measure the
`phys_footprint` ceiling on the device before flipping any opt-in default.

---

## 8. Memory

### 8.1 Measure the footprint the system kills on

**What tvOS does.** The kill decision uses `phys_footprint`, not RSS.

**Workaround.** Read it directly:

```c
task_vm_info_data_t info;
mach_msg_type_number_t count = TASK_VM_INFO_COUNT;
task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&info, &count);
// info.phys_footprint, info.limit_bytes_remaining
os_proc_available_memory(); // 0 when no limit applies
```

Log it at startup, after each level load, at suspend/resume, on a memory warning, and at exit. Also log
`internal`, `compressed`, `external`, `ledger_tag_graphics_footprint` and `limit_bytes_remaining` so dirty
(anonymous + compressed + graphics) is separated from clean file-backed pages (§16.2).

**Rule.** Instrument the metric the platform acts on, with milestone labels.

**Evidence.** Verified; logged at every milestone.

### 8.2 Receive both memory-warning paths

**What tvOS does.** UIKit can deliver a warning through the application delegate **and** a notification, for
the same event.

**Workaround.** Install both (§2.3), route them into one lock-free atomic, and coalesce them in the next
frame into one handled warning. The callback must only touch atomics so background decode threads see the
tighter budget immediately.

**Rule.** The warning hook is an interrupt: no allocation, no locks, no asset walking.

**Evidence.** Verified; unit-tested coalescing.

### 8.3 Tighten budgets immediately, not next frame

**What tvOS does.** Nothing specific — but background decode/upload work can allocate between the warning and
your next update.

**Workaround.** Have the warning hook atomically:
- lower the texture decode cap (this port: 512 → 256),
- lower the upload budget (8 MiB/frame → 2 MiB/frame),
- lower the in-flight decode budget (256 MiB → 4 MiB),
so workers already running see the conservative policy.

**Rule.** Budgets are atomics read by workers, not settings read once at startup.

**Evidence.** Verified.

### 8.4 Reclaim from a fixed list, never by walking the graph

**What tvOS does.** Apple's guidance: release references to unused objects; do not scan the heap or the scene
graph. Touching everything pulls cold pages back in and makes pressure worse.

**Workaround.** Keep a short, explicit reclaim list:
- decoded UI images and work-ahead caches (the current frame re-decodes what it draws),
- mid-ground/globe assets when off the globe,
- post-processing LUTs and transient colour cubes,
- decoded RAM sound cache (sounds re-decode on demand),
- pending prefetch/upload queues.

Never iterate `Assets<Image>` or entities on a warning. If a level load is in progress, drop prefetch rather
than break the load.

**Rule.** Memory pressure handling is a bounded list of caches, each with a re-decode path.

**Evidence.** Implemented; the response logs bytes released.

### 8.5 Prefer clean, file-backed pages for large media

**What tvOS does.** Anonymous pages count against the footprint and are not reclaimable without swap. Clean
file-backed pages are reclaimable.

**Workaround.** Map large read-only media (movies, big blobs) with `mmap` (`memmap2`/`NSData` with
`.mappedIfSafe`) instead of reading into an `Arc<Vec<u8>>`. Keep the mapped file immutable for the app's life. For large mutable CPU heaps, map an unlinked temp file
with `MAP_SHARED` instead (`MAP_PRIVATE`/copy-on-write makes pages anonymous and dirty; §16.4).

**Rule.** For large immutable media, map the file; do not copy it into anonymous memory.

**Evidence.** Verified; the movie path maps the file read-only.

### 8.6 Cap decoded texture size

**What tvOS does.** Without BC, a 2048² texture is 16 MiB decoded (plus mips). A level's worth crosses the
limit quickly.

**Workaround.** A runtime cap on the maximum texture side: default 512 on tvOS, tightened to 256 on a warning,
disabled on desktop. Make it an atomic so it can change at runtime; allow an environment override. Prebake at
1024 so raising the cap later needs no re-stage.

**Rule.** A decode cap is a safety net, not the primary fix — pair it with compressed textures.

**Evidence.** Verified.

### 8.7 Bound decode and upload concurrency

**What tvOS does.** Nothing specific — but one thread per texture plus a full RGBA chain multiplies peak
memory.

**Workaround.**
- Estimate each job's peak as ~2× its RGBA level-0 size; admit jobs against an in-flight byte budget.
- Cap worker count by CPU count too.
- Pace uploads into the GPU asset store (8 MiB/frame normal, 2 MiB/frame tight).
- Avoid transient copies (share one byte-swapped source buffer between block and RGBA extraction; consume
  block vectors instead of re-concatenating).
- Cancel superseded work-ahead decodes (fast scrolling, rapid view changes): tell a background pre-decode or
  pre-parse worker to stop when its view is replaced, instead of letting it finish its list.

**Rule.** Peak memory is concurrency × per-job peak; budget it explicitly.

**Evidence.** Implemented; the UI work-ahead worker cancels when superseded.

### 8.8 Do not add `NSPurgeableData` speculatively

**What tvOS does.** `NSPurgeableData` lets the system discard pages, but it requires begin/end access discipline
and a re-decode path on false access. Apple warns against combining it with `NSCache` or graph scans. The Metal equivalent for textures and
buffers is `MTLResource.setPurgeableState(_:)` (`.volatile`/`.empty`, §16.6).

**Workaround.** Defer it until measurement shows session-long CPU buffers still matter after compressed
textures and eviction. If you use it, wrap only specific caches behind a tvOS-only abstraction, with a
deterministic re-decode path.

**Rule.** Measure first; purgeability is a scalpel, not a strategy.

**Evidence.** Deferred by decision in this port.

### 8.9 Provide a deterministic warning trigger

**What tvOS does.** You cannot create real memory pressure on the Simulator, and Device Hub's "Simulate Memory
Warning" is manual.

**Workaround.** An environment variable (`MYGAME_TEST_MEMORY_WARNING_AT=<seconds>` or `=1`) calls the same hook
as UIKit. Log one handled warning with footprint and bytes released, and keep playing.

**Rule.** Every rare platform event needs a deterministic test hook.

**Evidence.** Verified.

### 8.10 Prove which binary is running

**What tvOS does.** Nothing — but devicectl/Xcode installs can drift, and a fixed build may never reach the TV
(this happened here: the cap build was never installed).

**Workaround.** Log a build marker and expected capability line at startup (e.g. `textures: <tag> target ASTC
6x6 srgb; cap 512`). Check the installed bundle id against the build. Keep the marker in the binary, not in a
resource.

**Rule.** Every device test starts by proving the binary and its configuration.

**Evidence.** Verified.

### 8.11 Decode images at display size, not source size

**What tvOS does.** A full-resolution PNG/JPEG decode allocates `width × height × 4` bytes even when the image
is drawn small, and the decoded copy can outlive the frame.

**Workaround.** Decode thumbnails at the largest size you draw (`CGImageSourceCreateThumbnailAtIndex` with
`kCGImageSourceThumbnailMaxPixelSize`), or pre-scale at build time. Keep the engine's own decoders for desktop
formats that tvOS never loads; this port's base game has no PNG/JPEG at runtime because mods are off.

**Rule.** Never decode an image larger than the largest size you draw.

**Evidence.** Guidance; not exercised by this port's shipped tvOS path.

### 8.12 Release CPU texture copies after upload

**What unified memory does.** A decoded `Image`'s CPU buffer and its GPU texture occupy the same physical
memory; keeping both doubles the texture's footprint.

**Workaround.** Set static GPU-only textures to render-world-only usage so the CPU buffer is dropped after
upload (`RenderAssetUsages::RENDER_WORLD`); keep the CPU copy only when the CPU mutates the texture every frame
(video) or reads it back (screenshots). In this port the globe's still backdrop and the render-scale present
target were switched this way; the GPU-only asset store already keeps `RENDER_WORLD` on terrain/object textures.
A `RenderTarget::Image` still works with `RENDER_WORLD`: the CPU pixel data is dropped, but the `Image` entry (and
its size) stays resolvable.

**Rule.** After a texture is uploaded, it should exist once, not twice.

**Evidence.** Code-proven; peak-footprint delta pending the device measurement.

---

## 9. Build, packaging, signing, distribution

### 9.1 Host-side bundler, not an on-device launcher

**What tvOS does.** There is no terminal, no file picker, no writable staging area large enough for a desktop
launcher flow, and no place to run an extractor over a multi-GB source.

**Workaround.** Do all setup on the Mac:
1. Extract/convert the source data.
2. Stage it (lowercase, rewrite manifests, install DLC, prebake textures).
3. Generate the Xcode project, build the static library, build the `.app`.
4. Archive/export the IPA, install via `devicectl`, capture logs and crash logs, back up/restore saves.

One command should chain the steps; each step should also be independently runnable.

**Rule.** The device gets a finished, immutable bundle. All preparation is host-side.

**Dev loop.** The full bundle is the distribution/standalone shape; the day-to-day loop keeps the bulk off the app:
`dev-data` serves `Stage/GameData` over the local network with a BLAKE3 manifest, and `dev` renders the project
without the `GameData` folder reference, writes `devdata.json` pointing at the server, signs a `~125 MB` `.app`
with `xcodebuild build`, and installs that directory directly with `devicectl install app`. On launch the app
mirrors the manifest into `Library/Caches/ProjectAvalanche/DevData`, downloading only changed files, and points
`--big-root` / `--dlc-root` / `--tu-root` / `--odr-index` at it (`Engine/apps/game/src/devdata.rs`). No archive
copy, `-exportArchive`, or multi-GB IPA upload; direct installs pass `DEBUG_INFORMATION_FORMAT=dwarf` to skip dSYM.

**Evidence.** Verified; this is the port's `tvos-bundler` design. The dev loop's host tests cover the manifest,
sync diff, hash verification and template rendering; device timings are recorded at the device gate.

### 9.2 Build targets and toolchain

**What tvOS needs.**
- Rust (or your toolchain) targets `aarch64-apple-tvos` and `aarch64-apple-tvos-sim`. In Rust these are Tier 2:
  rustup-installable on stable, no `build-std`.
- A pinned toolchain that includes both targets.
- arm64 only; no bitcode.

**Workaround.** Pin the toolchain, add both targets, and cross-check with a `clippy --target
aarch64-apple-tvos-sim` (or equivalent) in CI. No game data or device is needed for that check.

**Rule.** Keep the cross-target check in CI; it catches cfg drift long before a device run.

**Evidence.** Verified.

### 9.3 Patch dependencies, do not fork the world

**What tvOS does.** Many cross-platform libraries gate Apple support on `target_os = "ios"` (or only list
`macos`). tvOS hits `compile_error!`, missing modules, or a null backend.

**Workaround.**
- Vendor only the crates/packages that need a patch, wired through the language's path-override mechanism
  (`[patch.crates-io]`, `Cargo.toml` overrides, a local package).
- Give every patch an ID, a file:line description, and a code comment at each changed site.
- Prefer additive `cfg` changes (`any(target_os = "ios", target_os = "tvos")`); keep iOS behaviour untouched.
- When a fix belongs in the renderer's Metal backend (present timing, texture optimization, `framebufferOnly`),
  vendor that backend crate alone (this port vendored `wgpu-hal` 30.0.2 for T52–T54) instead of forking the engine.
- Record which hits stay iOS-only and why (gestures, status bar, home indicator, keyboard).
- Keep licenses with the vendored sources.
- Do not inherit a desktop platform feature bundle. Enumerate the exact features the tvOS build needs; a
  "default" bundle commonly pulls X11/Wayland, clipboard, system-info, custom-cursor, and web-only paths that do
  not exist. Use target-specific dependency tables so desktop features stay on desktop.
- A dependency that declares `libc` only for macOS/iOS can fail on tvOS with hundreds of `rustc_private`
  errors, because `::libc` resolves to the sysroot's private module. Declare `libc` for tvOS in that dependency.
- Assembly-heavy codec dependencies may not assemble for tvOS (missing generated offsets headers, unavailable
  NEON paths). Disable their assembly feature, or drop the codec and the feature that needs it, on tvOS.

**Rule.** Patch the smallest surface, with traceability, and re-audit on every dependency upgrade.

**Evidence.** Verified; ~20 patches across windowing, rendering, audio, input, logging, shader compilation.

### 9.4 Audit every "iOS" gate

**What tvOS does.** tvOS shares most of iOS's UIKit/Metal/CoreAudio stack but lacks touch, phone UI, and some
screen APIs.

**Workaround.** Grep the dependency tree for `target_os = "ios"` and decide per hit:
- Needs tvOS too: window/surface main-thread marker, Apple bindless limit, Darwin open-file limit, Metal
  drawable workaround, OSLog logging, no-visibility throttling, CoreAudio host, AVAudioSession dependency,
  libc/mach declarations.
- Stays iOS-only: gestures, touch/force touch, keyboard/text input, status bar, home indicator, interface
  orientation, screen-edge deferral, `UIScreenMode`/overscan.

**Rule.** A cfg audit is a real porting task, not a sed command. Document the decisions.

**Evidence.** Verified.

### 9.5 Path dependencies expose their warnings

**What tvOS does.** A registry dependency's warnings are capped; a path/vendored dependency's are not, and a
warning-free workspace will fail.

**Workaround.** Fix upstream warnings in the vendored copy (behavior-preserving), or add a narrowly scoped
`#[cfg_attr(target_os = "tvos", allow(...))]` for code your tvOS gates legitimately leave unused. Do not
disable lints globally.

**Rule.** Vendored code must meet the same warning bar as your own.

**Evidence.** Verified.

### 9.6 Signing and install

**What tvOS needs.** Automatic provisioning tied to an Apple ID/team; an archive and a development export.

```sh
xcodebuild -project Game.xcodeproj -scheme Game -configuration Release \
  -sdk appletvos -archivePath Game.xcarchive \
  -allowProvisioningUpdates DEVELOPMENT_TEAM=TEAMID CODE_SIGN_STYLE=Automatic archive

xcodebuild -exportArchive -archivePath Game.xcarchive \
  -exportPath out -exportOptionsPlist ExportOptions.plist -allowProvisioningUpdates
```

`ExportOptions.plist`: `method = development`, `signingStyle = automatic`, `teamID = …`, `compileBitcode =
false`.

Detect the team from `security find-identity -v -p codesigning` when not supplied. For an unsigned IPA, archive
with `CODE_SIGNING_ALLOWED=NO` and zip `Payload/<App>.app`.

Install and launch:

```sh
xcrun devicectl device install app --device <udid> Game.ipa
xcrun devicectl device process launch --console --terminate-existing --device <udid> <bundle-id>
```

**Rule.** Automate archive/export/install; manual Xcode runs drift (wrong bundle id, wrong team).

**Evidence.** Verified.

### 9.7 Device logs and app-container files

**Workaround.**
- Console: `devicectl device process launch --console --terminate-existing …` (or `--console-pty` in the
  Simulator).
- App data: `devicectl device copy from --domain-type appDataContainer --domain-identifier <bundle-id>
  --source Library/Caches/<App>/... --destination ...`.
- Crash/Jetsam: the `systemCrashLogs` domain with `--username mobile` (§1.2).

**Rule.** Build save backup/restore, console capture, perf-table copy-out, and crash-log pull into the bundler.

**Evidence.** Verified.

### 9.8 Simulator selection

**What tvOS Simulator does.** Runtimes and device generations differ; a deployment target higher than the
runtime refuses to install.

**Workaround.** Default to the newest installed tvOS runtime, the newest Apple TV 4K generation, and that
generation's 1080p variant when available (the game renders at 1080p). Fail with a clear message naming the
required runtime when the deployment target is too high. Allow an explicit device override.

**Rule.** Make the simulator choice deterministic and explain refusals.

**Evidence.** Verified.

---

## 10. What to cut (and why)

A feature that depends on a desktop-only primitive should be compiled out, not half-ported.

| Feature | Why it cannot work / is not worth it on tvOS |
|---|---|
| Online play with native TLS roots | No tvOS path in common native-certificate loaders; needs a bundled trust store. Also needs a system keyboard for names/passwords. |
| Mods that execute a helper binary | No `fork`/`exec`; a sandboxed child process is unavailable. |
| Mods that ship a scripting runtime | Possible, but a second sandbox, file access model, and hot-reload path; out of scope for a first port. |
| JIT-compiled scripting / dynamic plugins | No JIT and no unsigned dynamic code; use an interpreter or AOT and link everything into the signed app. |
| Desktop launcher | No terminal, no file picker, no writable multi-GB staging area. Move setup to the host. |
| Discord/rich presence | Needs a local desktop IPC endpoint that does not exist. |
| System keyboard / clipboard / mouse | Not delivered to the app; build an on-screen keyboard and pad navigation. |
| Window modes / monitor selection / Alt+Enter | No monitor model; always full screen. |
| Video recording via an external encoder | No subprocess. Record on the host or in-process. |
| App Store distribution of a >4 GB data port | Reported 4 GB app limit; requires pruning/streaming. |
| Dynamic top-shelf content | Needs a TVServices extension (a second target); a static backdrop is enough for v1. |

**Rule.** Write the cut list with the reason, so nobody re-litigates it later.

---

## 11. Recommended porting order

This order front-loads discovery and keeps the game unchanged as long as possible.

1. **Platform shell smoke test.** A minimal app that opens a window, clears to a colour, draws one lit
   triangle/cube, logs the Metal adapter and feature set, plays a tone, and prints every gamepad event.
   This proves windowing, GPU, audio, and input in isolation.
2. **Host bundler core.** Extract → stage → generate project → build → run in the Simulator, one command.
3. **Audio and controller backends.** Prove them in the smoke app before the game depends on them.
4. **Game boot.** Front end and one level in the Simulator, with test flags for unattended runs.
5. **Device install.** Archive, export, install, launch, console capture, crash-log pull.
6. **Memory gate.** Footprint at milestones; compressed textures; caps and budgets; warning handling.
7. **Persistence gate.** Suspend/resume, cache purge, save mirror, backup/restore.
8. **Input/UX gate.** Siri Remote, boot screen, menus, text entry, pause/resume.
9. **Polish.** Frame pacing, render scale, startup I/O, log noise, A/B switches.

**Rule.** Never let the game be the first thing that exercises a platform API.

---

## 12. Device validation checklist

Run this on the physical Apple TV, not the Simulator.

Dev-loop smoke before the gate below: start `tvos-bundler dev-data`; `dev --seconds 120` cold-syncs the tree and
boots; a code-only `dev` downloads 0 data files and installs the small `.app`; changing one staged file downloads
only that file; a full build (no `devdata.json`) boots from its own bundle. Record wall times and the installed
`.app` size in §13.

1. **Build identity.** Install through the bundler, not an ad-hoc Xcode Run. Confirm the installed bundle id
   and that the startup log prints the expected build marker and capability line.
2. **Footprint milestones.** Boot → front end → two different levels → suspend → resume → exit. Record
   `phys_footprint` and `os_proc_available_memory()` at each.
3. **Memory warning.** Trigger one (Device Hub and/or the env hook). Confirm exactly one handled warning, the
   released caches, the lower cap/budgets, and that the game continues.
4. **Suspend/resume.** Home, wait, return. Audio stops and resumes; no crash; movie state is sane.
5. **Case sensitivity.** Load assets from the device's case-sensitive volume (the Simulator cannot catch this).
6. **Texture path.** Confirm the runtime target (ASTC vs RGBA fallback), block sizes, and cap in the log. A/B
   with `MYGAME_TEXTURE_FORMAT=rgba` and the block-override variables.
7. **Frame rate and thermals.** Five minutes of gameplay; note fps and thermal state.
8. **Crash logs.** Pull the `systemCrashLogs` domain and confirm no new `JetsamEvent` for the app.
9. **Save durability.** Save, relaunch, then delete the Caches copy and relaunch again to prove the mirror.
10. **Re-sign.** Confirm the 7-day renewal path works without a rebuild.
11. **Entitlements.** Confirm the signed app carries `extended-virtual-addressing` (not the ignored
    `increased-memory-limit`) and no longer relies on it for the 2 GB cap (§16.1).
12. **Dirty/clean breakdown.** Log `internal`, `compressed`, `external`, graphics ledger and headroom at
    every milestone; confirm `internal` drops and `external` rises after mmap/MAP_SHARED changes, and that
    the proactive watermark reclaim fires before any Jetsam (§16.2, §16.9).

---

## 13. Numbers worth remembering

| Quantity | Value / observation |
|---|---|
| Per-app kill threshold | ~2 GiB footprint (observed kill at ≈1,952 MiB internal pages, 2.55 GiB high-water) |
| Free system pages at kill | ~69 MiB |
| Typical app bundle here | ~4.7 GB, ~13,000 files |
| Dev `.app` (no `GameData`) | ~125 MB binary/shell + fonts; data mirrored from `dev-data` into `Library/Caches/ProjectAvalanche/DevData` |
| BC vs decoded globe | 9.5 MB BC → 57.5 MB RGBA8 |
| One level's texture upload | 339 MiB decoded (pre-ASTC) |
| Runtime texture cap | 512 px default on tvOS; 256 px after a warning |
| ASTC blocks | 4×4 (1 B/px), 5×5 (0.64), 6×6 (0.44), 8×8 (0.25) |
| Upload budget | 8 MiB/frame normal, 2 MiB/frame tight |
| Decode in-flight budget | 256 MiB normal, 4 MiB tight |
| Per-job decode estimate | 2× RGBA level-0 size |
| Open-file concurrency | 128 (Darwin limit ÷ 2) |
| Bindless slab | 64 |
| Movie frame queue | 4 frames |
| Save mirror cap | 900 KiB (NSUserDefaults) |
| Simulator free-run before pacing | 47–71 fps (fixed 60 cap afterwards) |
| Windowing-layer log noise | ~2,600 info + ~3,100 warn lines in 3 minutes (2.1 MB) |
| Free Apple ID install lifetime | 7 days |
| Deployment target here | tvOS 26.0 |
| Simulator used for runs | Newest tvOS runtime, newest Apple TV 4K, 1080p variant |
| tvOS ≥ 27.1 per-process dirty cap | ~2 GiB `phys_footprint` (8 GB unified RAM, `increased-memory-limit` ignored) |
| A19 `MTLGPUFamily.apple10` imageblock budget | 128 B/pixel (memoryless render targets) |
| Dirty memory budget (see §16.8) | 900–1200 MiB GPU pools, 150–250 MiB swapchain/RT, 250–400 MiB engine, ≥200 MiB headroom |
| File-backed caches | read-only `mmap` sources/caches; `MAP_SHARED` UI images and RAM sound sections |

---

## 14. Provenance (this port's artifacts)

Use these when you need the exact code or measurement behind a rule.

- `Engine/platform/tvos/` — app shell (`main.m`, `Info.plist.tmpl`), XcodeGen template, scripts, README.
- `Engine/apps/tvos-bundler/` — extract/stage/prebake/xcode/sim/device/logs/save commands.
- `Engine/apps/game/src/tvos.rs` — entry point, bundle paths, launch args, DLC mount, save mirror.
- `Engine/crates/ssx-bevy/src/memory.rs` — warning coalescing, budgets, reclaim list.
- `Engine/crates/ssx-bevy/src/render/terrain/textures.rs` — compression target, decode pool, upload pacing.
- `Engine/crates/ssx-content/src/texture/` — cap, ASTC formats, cache, block sizing.
- `Engine/vendor/PATCHES.md` — every third-party patch (T1–T51), with file:line and rationale.
- `.brian/plan-tvos-port.md` — decisions D1–D12, risks R1–R7, slice plan S1–S9.
- `.brian/plan-tvos-memory.md` — decisions M1–M8, measured Jetsam numbers, memory phases.
- `.brian/notes-tvos-gamepad-input.md` — input contract and backend requirements.
- `.brian/notes-tvos-bundler-inputs.md` — data layout, runtime paths, env vars.
- `Engine/platform/tvos/README.md` — build/run/device workflow and the device validation checklist.
- `Engine/platform/tvos/src/ProjectAvalanche.entitlements.tmpl` — `extended-virtual-addressing` entitlement.
- `Engine/crates/ssx-files/src/paged.rs` — tvOS `MappedFile` (read-only `mmap`) and `PagedBytes`/`PagedFloats`
  (`MAP_SHARED` temp-file buffers) with `Vec` fallbacks on other targets.
- `Engine/crates/ssx-bevy/src/memory.rs` — `task_vm_info` breakdown, `SSX_MEMORY_LOG`,
  `SSX_MEMORY_WATERMARK_MB`, `SSX_GPU_WATERMARK_MB` proactive reclaim.

Patch IDs most relevant to a tvOS port:

| Patch | Area | What it fixes |
|---|---|---|
| T25 | windowing | Build the UIKit backend for tvOS; gate iOS-only touch/gesture/status-bar APIs |
| T26 | input | `GCEventViewController` with controller interaction off (B/Menu no longer exits) |
| T27 | rendering | Main-thread surface marker; Apple bindless slab limit |
| T28 | rendering | Metal uninitialized-drawable workaround |
| T29 | I/O | Darwin open-file semaphore |
| T30 | logging | OSLog **plus** stderr (Simulator console otherwise empty) |
| T31 | windowing | No `is_visible` throttling on tvOS |
| T32/T33 | audio | CoreAudio/RemoteIO host and `AVAudioSession` for tvOS |
| T34 | audio | `libc` declaration for tvOS in a Mach crate |
| T35/T36 | input | GameController backend and its bindings |
| T38 | process | Remove `fork`/`exec` APIs the tvOS SDK lacks |
| T41 | lifecycle | Attach the window to a UIScene |
| T42 | shaders | `gradientcube` for cube `textureSampleGrad` |
| T43 | windowing | Full-screen window frame on tvOS |
| T44 | logging | Per-frame event notes to `trace` |
| T45 | build | Lint allowances for tvOS-gated dead code |
| T49 | input | Siri Remote micro gamepad mapping |
| T50 | input | Simulator `UIPress` handling on tvOS |
| T39/T40/T46 | codecs | ARM assembly and 8-bit-only build fixes (needed if you link AV1) |

---

## 15. Porting checklist (condensed)

**Before writing code**
- [ ] Decide: development install or App Store. Pick the data budget accordingly.
- [ ] List every desktop-only feature and cut it explicitly.
- [ ] Check for JIT/dynamic-code dependencies; replace them with an interpreter or AOT.
- [ ] Decide the writable folder and the save mirror.
- [ ] Decide the texture pipeline (ASTC) and the prebake point.

**Shell**
- [ ] Static library + one C entry point + `-force_load`.
- [ ] XcodeGen project, shared scheme, arm64, no bitcode, tvOS deployment target.
- [ ] Asset catalog with the app icon and top-shelf images.
- [ ] `Info.plist`: scene manifest, controller profiles, controller interaction off, arm64 capability, dark
      style, landscape.
- [ ] UIScene adoption and window attachment.
- [ ] Memory-warning delegate + notification observer, coalesced.
- [ ] Bundle `launch.json`, folder-reference data, fonts beside the executable.
- [ ] Log to OSLog and stderr; add a build marker.

**Runtime**
- [ ] Writable home from Caches, set before first use.
- [ ] No current-directory assumptions; all paths absolute from bundle/container.
- [ ] No fork/exec, no clipboard/IME/mouse, no monitor/window modes.
- [ ] Thread audit for surface creation.
- [ ] GPU feature negotiation; no unsupported features.
- [ ] Texture format selection BC → ASTC → RGBA; never upload unsupported.
- [ ] Frame cap without a monitor; render resolution separate from display.
- [ ] Suspend/resume releases and restores view assets.

**Data**
- [ ] Lowercase staging with collision detection.
- [ ] Rewrite manifests and integrity hashes after any tree transformation.
- [ ] Content-addressed ASTC cache with encoder identity.
- [ ] DLC installed into the bundle; original packages pruned.
- [ ] Save atomic writes, mirror, restore, host backup/restore.

**Input**
- [ ] Standard virtual pad contract.
- [ ] Connected-before-events, sequential ids, main-thread polling.
- [ ] Trigger axes with min 0; Y-axis sign; quantization.
- [ ] Siri Remote micro gamepad and Simulator presses.
- [ ] Boot-screen alias (A → Start), pad-only path through all text entry.

**Validation**
- [ ] Simulator smoke: window, triangle, tone, pad, adapter report.
- [ ] CI cross-check for the tvOS target.
- [ ] Device: build identity, footprint milestones, warning, suspend, case, texture A/B, fps/thermals,
      no new Jetsam, save durability, re-sign.

---

## 16. The 2 GB dirty-memory cap on tvOS ≥ 27.1 (A19, 8 GB unified memory)

Collected from the tvOS ≥ 27.1 investigation on the 4th-generation Apple TV 4K (A19,
`MTLGPUFamily.apple10` / Metal 4, 8 GB unified RAM, 128 GB NVMe). It refines §1.1: the
observed `highwater` kill and the hard `per-process-limit` are the same accounting — the
kernel kills on dirty `phys_footprint`.

### 16.1 What is enforced

- **No way to raise the cap.** tvOS has no API, entitlement or system toggle to raise or disable
  Jetsam's ~2 GiB `per-process-limit`.
- `com.apple.developer.kernel.increased-memory-limit` is **ignored on tvOS** (unlike iOS/iPadOS/
  visionOS), and `os_proc_available_memory()` still reports the ~2 GB ceiling.
- `com.apple.developer.kernel.extended-virtual-addressing` **is honoured** and expands the arm64
  virtual address space for multi-GB mappings and sparse GPU heaps; it does not raise the physical
  dirty cap.
- The other ~6 GB of the 8 GB pool is usable through the XNU unified buffer cache/page cache. With
  128 GB of NVMe, `MAP_SHARED` file-backed pages stay hot in RAM without hitting storage during normal
  play.

### 16.2 What counts: dirty `phys_footprint`

- Jetsam accounts `phys_footprint` = anonymous dirty + compressed + IOKit/`IOAccelerator` (Metal)
  allocations. RSS is not the metric.
- **Clean file-backed pages are excluded** (the kernel can evict/flush them). Pages written through a
  `MAP_SHARED` file stay file-backed and reclaimable; anonymous `malloc`/`MAP_PRIVATE` pages are dirty.
- Log the breakdown from `task_vm_info`: `phys_footprint`, `internal`, `compressed`, `external`,
  `ledger_tag_graphics_footprint`, `limit_bytes_remaining` (plus `os_proc_available_memory()`). In this
  port: `memory: log:` lines, `SSX_MEMORY_LOG=<seconds>`, and the proactive watermarks
  `SSX_MEMORY_WATERMARK_MB` / `SSX_GPU_WATERMARK_MB`.

### 16.3 Read-only `mmap` for immutable data

- Map static data blobs, audio banks, ML weights, movies and prebaked texture caches with
  `mmap(PROT_READ, MAP_SHARED, ...)` or `NSData.ReadingOptions.mappedIfSafe`. These pages contribute
  ~0 B to `phys_footprint`.
- **Caution with `makeBuffer(bytesNoCopy:)`:** wrapping an `mmap`'d region in
  `MTLBuffer.makeBuffer(bytesNoCopy:length:options:deallocator:)` pins those pages in the GPU page tables
  while wired/resident. Keep large read-only archives unpinned on the CPU and stream active slices into
  bounded Metal resources instead of holding a multi-GB `bytesNoCopy` buffer in a residency set.
- In this port: `ssx-files::paged::MappedFile` maps `.xpr`/`.dds` sources and AVTC cache entries on tvOS;
  VP6 movies already map read-only.

### 16.4 `MAP_SHARED` user-space swap for mutable CPU heaps

- For large writable CPU caches, create an unlinked temporary file in `Caches` or `tmp`, size it with
  `ftruncate`, and map it:
  ```c
  void *ptr = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  ```
- **`MAP_SHARED` is mandatory.** Writing to `MAP_PRIVATE` triggers copy-on-write and turns touched pages
  into anonymous dirty memory that counts toward the 2 GB limit.
- In this port: `ssx-files::paged::PagedBytes` / `PagedFloats` back decoded UI library/ahead images and
  decoded RAM sound sections with unlinked `MAP_SHARED` temp files; other targets keep `Vec`.

### 16.5 `.memoryless` render targets and the 128 B/pixel imageblock

- A19's `MTLGPUFamily.apple10` has a 128 B/pixel on-chip tile/imageblock budget. Pack G-buffer channels,
  depth, lighting accumulators and MSAA into one fused pass's imageblock.
- Allocate transient color/depth/stencil/MSAA attachments with `MTLStorageMode.memoryless` and store
  action `.dontCare`: they live in tile SRAM and add 0 B to unified RAM.
- In wgpu/Bevy this is `TextureUsages::RENDER_ATTACHMENT | TextureUsages::TRANSIENT_ATTACHMENT` with
  `LoadOp::Clear` and `StoreOp::Discard`; `wgpu-hal`'s Metal backend selects `.memoryless` when the
  adapter supports it. Attachment-only targets in this port's UI pass use this usage; a depth texture
  sampled later (sky/midground) cannot be memoryless.

### 16.6 Fixed GPU pools, streaming, residency and purgeability

- Lock texture/geometry budgets to a fixed-size `MTLHeap` (`.placement`/`.sparse`) and stream visible tiles:
  Metal 4 placement-sparse textures/buffers, `MTL4CommandQueue.updateMappings(...)`,
  `MTLIOCommandQueue`, shader LOD queries (`calculate_unclamped_lod`) and sparse access counters. A
  fixed heap size means your Jetsam GPU footprint never spikes past it.
- **Residency set rule:** adding one heap-suballocated resource to an `MTLResidencySet` makes its entire
  parent `MTLHeap` resident. Detach inactive residency sets on scene transitions
  (`removeResidencySet(_:)`) and mark non-aliased caches `MTLPurgeableState.volatile`/`.empty` via
  `setPurgeableState(_:)`.
- wgpu 30 does not expose placement-sparse heaps, residency sets, `MTLPurgeableState` or
  `MTLIOCommandQueue`. This port keeps its texture caps + upload/decode budgets as the fixed-pool guard
  and uses the graphics ledger as the budget signal.

### 16.7 Metal 4 core primitives, neural/machine-learning passes

- With direct Metal 4 encoding: reuse a fixed ring of `MTL4CommandAllocator`s, keep `MTL4CommandBuffer`s
  unretained, and create right-sized `MTL4ArgumentTable` and `MTLTextureViewPool` instances to cut driver
  memory churn/overhead.
- A19's hardware Neural Accelerators (`MTLGPUFamily.apple10`, 4-bit tensor formats) enable neural texture
  compression and `MTL4MachineLearningCommandEncoder`. Pass an explicit `intermediatesHeap` and alias it
  with transient post-process buffers across `MTLStages.machineLearning` barriers so activations add no
  net dirty RAM.
- Rendering below 4K and upscaling is the practical win for a game: the existing 1080p → 4K present path
  cuts render-target dirty memory 2.25–4× (§7.11).
- wgpu 30 uses the pre-Metal-4 encoding path; the above are engine-level future work, not runtime flags.

### 16.8 Recommended 2 GB dirty-memory budget (A19 / tvOS ≥ 27.1)

| Pool | Allocation mechanism | Target budget | Counts toward 2 GB? |
|---|---|---|---|
| Read-only archives, audio, ML weights | `mmap(..., PROT_READ, MAP_SHARED, ...)` | multi-GB (cached in 8 GB UMA) | No (clean file-backed) |
| Large mutable CPU state / asset cache | `mmap(..., PROT_READ \| PROT_WRITE, MAP_SHARED, fd, 0)` | multi-GB (Caches/tmp) | No (file-backed page cache) |
| 4K G-buffer / depth / MSAA intermediates | `MTLStorageMode.memoryless` (128 B/px imageblock) | 0 MiB | No (A19 tile SRAM) |
| Streamed textures, geometry, ML intermediates | fixed `MTLHeap` (`.placement`/`.sparse`) + streaming | 900–1200 MiB | Yes (`IOAccelerator` dirty) |
| Display swapchain, persistent RT, history | `.private` `MTLTexture` (upscaled from 1080p/1440p) | 150–250 MiB | Yes (`IOAccelerator` dirty) |
| Core engine heap, stack, command allocators | malloc / `MTL4CommandAllocator` ring | 250–400 MiB | Yes (anonymous dirty) |
| Safety margin (driver, OS frameworks, spikes) | unallocated headroom | ≥ 200 MiB | — |

### 16.9 Rules

1. **Budget dirty `phys_footprint`, not RSS**, and log the `task_vm_info` breakdown.
2. **Clean file-backed beats anonymous**: `mmap` immutable data read-only, `MAP_SHARED` (never
   `MAP_PRIVATE`) large mutable caches.
3. **Tile memory is free**: `.memoryless` + `.dontCare` for every attachment-only pass.
4. **Do not request `increased-memory-limit` on tvOS**; `extended-virtual-addressing` is the only useful
   kernel entitlement here.
5. **Fixed GPU pools** (caps/heaps), not hope: a spike is what triggers Jetsam.
6. **Measure on the TV**: the Simulator's `MTLSimDevice` reproduces neither the memory pressure nor the
   tile-memory savings.
