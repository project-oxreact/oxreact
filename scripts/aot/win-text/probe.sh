#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Run only in an isolated Windows checkout with the experiment patch applied.
set -euo pipefail
test "$(node -p process.platform)" = win32
out=target/win-text
mkdir -p "$out"
work=$(mktemp -d target/win-text-input-XXXXXX)
export OXREACT_CONTROL_STDIO=1 OXREACT_COMPACT_WORKERS=1
export OXREACT_BIN=${OXREACT_BIN:-target/dist/oxreact.exe}
export OXREACT_RUNTIME_BIN=${OXREACT_RUNTIME_BIN:-target/dist/oxreact-runtime.exe}
export OXREACT_COMPACT_BIN=${OXREACT_COMPACT_BIN:-target/dist/oxreact-compact.exe}
for file in "$OXREACT_BIN" "$OXREACT_RUNTIME_BIN" "$OXREACT_COMPACT_BIN"; do test -f "$file"; done
modes=(light unhinted interpreter interpreter-srgb)
traces=(light interpreter)
if [ -f crates/oxreact-text/src/win_probe.rs ]; then
  modes+=(dwrite dwrite-center dwrite-raw dwrite-srgb)
  traces+=(dwrite dwrite-srgb)
fi
failed=0
for mode in "${modes[@]}"; do
  export OXREACT_WIN_TEXT="$mode"
  result=0
  node scripts/with-timeout.mjs 180 node tests/aot/platform/font-probe.mjs "$work/$mode" >"$out/$mode.log" 2>&1 || result=$?
  echo "$mode font probe status $result"
  tail -18 "$out/$mode.log" | cut -c1-300
  echo "$result" >"$out/$mode.status"
  mkdir -p "$out/$mode/fonts"
  find "$work/$mode" -type f \( -name '*.png' -o -name font-probe.json \) -exec cp {} "$out/$mode/fonts" \;
  if [ "$result" -ne 0 ] || [ ! -s "$out/$mode/fonts/font-probe.json" ]; then failed=1; fi
done
for mode in "${traces[@]}"; do
  export OXREACT_WIN_TEXT="$mode"
  dir="$work/$mode/list"
  result=0
  node scripts/with-timeout.mjs 480 node scripts/aot/traces.mjs run --fixtures virtual-list --engines chromium,v8,compact --variant B --compact-mode source --oxreact-bin "$OXREACT_BIN" --runtime-bin "$OXREACT_RUNTIME_BIN" --compact-bin "$OXREACT_COMPACT_BIN" --out "$dir" --timeout-ms 120000 >"$out/$mode-trace.log" 2>&1 || result=$?
  echo "$mode virtual-list status $result"
  tail -12 "$out/$mode-trace.log" | cut -c1-300
  echo "$result" >"$out/$mode-trace.status"
  for entry in report.json accessibility.json screenshots diffs; do
    if [ -e "$dir/$entry" ]; then cp -R "$dir/$entry" "$out/$mode/"; fi
  done
  if [ "$result" -ne 0 ] || [ ! -s "$out/$mode/report.json" ]; then failed=1; fi
done
exit "$failed"
