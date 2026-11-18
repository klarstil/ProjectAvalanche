# Project Avalanche on tvOS — Platform Support

## Prerequisites

- macOS with Xcode 26+ and the tvOS platform installed
  - Open Xcode > Settings > Platforms and download the tvOS Simulator runtime
- [XcodeGen](https://github.com/yonaskolb/XcodeGen): `brew install xcodegen`
- Rust targets installed (done automatically by `rust-toolchain.toml`):
  ```sh
  rustup target add aarch64-apple-tvos aarch64-apple-tvos-sim
  ```

## Quick Start (S1 Smoke App)

1. Build the smoke app for the tvOS Simulator:
   ```sh
   ./Engine/platform/tvos/scripts/build-sim.sh
   ```

2. Run the demo harness:
   ```sh
   ./Engine/platform/tvos/scripts/sim-demo.sh \
     ./Engine/platform/tvos/.xcode/DerivedData/Build/Products/Debug-appletvsimulator/Avalanche.app \
     org.projavalanche.tvos.smoke \
     ./Game-Data/demos/S1
   ```

## Directory Layout

```
platform/tvos/
├── xcodegen/
│   └── project.yml.tmpl   # XcodeGen project template
├── src/
│   ├── main.m              # Objective-C app entry point
│   └── Info.plist.tmpl     # App Info.plist template
├── scripts/
│   ├── build-sim.sh        # Build for tvOS Simulator
│   └── sim-demo.sh         # Demo harness (install, launch, capture)
└── README.md               # This file
```

## Targets

- `aarch64-apple-tvos` — Apple TV device (A19)
- `aarch64-apple-tvos-sim` — tvOS Simulator (Apple Silicon Mac)

## Bundler (S5+)

The `tvos-bundler` CLI wraps these scripts and automates extraction, staging,
and code signing. See `.brian/plan-tvos-port.md` §S5.
