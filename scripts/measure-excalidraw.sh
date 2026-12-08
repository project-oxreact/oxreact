#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Excalidraw startup, pan, memory and typing measurements. Re-executes itself
# in a user scope with maximum CPU weight because the machine may be shared with
# other builds, and the windowed numbers are only meaningful when this process
# is not starved. Each measurement records the load average next to its result.
# It packs Excalidraw fresh onto target/dist/oxreact-runtime first.
#
#   OXREACT_WINDOW_TESTS=1 is set by default (every measurement opens windows).
#   With no flag it runs all four; flags select some of them.
#   --startup runs only the 5-run windowed startup measurement.
#   --pan runs the validated nested-Hyprland 1,000-element Excalidraw pan
#   benchmark 3 times (gating: all 3 runs must be valid and >= 95%; pass
#   --report-only-pan to record without failing).
#   --memory measures peak resident memory (Linux /proc VmHWM) over the workload in
#   tests/excalidraw/src/memory.mjs, 3 runs in a nested Hyprland (median gates;
#   --memory-runs N), into tests/results/excalidraw/memory.json.
#   --memory-lavapipe runs that workload on headless software Vulkan and reports
#   per-phase wgpu allocator and document V8 statistics into memory-lavapipe.json.
#   --memory-samples includes those statistics in the windowed hardware run.
#   --memory-cold repeats the memory workload with the drivers' shader caches
#   off (__GL_SHADER_DISK_CACHE=0, MESA_SHADER_CACHE_DISABLE=true), the state of
#   a first launch, into tests/results/excalidraw/memory-cold.json. It is
#   report-only: opt-in (never part of the default four), no limit, no verdict,
#   and never compared with the 416 MiB budget, which gates the warm run.
#   --typing measures keydown-to-present latency while typing 100 keys into
#   Excalidraw's text tool and a plain <textarea>, 3 runs each in a 60 Hz
#   nested Hyprland (pooled p95 gates; --typing-runs N), into
#   tests/results/excalidraw/typing.json.
#   Packaging checks live in tests/excalidraw/src/packaging.mjs (packaging:check).
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if [ "${OXREACT_MEASURE_SCOPE:-}" != "1" ] && command -v systemd-run >/dev/null 2>&1; then
  exec systemd-run --user --scope -q -p CPUWeight=10000 \
    env OXREACT_MEASURE_SCOPE=1 OXREACT_WINDOW_TESTS="${OXREACT_WINDOW_TESTS:-1}" "${ROOT_DIR}/scripts/measure-excalidraw.sh" "$@"
fi

export OXREACT_WINDOW_TESTS="${OXREACT_WINDOW_TESTS:-1}"
exec node tests/excalidraw/src/measure.mjs "$@"
