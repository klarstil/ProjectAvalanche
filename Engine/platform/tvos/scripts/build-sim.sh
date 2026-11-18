#!/usr/bin/env bash
# Project Avalanche tvOS — Build the smoke app for the tvOS Simulator.
# Usage: ./build-sim.sh [--release]
# Prerequisites: Xcode with tvOS platform, `brew install xcodegen`, Rust tvOS targets.
set -euo pipefail

cd "$(dirname "$0")/../../.."

RELEASE_FLAG=""
TARGET_DIR="debug"
RUST_TRIPLE="aarch64-apple-tvos-sim"

if [[ "${1:-}" == "--release" ]]; then
    RELEASE_FLAG="--release"
    TARGET_DIR="release"
fi

echo "=== Building Rust staticlib for $RUST_TRIPLE ==="
cargo build $RELEASE_FLAG -p tvos-smoke --target "$RUST_TRIPLE"

RUST_TARGET_DIR="$(pwd)/target"
STAGE_DIR="$(pwd)/platform/tvos"
FONTS_DIR="$(pwd)/assets/fonts"
BUNDLE_ID="org.projavalanche.tvos.smoke"
RUST_LIB_NAME="tvos_smoke"

echo "=== Generating Xcode project with XcodeGen ==="
# Render the template with env vars
export RUST_TARGET_DIR RUST_TRIPLE STAGE_DIR FONTS_DIR BUNDLE_ID RUST_LIB_NAME
mkdir -p "$STAGE_DIR/.xcode"
xcodegen generate \
    --spec "$STAGE_DIR/xcodegen/project.yml.tmpl" \
    --project "$STAGE_DIR/.xcode" \
    --use-cache

echo "=== Building with xcodebuild for tvOS Simulator ==="
xcodebuild \
    -project "$STAGE_DIR/.xcode/ProjectAvalanche.xcodeproj" \
    -scheme Avalanche \
    -sdk appletvsimulator \
    -configuration "${TARGET_DIR^}" \
    -derivedDataPath "$STAGE_DIR/.xcode/DerivedData" \
    build

echo "=== Build complete ==="
echo "App: $STAGE_DIR/.xcode/DerivedData/Build/Products/${TARGET_DIR^}-appletvsimulator/Avalanche.app"
