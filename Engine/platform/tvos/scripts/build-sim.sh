#!/bin/sh
# Extract (when needed), stage, build the Xcode project and run the app in the tvOS Simulator, in one go.
#
# Usage: build-sim.sh [--iso <path>] [--seconds N] [-- demo args...]
#
# A thin wrapper around `tvos-bundler build-sim`; build the bundler once with
#   cargo build -p tvos-bundler --release
# The folders come from $AVALANCHE_GAME_DATA (default <main checkout>/Game-Data).
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
engine=$(CDPATH= cd -- "$here/../../.." && pwd)

bundler=${TVOS_BUNDLER:-}
if [ -z "$bundler" ]; then
    for candidate in "$engine/target/release/tvos-bundler" "$engine/target/debug/tvos-bundler"; do
        if [ -x "$candidate" ]; then
            bundler=$candidate
            break
        fi
    done
fi
if [ -z "$bundler" ]; then
    echo "build-sim: no tvos-bundler binary; run: cargo build -p tvos-bundler --release" >&2
    exit 2
fi

exec "$bundler" build-sim "$@"
