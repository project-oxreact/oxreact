#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Run the real Excalidraw 1,000-element pan benchmark windowed on the real GPU,
# inside a private nested Hyprland (scripts/nested-hyprland.sh), so desktop
# input and other windows cannot reach or resize it. The nested compositor
# shows its output on a headless 1280x800 monitor.
#
# Usage: scripts/check-excalidraw-pan.sh [binary] [output-dir]
#   binary      packed Excalidraw (default target/excalidraw-native/excalidraw-native)
#   output-dir  driver output (default target/excalidraw-pan)
# OXREACT_PAN_NESTED_HZ sets the nested output's refresh rate. The default, 180,
# matches a 180 Hz desktop panel: the benchmark caps its cadence at 60 Hz, and
# a 60 Hz output beats against that cap instead.

set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

# The benchmark and its compositor run in a user scope with CPUWeight=10000. Re-enter this script in one if needed.
cgroup="$(sed -n 's/^0:://p' /proc/self/cgroup)"
if [[ "$(cat "/sys/fs/cgroup$cgroup/cpu.weight" 2>/dev/null)" != 10000 ]]; then
    exec systemd-run --user --scope --quiet -p CPUWeight=10000 "$0" "$@"
fi

binary="$(realpath -m "${1:-target/excalidraw-native/excalidraw-native}")"
output="$(realpath -m "${2:-target/excalidraw-pan}")"
hz="${OXREACT_PAN_NESTED_HZ:-180}"
mkdir -p target "$output"
log="$output/check.log"
exec > >(tee "$log") 2>&1

if [[ ! -x $binary ]]; then
    echo "No packed Excalidraw at $binary. Build it with tests/excalidraw's packExcalidraw()."
    exit 1
fi

# The driver's wheel point is scripted for the whole 1280x800 output.
scripts/nested-hyprland.sh --hz "$hz" --size 1280x800 --timeout 150 --log "$output/compositor.log" -- \
    node crates/oxreact-host/tests/fixtures/excalidraw-pan-driver.mjs "$binary" "$output"
