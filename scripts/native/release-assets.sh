#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Attach the staged, verified bytes to an existing version tag. A retry must
# agree with anything already visible to clients of that release.
set -euo pipefail
dir=${1:?usage: release-assets.sh SOURCE_DIR TAG}
tag=${2:?missing tag}
cd "$dir"
version=$(node -p "require('./runtime-source.json').version")
[[ "$tag" == "v$version" ]] || { echo "source version $version does not match $tag" >&2; exit 1; }
archive="oxreact-runtime-source-$version.tar.gz"
checksum="$archive.sha256"
digest=$(sha256sum < "$archive")
[[ "${digest%% *}" == "$(node -p "require('./runtime-source.json').sha256")" ]]
printf '%s  %s\n' "${digest%% *}" "$archive" | cmp - "$checksum"
if ! assets=$(gh release view "$tag" --json assets --jq '.assets[].name'); then
  gh release create "$tag" "$archive" "$checksum" --verify-tag --generate-notes
  exit
fi
remote=$(mktemp -d)
trap 'rm -rf "$remote"' EXIT
missing=()
for file in "$archive" "$checksum"; do
  if grep -Fxq "$file" <<< "$assets"; then
    gh release download "$tag" --pattern "$file" --dir "$remote"
    cmp -- "$remote/$file" "$file"
  else
    missing+=("$file")
  fi
done
if (( ${#missing[@]} )); then
  gh release upload "$tag" "${missing[@]}"
fi
