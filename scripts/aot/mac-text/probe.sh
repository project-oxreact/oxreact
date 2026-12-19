#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Apply experiment.patch to an isolated Darwin checkout first. Run at repo root.
set -eu
test "$(uname -s)" = Darwin
out=target/mac-text
work=$(mktemp -d target/mac-text-input-XXXXXX)
mkdir -p "$out"
export OXREACT_CONTROL_STDIO=1 OXREACT_COMPACT_WORKERS=1
export OXREACT_BIN=${OXREACT_BIN:-"$PWD/target/dist/oxreact"}
export OXREACT_RUNTIME_BIN=${OXREACT_RUNTIME_BIN:-"$PWD/target/dist/oxreact-runtime"}
export OXREACT_COMPACT_BIN=${OXREACT_COMPACT_BIN:-"$PWD/target/dist/oxreact-compact"}
for file in "$OXREACT_BIN" "$OXREACT_RUNTIME_BIN" "$OXREACT_COMPACT_BIN"; do test -x "$file"; done
for mode in light unhinted core-unsmoothed core-raw core core-22; do
  export OXREACT_MAC_TEXT=$mode
  result=0
  node scripts/with-timeout.mjs 180 node tests/aot/platform/font-probe.mjs "$out/$mode" >"$out/$mode.log" 2>&1 || result=$?
  echo "$mode font probe status $result"
  cat "$out/$mode.log"
  echo "$result" >"$out/$mode.status"
done
for mode in light core-raw core core-22; do
  export OXREACT_MAC_TEXT=$mode
  dir="$work/$mode/list"
  result=0
  node scripts/with-timeout.mjs 300 node scripts/aot/traces.mjs run --fixtures virtual-list --engines chromium,v8,compact --variant B --compact-mode source --oxreact-bin "$OXREACT_BIN" --runtime-bin "$OXREACT_RUNTIME_BIN" --compact-bin "$OXREACT_COMPACT_BIN" --out "$dir" >"$out/$mode-trace.log" 2>&1 || result=$?
  echo "$mode virtual-list status $result"
  tail -12 "$out/$mode-trace.log" | cut -c1-256
  echo "$result" >"$out/$mode-trace.status"
  mkdir -p "$out/$mode/list"
  for entry in report.json accessibility.json screenshots diffs; do
    if [ -e "$dir/$entry" ]; then cp -R "$dir/$entry" "$out/$mode/list/"; fi
  done
done
# Every lane keeps its original exit status and report. This is an experiment.
for f in "$out"/*.status; do if [ "$(cat "$f")" != 0 ]; then exit 1; fi; done
