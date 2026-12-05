#!/usr/bin/env bash
# Fails unless the published GitHub release TAG has SHA256SUMS and every file
# SHA256SUMS lists. release.yml records a release in nix/release.json without
# publishing it again only after this passes; SHA256SUMS names every package
# and zip the publishing job checked for.
#
#   .github/scripts/check-release-assets.sh TAG
#
# Needs gh, with GH_TOKEN and GH_REPO. Writes a GitHub error annotation naming
# the first missing file. Exit 0 when complete, 1 otherwise.
set -euo pipefail

tag=${1:?usage: check-release-assets.sh TAG}
assets=$(gh release view "$tag" --json assets --jq '.assets[].name')
if ! sums=$(gh release download "$tag" --pattern SHA256SUMS --output -); then
  echo "::error::the published release $tag lacks SHA256SUMS; repair it by hand"
  exit 1
fi
while read -r _ file; do
  file=${file#\*}
  if [ -z "$file" ] || ! grep -qxF -- "$file" <<<"$assets"; then
    echo "::error::the published release $tag lacks ${file:-a file list in SHA256SUMS}; repair it by hand"
    exit 1
  fi
done <<<"$sums"
