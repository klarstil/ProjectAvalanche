#!/usr/bin/env bash
# Project Avalanche tvOS — Demo harness for the tvOS Simulator.
# Usage: ./sim-demo.sh <app-path> <bundle-id> <out-dir> [--seconds N] [-- game args...]
#
# Boots a named Apple TV 4K simulator, installs and launches the app,
# captures screenshots and video, and checks for panics.
set -euo pipefail

APP_PATH="${1:?Usage: sim-demo.sh <app-path> <bundle-id> <out-dir> [--seconds N] [-- game args...]}"
BUNDLE_ID="${2:?}"
OUT_DIR="${3:?}"
shift 3

SECONDS=30
GAME_ARGS=()

while [[ $# -gt 0 ]]; do
    case "$1" in
        --seconds)
            SECONDS="$2"
            shift 2
            ;;
        --)
            shift
            GAME_ARGS=("$@")
            break
            ;;
        *)
            echo "Unknown option: $1"
            exit 1
            ;;
    esac
done

SIM_NAME="Apple TV 4K (Project Avalanche)"
TIMESTAMP="$(date +%Y%m%d_%H%M%S)"
RUN_DIR="$OUT_DIR/$TIMESTAMP"
mkdir -p "$RUN_DIR"

echo "=== tvOS Simulator Demo ==="
echo "App:      $APP_PATH"
echo "Bundle:   $BUNDLE_ID"
echo "Output:   $RUN_DIR"
echo "Duration: ${SECONDS}s"

# Create the simulator if it doesn't exist.
if ! xcrun simctl list devices "$SIM_NAME" 2>/dev/null | grep -q "$SIM_NAME"; then
    echo "--- Creating simulator: $SIM_NAME ---"
    DEVICE_TYPE=$(xcrun simctl list devicetypes -j | python3 -c "
import json, sys
types = json.load(sys.stdin)['devicetypes']
for t in types:
    if 'TV 4K' in t.get('name', '') and 'com.apple.CoreSimulator.SimDeviceType.Apple-TV-4K' in t.get('identifier', ''):
        print(t['identifier'])
        break
" 2>/dev/null || echo "com.apple.CoreSimulator.SimDeviceType.Apple-TV-4K-4K")
    RUNTIME=$(xcrun simctl list runtimes -j | python3 -c "
import json, sys
runtimes = json.load(sys.stdin)['runtimes']
for r in runtimes:
    if r.get('name', '').startswith('tvOS') and not r.get('isAvailable', True) == False:
        print(r['identifier'])
        break
" 2>/dev/null || echo "")
    if [[ -z "$RUNTIME" ]]; then
        echo "ERROR: No tvOS runtime found. Install one via Xcode > Settings > Platforms."
        exit 1
    fi
    xcrun simctl create "$SIM_NAME" "$DEVICE_TYPE" "$RUNTIME"
fi

SIM_UDID=$(xcrun simctl list devices -j | python3 -c "
import json, sys
devices = json.load(sys.stdin)['devices']
for runtime, devs in devices.items():
    for d in devs:
        if d.get('name') == '$SIM_NAME':
            print(d['udid'])
            sys.exit(0)
print('', end='')
" 2>/dev/null)

if [[ -z "$SIM_UDID" ]]; then
    echo "ERROR: Could not find simulator '$SIM_NAME'"
    exit 1
fi

echo "--- Booting simulator ($SIM_UDID) ---"
xcrun simctl boot "$SIM_UDID" 2>/dev/null || true
xcrun simctl bootstatus "$SIM_UDID" -b 2>/dev/null || sleep 5

echo "--- Installing app ---"
xcrun simctl install "$SIM_UDID" "$APP_PATH"

echo "--- Launching app ---"
LOG_FILE="$RUN_DIR/console.log"
xcrun simctl launch --console-pty "$SIM_UDID" "$BUNDLE_ID" "${GAME_ARGS[@]}" > "$LOG_FILE" 2>&1 &
APP_PID=$!

# Capture screenshots at intervals.
echo "--- Capturing screenshots and video ---"
VIDEO_FILE="$RUN_DIR/demo.mp4"
xcrun simctl io "$SIM_UDID" recordVideo --codec h264 "$VIDEO_FILE" &
VIDEO_PID=$!

# Take screenshots at 0s, mid, and end.
for t in 0 $((SECONDS / 2)) "$SECONDS"; do
    sleep $((t > 0 ? SECONDS / 2 : 2))
    SHOT_FILE="$RUN_DIR/screenshot_${t}s.png"
    xcrun simctl io "$SIM_UDID" screenshot "$SHOT_FILE" 2>/dev/null || true
    echo "  Screenshot at ${t}s: $SHOT_FILE"
done

# Wait for the app to finish or time out.
sleep 2
kill $VIDEO_PID 2>/dev/null || true
wait $VIDEO_PID 2>/dev/null || true

# Terminate the app.
xcrun simctl terminate "$SIM_UDID" "$BUNDLE_ID" 2>/dev/null || true
kill $APP_PID 2>/dev/null || true
wait $APP_PID 2>/dev/null || true

echo "--- Checking for panics ---"
if grep -qi "panicked\|panic\|SIGABRT\|fatal error" "$LOG_FILE"; then
    echo "FAIL: panic detected in log"
    grep -i "panicked\|panic\|SIGABRT\|fatal error" "$LOG_FILE" > "$RUN_DIR/panic.log"
    exit 1
fi

echo "=== Demo complete ==="
echo "Log:   $LOG_FILE"
echo "Video: $VIDEO_FILE"
echo "Shots: $RUN_DIR/screenshot_*.png"
