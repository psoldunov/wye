#!/usr/bin/env bash
# Fails unless the GitHub release TAG (vVERSION), published or still a draft, has
# SHA256SUMS, every line of it is a SHA-256 checksum, it lists every file a
# release of VERSION carries (require-release-files.sh), and the release has
# exactly the files it lists besides SHA256SUMS, with matching digests.
# release.yml publishes a draft it finishes, and records a release it finds
# published, only after this passes.
#
#   .github/scripts/check-release-assets.sh TAG
#
# Needs jq, sha256sum and gh with GH_TOKEN and GH_REPO. Writes GitHub error
# annotations naming what is wrong. Exit 0 when complete, 1 otherwise.
set -euo pipefail

tag=${1:?usage: check-release-assets.sh TAG}
release=$(gh release view "$tag" --json assets)
assets=$(jq -r '.assets[].name' <<<"$release")

# Writes $1, what is wrong with the release, as a GitHub error annotation.
# Exit 1, ending the script.
fail() {
  echo "::error::the release $tag $1; repair it by hand"
  exit 1
}

if ! sums=$(gh release download "$tag" --pattern SHA256SUMS --output -); then
  fail "lacks SHA256SUMS"
fi
if bad=$(grep -vE '^[0-9a-fA-F]{64} [ *].' <<<"$sums"); then
  fail "has lines in SHA256SUMS that are no SHA-256 checksum: ${bad//$'\n'/, }"
fi
listed=$(sed -E 's/^.{64} [ *]//' <<<"$sums")
if ! "$(dirname "$0")/require-release-files.sh" "${tag#v}" "SHA256SUMS of the release $tag" <<<"$listed"; then
  fail "is incomplete"
fi
while IFS= read -r asset; do
  [ "$asset" = SHA256SUMS ] || grep -qxF -- "$asset" <<<"$listed" ||
    fail "has $asset, which its SHA256SUMS does not list"
done <<<"$assets"
while IFS= read -r line; do
  expected=${line:0:64}
  file=${line:66}
  asset=$(jq -c --arg file "$file" '.assets[] | select(.name == $file)' <<<"$release")
  [ -n "$asset" ] || fail "lacks $file"
  digest=$(jq -r '.digest // empty' <<<"$asset")
  if [ -z "$digest" ]; then
    url=$(jq -er '.apiUrl' <<<"$asset")
    if ! downloaded=$(gh api -H 'Accept: application/octet-stream' "$url" | sha256sum); then
      fail "could not download $file to verify its SHA-256"
    fi
    digest="sha256:${downloaded%% *}"
  fi
  [ "${digest,,}" = "sha256:${expected,,}" ] || fail "has a SHA-256 mismatch for $file"
done <<<"$sums"
