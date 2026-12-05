#!/usr/bin/env bash
# Fails unless the file names on stdin, one a line, hold every file a Wye
# release of VERSION carries besides SHA256SUMS: the six packages and the three
# browser extension zips. release.yml runs it on what it built, and
# check-release-assets.sh on the SHA256SUMS of a published release.
#
#   .github/scripts/require-release-files.sh VERSION WHERE [DIST] < NAMES
#
# WHERE names the list in the errors. DIST is the dist tag both RPMs must carry,
# such as fc45; by default any Fedora's, since a release being recorded may be
# older than the current build image. Writes a GitHub error annotation for each
# missing file. Exit 0 when all are listed, 1 otherwise.
set -euo pipefail

version=${1:?usage: require-release-files.sh VERSION WHERE [DIST]}
where=${2:?usage: require-release-files.sh VERSION WHERE [DIST]}
dist=${3:-fc*}
names=$(cat)
status=0
for file in \
  "wye_${version}_amd64.deb" "wye_${version}_arm64.deb" \
  "wye-${version}-1.${dist}.x86_64.rpm" "wye-${version}-1.${dist}.aarch64.rpm" \
  "Wye-${version}-x86_64.AppImage" "Wye-${version}-aarch64.AppImage" \
  "wye-extension-firefox-${version}.zip" "wye-extension-chromium-${version}.zip" \
  "wye-extension-chromium-webstore-${version}.zip"; do
  found=false
  while IFS= read -r name; do
    # shellcheck disable=SC2053 # $file is a pattern: its DIST may be fc*
    if [[ $name == $file ]]; then found=true; fi
  done <<<"$names"
  if [ "$found" = false ]; then
    echo "::error::$where lacks $file; it lists: ${names//$'\n'/ }"
    status=1
  fi
done
exit "$status"
