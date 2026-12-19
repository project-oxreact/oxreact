#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Isolated diagnostic on Darwin with experiment.patch applied. Run from repo root.
set -euo pipefail
test "$(uname -s)" = Darwin
export OXREACT_CONTROL_STDIO=1 OXREACT_COMPACT_WORKERS=1
export OXREACT_BIN=${OXREACT_BIN:-"$PWD/target/dist/oxreact"}
export OXREACT_COMPACT_BIN=${OXREACT_COMPACT_BIN:-"$PWD/target/dist/oxreact-compact"}
unset OXREACT_RUNTIME_BIN OXREACT_COMPACT_CATALOG
test -x "$OXREACT_BIN"
test -x "$OXREACT_COMPACT_BIN"
work=$(mktemp -d target/shadcn-probe-XXXXXX)
out=${1:-target/mac-visual/shadcn}
failed=0
for mode in auto identity gamma; do
  if [ "$mode" = auto ]; then unset OXREACT_MAC_UNSMOOTHED; else export OXREACT_MAC_UNSMOOTHED=$mode; fi
  dir="$PWD/$work/$mode"
  export OXREACT_AOT_DIR="$dir/aot-cache"
  mkdir -p "$OXREACT_AOT_DIR" "$out/$mode"
  result=0
  node scripts/with-timeout.mjs 180 node scripts/aot/matrix-lanes.mjs --worker compare-app --app shadcn \
    --oxreact-bin "$OXREACT_BIN" --runtime compact --gpu-adapter auto \
    --artifacts "$dir" --out "$dir/result.json" >"$out/$mode/worker.log" 2>&1 || result=$?
  echo "$mode worker exit $result"
  echo "$result" > "$out/$mode/worker.status"
  tail -10 "$out/$mode/worker.log" | cut -c1-200
  for entry in build/expected-headless actual/headless diff/headless; do
    if [ -d "$dir/$entry" ]; then
      mkdir -p "$out/$mode/$entry"
      cp "$dir/$entry/"*.png "$out/$mode/$entry/"
    fi
  done
  if [ -s "$dir/result.json" ]; then
    cp "$dir/result.json" "$out/$mode/result.json"
    node -e 'const r=require(process.argv[1]);console.log(r.pass, r.checkpointsPassed, r.screenshots.map(s=>s.diffPixels), r.error)' "$dir/result.json"
  else failed=1; fi
  if [ "$result" -ne 0 ]; then failed=1; fi
done
exit "$failed"
