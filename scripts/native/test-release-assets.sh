#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
set -euo pipefail
release=$(cd "$(dirname "$0")" && pwd)/release-assets.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir cli staged remote
export MOCK_RELEASE="$work/remote" PATH="$work/cli:$PATH"
cat > cli/gh <<'MOCK'
#!/usr/bin/env bash
set -eu
case "$2" in
  view) test -f "$MOCK_RELEASE/.tag" && ls "$MOCK_RELEASE" ;;
  create) cp "$4" "$5" "$MOCK_RELEASE"; touch "$MOCK_RELEASE/.tag" ;;
  download) cp "$MOCK_RELEASE/$5" "$7/" ;;
  upload) shift 3; cp "$@" "$MOCK_RELEASE/" ;;
  *) exit 99 ;;
esac
MOCK
chmod +x cli/gh
archive=oxreact-runtime-source-1.2.3.tar.gz
(cd staged && printf 'source' > "$archive" && sha256sum "$archive" > "$archive.sha256")
hash=$(sha256sum < "staged/$archive")
printf '{"version":"1.2.3","sha256":"%s"}\n' "${hash%% *}" > staged/runtime-source.json
"$release" staged v1.2.3
"$release" staged v1.2.3
rm "remote/$archive.sha256"
"$release" staged v1.2.3
cmp "remote/$archive.sha256" "staged/$archive.sha256"
printf 'different' > "remote/$archive"
if "$release" staged v1.2.3; then exit 1; fi
[[ $(cat "remote/$archive") == different ]]
if "$release" staged v2.0.0; then exit 1; fi
