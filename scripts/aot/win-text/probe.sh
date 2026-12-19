#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Run only in an isolated Windows checkout with the experiment patch applied.
set -euo pipefail
test "$(node -p process.platform)" = win32
export OXREACT_CONTROL_STDIO=1 OXREACT_COMPACT_WORKERS=1
export OXREACT_BIN=${OXREACT_BIN:-target/dist/oxreact.exe}
export OXREACT_RUNTIME_BIN=${OXREACT_RUNTIME_BIN:-target/dist/oxreact-runtime.exe}
export OXREACT_COMPACT_BIN=${OXREACT_COMPACT_BIN:-target/dist/oxreact-compact.exe}
for file in "$OXREACT_BIN" "$OXREACT_RUNTIME_BIN" "$OXREACT_COMPACT_BIN"; do test -f "$file"; done
test -f crates/oxreact-text/src/raster/windows.rs
failures=0
for smoothing in table natural; do
  if [ "$smoothing" = natural ]; then
    export OXREACT_WIN_TEXT_NATURAL=1
  else
    unset OXREACT_WIN_TEXT_NATURAL
  fi
  echo "Starting DirectWrite $smoothing"
  out="target/win-text/$smoothing"
  mkdir -p "$out"
  work=$(mktemp -d target/win-text-input-XXXXXX)
  failed=0
  result=0
  node scripts/with-timeout.mjs 180 node tests/aot/platform/font-probe.mjs "$work/font" >"$out/fonts.log" 2>&1 || result=$?
  echo "$smoothing DirectWrite sRGB with contrast 1.0 font probe status $result"
  tail -20 "$out/fonts.log" | cut -c1-300
  echo "$result" >"$out/fonts.status"
  mkdir -p "$out/fonts"
  find "$work/font" -type f \( -name '*.png' -o -name font-probe.json \) -exec cp {} "$out/fonts" \;
  if [ "$result" -ne 0 ] || [ ! -s "$out/fonts/font-probe.json" ]; then failed=1; fi
  for mode in source bytecode; do
    variant=B
    if [ "$mode" = bytecode ]; then variant=C; fi
    dir="$work/$mode"
    result=0
    node scripts/with-timeout.mjs 1500 node scripts/aot/traces.mjs run --fixtures all --engines chromium,v8,compact --variant "$variant" --compact-mode "$mode" --oxreact-bin "$OXREACT_BIN" --runtime-bin "$OXREACT_RUNTIME_BIN" --compact-bin "$OXREACT_COMPACT_BIN" --out "$dir" --timeout-ms 300000 >"$out/$mode-trace.log" 2>&1 || result=$?
    echo "$smoothing $mode DirectWrite sRGB with contrast 1.0 browser trace status $result"
    tail -12 "$out/$mode-trace.log" | cut -c1-340
    echo "$result" >"$out/$mode-trace.status"
    for images in screenshots diffs; do
      if [ -d "$dir/$images" ]; then cp -R "$dir/$images" "$out/$images-$mode"; fi
    done
    if [ -e "$dir/report.json" ]; then cp "$dir/report.json" "$out/traces-$mode.json"; fi
    if [ -e "$dir/accessibility.json" ]; then cp "$dir/accessibility.json" "$out/accessibility-$mode.json"; fi
    if [ "$result" -ne 0 ] || [ ! -s "$out/traces-$mode.json" ]; then failed=1; fi
  done
  echo "$smoothing failed=$failed"
  if [ "$failed" -ne 0 ]; then failures=1; fi
done
exit "$failures"
