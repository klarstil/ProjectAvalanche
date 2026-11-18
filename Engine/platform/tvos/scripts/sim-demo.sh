#!/bin/sh
# Install and run a tvOS app on an Apple TV Simulator, and keep screenshots, the video and the console log.
#
# Usage: sim-demo.sh <app-path> <bundle-id> <out-dir> [--seconds N] [-- device args...]
#
# This is a thin wrapper: the harness itself is `tvos-bundler sim-demo` (one implementation, see
# Engine/apps/tvos-bundler/src/sim.rs). Build the bundler once with
#   cargo build -p tvos-bundler --release
# or point TVOS_BUNDLER at a built binary.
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
    echo "sim-demo: no tvos-bundler binary; run: cargo build -p tvos-bundler --release" >&2
    exit 2
fi

exec "$bundler" sim-demo "$@"
