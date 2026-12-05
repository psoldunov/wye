#!/usr/bin/env bash
# Fails unless the published GitHub release TAG (vVERSION) has SHA256SUMS, its
# SHA256SUMS lists every file a release of VERSION carries
# (require-release-files.sh), and the release has every file listed there.
# release.yml records a release it finds published only after this passes.
#
#   .github/scripts/check-release-assets.sh TAG
#
# Needs gh, with GH_TOKEN and GH_REPO. Writes GitHub error annotations naming
# what is missing. Exit 0 when complete, 1 otherwise.
set -euo pipefail

tag=${1:?usage: check-release-assets.sh TAG}
assets=$(gh release view "$tag" --json assets --jq '.assets[].name')
if ! sums=$(gh release download "$tag" --pattern SHA256SUMS --output -); then
  echo "::error::the published release $tag lacks SHA256SUMS; repair it by hand"
  exit 1
fi
if ! awk '{ sub(/^\*/, "", $2); print $2 }' <<<"$sums" |
  "$(dirname "$0")/require-release-files.sh" "${tag#v}" "SHA256SUMS of the published release $tag"; then
  echo "::error::the published release $tag is incomplete; repair it by hand"
  exit 1
fi
while read -r _ file; do
  file=${file#\*}
  if [ -z "$file" ] || ! grep -qxF -- "$file" <<<"$assets"; then
    echo "::error::the published release $tag lacks ${file:-a file list in SHA256SUMS}; repair it by hand"
    exit 1
  fi
done <<<"$sums"
