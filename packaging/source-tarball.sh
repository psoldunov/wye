# Sourced by packaging/rpm/build.sh and packaging/appimage/build.sh.
# shellcheck shell=bash

# Write the source tarball of the checkout $1 at version $2 to $3, with scratch
# files next to it. It holds what git would see in a commit of the working tree
# now (tracked files that still exist plus untracked files that are not
# ignored), under wye-VERSION/. No output. Exit 0, or that of the step that
# failed.
#
# The files' parent directories go in as entries of their own so their mtimes
# survive extraction: wye-ui's build script watches directories, and a directory
# that looks new reruns it (and rebuilds wye-ui and wye-gtk) on every build. The
# order is depth-first (`/` sorts before every other byte), each directory right
# before its contents: tar sets a directory's mtime once it has left it, so a
# directory revisited later would get the extraction time. The S flag of the
# transform leaves symlink targets alone.
source_tarball() (
  set -euo pipefail
  local version=$2 tarball=$3 file dir
  cd "$1"
  git ls-files -z --cached --others --exclude-standard |
    while IFS= read -r -d '' file; do
      if [ -f "$file" ] || [ -L "$file" ]; then printf '%s\0' "$file"; fi
    done >"$tarball.files"
  declare -A seen=()
  while IFS= read -r -d '' dir; do
    while [ "${dir%/*}" != "$dir" ]; do
      dir=${dir%/*}
      if [ -n "${seen[$dir]:-}" ]; then break; fi
      seen[$dir]=1
      printf '%s\0' "$dir"
    done
  done <"$tarball.files" >"$tarball.dirs"
  cat "$tarball.dirs" "$tarball.files" | tr '/' '\001' | LC_ALL=C sort -z | tr '\001' '/' |
    tar --null --no-recursion --files-from=- --transform "s|^|wye-$version/|S" \
      --owner=0 --group=0 --numeric-owner -czf "$tarball"
  rm "$tarball.files" "$tarball.dirs"
)
