#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Run from the repository root. Upload only target/canvas-scenes even on failure.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
out=target/canvas-scenes/"$1"
mkdir -p target/canvas-scenes
mkdir "$out"
work=$(mktemp -d target/canvas-scenes-matrix-XXXXXX)
export OXREACT_CONTROL_STDIO=1 OXREACT_COMPACT_WORKERS=1
run() {
  local step=$1 limit=$2 code=0
  node scripts/with-timeout.mjs "$limit" node "$here/probe.mjs" "$step" "$work" "$out" >"$out/$step.log" 2>&1 || code=$?
  echo "$code" >"$out/$step.status"
  echo "Excalidraw $step status $code"
  tail -14 "$out/$step.log" | cut -c1-280
  return "$code"
}
run prepare 400
failed=0
run native 2000 || failed=1
# Preserve all available original captures, including partial output on timeout.
for lane in scenes e2e; do
  mkdir -p "$out/$lane"
  for file in "$work/excalidraw/$lane"/*.png "$work/excalidraw/$lane"/*.json; do
    if [ -f "$file" ]; then cp "$file" "$out/$lane/"; fi
  done
done
if [ -f "$work/excalidraw/summary.json" ]; then cp "$work/excalidraw/summary.json" "$out/lane.json"; fi
run chromium 900 || failed=1
run compare 120 || failed=1
exit "$failed"
