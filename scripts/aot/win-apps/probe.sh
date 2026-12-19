#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Run this diagnostic from the repository root.
set -euo pipefail
test "$(node -p process.platform)" = win32
export OXREACT_CONTROL_STDIO=1 OXREACT_COMPACT_WORKERS=1
export OXREACT_BIN=${OXREACT_BIN:-"$PWD/target/dist/oxreact.exe"}
export OXREACT_COMPACT_BIN=${OXREACT_COMPACT_BIN:-"$PWD/target/dist/oxreact-compact.exe"}
unset OXREACT_RUNTIME_BIN OXREACT_COMPACT_CATALOG
test -x "$OXREACT_BIN"
test -x "$OXREACT_COMPACT_BIN"
work=$(mktemp -d target/shadcn-probe-XXXXXX)
out=${1:-target/win-apps}
failed=0
node scripts/with-timeout.mjs 120 node scripts/aot/win-apps/geometry.mjs "$out/geometry.json" || failed=1
for app in shadcn virtual-list workbench; do
  dir="$PWD/$work/$app"
  export OXREACT_AOT_DIR="$dir/aot-cache"
  mkdir -p "$OXREACT_AOT_DIR" "$out/$app"
  result=0
  node scripts/with-timeout.mjs 180 node scripts/aot/matrix-lanes.mjs --worker compare-app --app "$app" \
    --oxreact-bin "$OXREACT_BIN" --runtime compact --gpu-adapter auto \
    --artifacts "$dir" --out "$dir/result.json" >"$out/$app/worker.log" 2>&1 || result=$?
  echo "$app worker exit $result"
  echo "$result" > "$out/$app/worker.status"
  tail -10 "$out/$app/worker.log" | cut -c1-200
  for entry in build/expected-headless actual/headless diff/headless; do
    if [ -d "$dir/$entry" ]; then
      mkdir -p "$out/$app/$entry"
      cp "$dir/$entry/"*.png "$out/$app/$entry/"
    fi
  done
  if [ -s "$dir/result.json" ]; then
    cp "$dir/result.json" "$out/$app/result.json"
    node -e 'const r=require(process.argv[1]);console.log(r.pass, r.checkpointsPassed, r.screenshots.map(s=>s.diffPixels), r.error)' "$dir/result.json"
  else failed=1; fi
  if [ "$result" -ne 0 ]; then failed=1; fi
done
exit "$failed"
