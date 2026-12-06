#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Build the matching launcher first and pin its digest into this Linux CLI.
set -euo pipefail
cd "$(dirname "$0")/.."
args=(--locked --profile dist)
dir=$(cargo metadata --no-deps --format-version 1 | node -pe 'JSON.parse(require("fs").readFileSync(0)).target_directory')
if [[ $# -eq 1 ]]; then
  args+=(--target "$1")
  dir="$dir/$1"
elif [[ $# -ne 0 ]]; then
  echo "usage: $0 [linux-target-triple]" >&2
  exit 2
fi
cargo build "${args[@]}" -p squark-appimage
digest=$(sha256sum < "$dir/dist/squark-appimage")
SQUARK_APPIMAGE_LAUNCHER_SHA256="${digest%% *}" cargo build "${args[@]}" -p squark-cli --bin squark
