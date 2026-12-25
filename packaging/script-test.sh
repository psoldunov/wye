#!/usr/bin/env bash
# Tests of the packaging and release scripts that need no package and no
# container: the AppImage's AppRun against a stand-in AppDir, smoke-test.sh's
# library checks against a failing ldd and a failing bundled loader, the
# release workflow's file checks against a stand-in gh, the RPM test's choice
# of package and the .deb and AppImage tests without a dist/ against a stand-in
# docker, and the source tarball of the builds.
#
#   packaging/script-test.sh
#
# Needs Linux with flock and jq. Prints one line per failed check, exits 1
# when any check failed.
# shellcheck disable=SC2034,SC2329 # stubs and variables read by the functions eval'd from smoke-test.sh
set -uo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(dirname "$here")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failures=0

# Record a check: $1 describes it, the rest is the command that must succeed.
# Prints a line on failure. Exit 0.
check() {
  local what=$1
  shift
  if ! "$@"; then
    echo "FAIL: $what"
    failures=$((failures + 1))
  fi
}

# Whether symlink $1 has target $2. No output.
links_to() { [ "$(readlink "$1")" = "$2" ]; }

# Whether nothing, not even a dangling link, is at $1. No output.
absent() { [ ! -e "$1" ] && [ ! -L "$1" ]; }

appdir=$work/AppDir
templates=$appdir/share/wye-appimage
mkdir -p "$appdir/libexec" "$templates/applications" "$templates/dbus-1/services" \
  "$templates/icons/hicolor/32x32/apps" "$templates/gnome-shell/extensions/wye@dev.soldunov"
cp "$root/data/applications/dev.soldunov.wye.desktop" "$templates/applications/"
cp "$root"/data/dbus/*.service.in "$templates/dbus-1/services/"
echo '<svg/>' >"$templates/icons/hicolor/32x32/apps/dev.soldunov.wye.svg"
echo stamp >"$templates/gnome-shell/extensions/wye@dev.soldunov/.x-wye-appimage"
# AppRun with the fallback system data directories swapped for one of
# the test's own, so that a Wye installed on this machine does not count.
apprun_script=$work/AppRun system=$work/system
sed "s|/usr/local/share[: ]/usr/share|$system|" "$here/appimage/AppRun" >"$apprun_script"
check "AppRun's system data directories are swapped out" grep -qF "$system" "$apprun_script"
for program in wye wye-native-host; do
  printf '#!/bin/sh\nexit 0\n' >"$appdir/libexec/$program"
  chmod 755 "$appdir/libexec/$program"
done
printf '#!/bin/sh\necho "$*" >>"%s"\n[ ! -e "%s" ]\n' "$work/wye.log" "$work/wye.fails" \
  >"$appdir/libexec/wye"

# Start a clean session: an empty HOME and runtime directory, named $1.
# Sets home, runtime, entry and bin. Exit 0.
session() {
  home=$work/$1/home runtime=$work/$1/runtime
  entry=$home/.local/share/applications/dev.soldunov.wye.desktop
  bin=$home/.local/bin
  mkdir -p "$bin" "$runtime"
}

# Run AppRun in the current session as the AppImage $1 with the rest as its
# arguments. Uses TEST_DATA_DIRS when set. Stderr goes to $work/stderr.
# Exit: AppRun's.
apprun() {
  local appimage=$1
  shift
  env -i PATH="$PATH" HOME="$home" XDG_RUNTIME_DIR="$runtime" XDG_DATA_DIRS="${TEST_DATA_DIRS-$work/none}" \
    APPDIR="$appdir" APPIMAGE="$appimage" sh "$apprun_script" "$@" 2>"$work/stderr"
}

# Put an rm first on $work/stubs that fails for the path $1 and hands every
# other call to the real one. No output. Exit 0.
unremovable() {
  mkdir -p "$work/stubs"
  # shellcheck disable=SC2016 # the stub expands $@ and $arg, not this script
  printf '#!/bin/sh\nfor arg; do [ "$arg" = "%s" ] && exit 1; done\nexec "%s" "$@"\n' \
    "$1" "$(command -v rm)" >"$work/stubs/rm"
  chmod 755 "$work/stubs/rm"
}

old="$work/apps/Wye 1 \\ x.AppImage"
new=$work/apps/Wye-2.AppImage
theirs=$work/apps/launcher.AppImage

session upgrade
apprun "$old"
check "the first start links wye" links_to "$bin/wye" "$old"
apprun "$new"
check "an upgrade takes over wye" links_to "$bin/wye" "$new"
check "an upgrade takes over wye-native-host" links_to "$bin/wye-native-host" "$new"
apprun "$old" --remove-integration >/dev/null
check "removal by another version removes the recorded link" absent "$bin/wye"
check "removal removes the desktop entry" absent "$entry"

session foreign
apprun "$old"
ln -sfn "$theirs" "$bin/wye"
apprun "$new"
check "a start leaves a link to another AppImage" links_to "$bin/wye" "$theirs"
check "the start reports the link left alone" grep -qF "$bin/wye" "$work/stderr"
apprun "$new" --remove-integration >/dev/null
check "removal leaves a link to another AppImage" links_to "$bin/wye" "$theirs"
check "removal reports the link it left" grep -qF "left $bin/wye -> $theirs" "$work/stderr"
check "removal still removes its own link" absent "$bin/wye-native-host"

session unrecorded
ln -s "$theirs" "$bin/wye"
apprun "$new"
check "a first start leaves an unrecorded AppImage link" links_to "$bin/wye" "$theirs"

session host
ARGS=(wye-native-host chrome-extension://test/)
apprun "$new" "${ARGS[@]}"
check "a native-host start runs" test $? -eq 0
check "a native-host start integrates nothing" absent "$entry"

session locked
apprun "$old"
exec 7>>"$home/.local/state/wye-appimage.lock"
flock 7
apprun "$old" --remove-integration >/dev/null 7>&-
check "removal under a held lock exits 1" test $? -eq 1
check "removal under a held lock removes nothing" test -f "$entry"
apprun "$new" 7>&-
check "a start under a held lock still runs" test $? -eq 0
check "a start under a held lock writes nothing" links_to "$bin/wye" "$old"
runtime=$work/locked/no-such-runtime
apprun "$old" --remove-integration >/dev/null 7>&-
check "a caller with another runtime directory waits for the same lock" test $? -eq 1
check "a caller with another runtime directory removes nothing" test -f "$entry"
exec 7>&-

session unopenable
mkdir -p "$home/.local/state/wye-appimage.lock"
apprun "$new"
check "a start that cannot open the lock still runs" test $? -eq 0
check "a start that cannot open the lock writes nothing" absent "$entry"
check "it says so, not that the lock is held" grep -qF "cannot open the lock file" "$work/stderr"
apprun "$new" --remove-integration >/dev/null
check "removal that cannot open the lock exits 1" test $? -eq 1

session default
apprun "$old"
: >"$work/wye.log"
apprun "$old" --remove-integration >/dev/null
check "removal gives the default browser back (DEF-05)" grep -qx "default unset" "$work/wye.log"

session unrestorable
apprun "$old"
: >"$work/wye.fails"
apprun "$old" --remove-integration >/dev/null
check "removal that cannot give the default browser back exits 1 (DEF-05)" test $? -eq 1
check "it keeps the desktop entry (DEF-05)" test -f "$entry"
check "it keeps the links" links_to "$bin/wye" "$old"
check "it keeps the D-Bus file" test -f "$home/.local/share/dbus-1/services/dev.soldunov.wye.service"
check "it says how to retry" grep -qF -- "--remove-integration again" "$work/stderr"
rm "$work/wye.fails"

session shadowed
apprun "$old"
mkdir -p "$system/applications" "$system/browser dir"
printf '#!/bin/sh\nexit 0\n' >"$system/browser dir/wye"
chmod 755 "$system/browser dir/wye"
sed "s|^Exec=wye |Exec=\"$system/browser dir/wye\" |" "$templates/applications/dev.soldunov.wye.desktop" \
  >"$system/applications/dev.soldunov.wye.desktop"
: >"$work/wye.log"
TEST_DATA_DIRS=relative:: apprun "$old" --remove-integration >/dev/null
check "removal leaves another installation's default alone (DEF-05)" test ! -s "$work/wye.log"

session spaced-replacement
apprun "$old"
check "the whitespace fixture starts with an integrated entry" test -f "$entry"
printf '%s\n' '[Desktop Entry]' 'Type = Application ' 'Name = Wye' \
  "Exec = \"$system/browser dir/wye\" %U" "TryExec=$system/browser dir/wye " \
  >"$system/applications/dev.soldunov.wye.desktop"
: >"$work/wye.log"
TEST_DATA_DIRS=$system apprun "$old" --remove-integration >/dev/null
check "removal with a whitespace-padded replacement succeeds" test $? -eq 0
check "removal deletes the integrated entry" absent "$entry"
check "desktop entry whitespace does not prevent hand-back to a replacement (DEF-05)" \
  test ! -s "$work/wye.log"

session linked-replacement
mkdir -p "${old%/*}"
printf '#!/bin/sh\nexit 0\n' >"$old"
chmod 755 "$old"
apprun "$old"
ln -s "$bin/wye" "$work/replacement-hop"
ln -s replacement-hop "$work/replacement-wye"
printf '%s\n' '[Desktop Entry]' 'Type=Application' 'Name=Wye' \
  "Exec=\"$work/replacement-wye\" %U" >"$system/applications/dev.soldunov.wye.desktop"
: >"$work/wye.log"
TEST_DATA_DIRS=$system apprun "$old" --remove-integration >/dev/null
check "an executable linked through the integrated shortcut cannot replace it (DEF-05)" \
  grep -qx "default unset" "$work/wye.log"
rm "$old"
sed "s|^Exec=wye |Exec=\"$system/browser dir/wye\" |" "$templates/applications/dev.soldunov.wye.desktop" \
  >"$system/applications/dev.soldunov.wye.desktop"

session outside-data-dirs
TEST_DATA_DIRS=$work/none apprun "$old"
check "an installation outside XDG_DATA_DIRS does not block integration" test -f "$entry"
: >"$work/wye.log"
TEST_DATA_DIRS=$work/none apprun "$old" --remove-integration >/dev/null
check "an installation outside XDG_DATA_DIRS does not keep the default (DEF-05)" \
  grep -qx "default unset" "$work/wye.log"

session invalid-replacement
rm "$system/applications/dev.soldunov.wye.desktop"
apprun "$old"
: >"$system/applications/dev.soldunov.wye.desktop"
: >"$work/wye.log"
TEST_DATA_DIRS=$system apprun "$old" --remove-integration >/dev/null
check "an empty desktop entry does not keep the default (DEF-05)" \
  grep -qx "default unset" "$work/wye.log"

session missing-replacement-exec
apprun "$old"
sed "s|^Exec=wye |Exec=$work/missing/wye |" "$templates/applications/dev.soldunov.wye.desktop" \
  >"$system/applications/dev.soldunov.wye.desktop"
: >"$work/wye.log"
TEST_DATA_DIRS=$system apprun "$old" --remove-integration >/dev/null
check "a desktop entry with no executable does not keep the default (DEF-05)" \
  grep -qx "default unset" "$work/wye.log"
rm -rf "$system"

session dangling
apprun "$old"
ln -sfn "$theirs" "$home/.local/share/dbus-1/services/dev.soldunov.wye.service"
: >"$work/wye.log"
apprun "$old" --remove-integration >/dev/null
check "a dangling D-Bus link is no replacement: the default is given back (DEF-05)" \
  grep -qx "default unset" "$work/wye.log"

session installed
mkdir -p "$system/applications"
cp "$templates/applications/dev.soldunov.wye.desktop" "$system/applications/"
TEST_DATA_DIRS=$system apprun "$new"
check "another installation's start writes no desktop entry" absent "$entry"
check "another installation's start makes no link" absent "$bin/wye"
rm -rf "$system"

session stuck-link
apprun "$old"
unremovable "$bin/wye"
PATH=$work/stubs:$PATH apprun "$old" --remove-integration >/dev/null
check "removal that leaves a link exits 1" test $? -eq 1
check "removal that leaves a link keeps the desktop entry that records it" test -f "$entry"
check "removal that leaves a link names it" grep -qF "$bin/wye" "$work/stderr"
check "removal that leaves a link removes the other" absent "$bin/wye-native-host"

session stuck-file
apprun "$old"
service=$home/.local/share/dbus-1/services/dev.soldunov.wye.service
unremovable "$service"
PATH=$work/stubs:$PATH apprun "$old" --remove-integration >/dev/null
check "removal that leaves a file exits 1" test $? -eq 1
check "removal that leaves a file names it" grep -qF "$service" "$work/stderr"
check "removal that leaves a file still removes the links" absent "$bin/wye"

# Print the definition of smoke-test.sh's function $1. Exit 0.
smoke_function() { sed -n "/^$1() {\$/,/^}\$/p" "$here/smoke-test.sh"; }

# Stand-in for smoke-test.sh's pass: print $* as a PASS line. Exit 0.
pass() { echo "PASS: $*"; }

# Stand-in for smoke-test.sh's fail: print $* as a FAIL line. Exit 0.
fail() { echo "FAIL: $*"; }

# Stand-in for ldd: print $ldd_text, whatever the arguments. Exit $ldd_rc.
ldd() {
  echo "$ldd_text"
  return "$ldd_rc"
}

# Stand-in for file(1), absent on some test hosts: no output. Exit 0.
file() { :; }

# Run smoke-test.sh's check_libraries against an ldd that exits $1 after
# printing $2. Prints the check's PASS or FAIL lines. Exit 0.
libraries_with_ldd() {
  (
    eval "$(smoke_function check_libraries)"
    ldd_rc=$1 ldd_text=$2
    binaries=(wye) bindir=$appdir/libexec logs=$work
    check_libraries
  )
}

# Run the AppImage library check against a stub loader. Arguments: listing
# kind (inside, outside, empty or failing), optional lib.path location.
# Prints the check results. Exit: the library check's.
libraries_with_loader() {
  (
    eval "$(smoke_function check_appimage_libraries)"
    scratch=$(mktemp -d "$work/loader.XXXXXX") logs=$work appimage=$work/fake.AppImage
    binaries=(wye wye-native-host wye-ui wye-gtk)
    printf '#!/bin/sh\nmkdir -p x/lib x/shared/bin\n: >x/AppRun.sh\n: >%s\n' "${2:-x/lib/lib.path}" >"$appimage"
    cat >>"$appimage" <<'APPIMAGE'
touch x/shared/bin/wye x/shared/bin/wye-native-host x/shared/bin/wye-ui x/shared/bin/wye-gtk
cat >x/lib/ld-linux-test.so.1 <<'LOADER'
#!/bin/sh
[ "$#" -eq 5 ] && [ "$1" = --inhibit-cache ] && [ "$2" = --library-path ] &&
  [ "$3" = "${0%/*}" ] && [ "$4" = --list ] && [ -f "$5" ] || exit 2
printf '%s\n' "${5##*/}" >>"$LOADER_CALLS"
case $LOADER_LISTING in
  inside) printf 'libc.so => %s/libc.so (0x1234)\n' "$3" ;;
  outside) printf 'libc.so => /lib/libc.so (0x1234)\n' ;;
  empty) exit 0 ;;
  failing) exit 127 ;;
esac
LOADER
chmod 755 x/lib/ld-linux-test.so.1
APPIMAGE
    chmod 755 "$appimage"
    LOADER_LISTING=$1 LOADER_CALLS=$work/loader-$1.log check_appimage_libraries
  )
}

check "a working ldd passes" grep -q '^PASS' <<<"$(libraries_with_ldd 0 'libc.so => /lib/libc.so')"
check "a failing ldd fails" grep -q '^FAIL' <<<"$(libraries_with_ldd 1 'ldd: cannot execute')"
check "a failing bundled loader fails" grep -q '^FAIL.*loader exited 127' <<<"$(libraries_with_loader failing)"
loaded=$(libraries_with_loader inside)
for program in wye wye-native-host wye-ui wye-gtk; do
  check "the bundled loader lists libraries for $program" \
    grep -qx "PASS: libraries of $program: all 1 from the AppImage" <<<"$loaded"
done
check "the loader gets all four program paths" diff -u \
  <(printf '%s\n' wye wye-native-host wye-ui wye-gtk) "$work/loader-inside.log"
check "an empty bundled loader listing fails" grep -q '^FAIL' <<<"$(libraries_with_loader empty)"
check "an outside dependency fails" grep -q '^FAIL.*/lib/libc.so' <<<"$(libraries_with_loader outside)"
check "an AppImage without lib.path fails" grep -q '^FAIL.*lib.path' <<<"$(libraries_with_loader inside /dev/null)"

# A gh that reads release metadata from $GH_ASSETS, downloads $GH_SUMS, and
# streams the fixture payload for the legacy asset without a digest.
mkdir -p "$work/gh"
cat >"$work/gh/gh" <<'GH'
#!/bin/sh
case $2 in
  view)
    if [ "$#" -eq 7 ]; then
      jq -r '.assets[].name' "$GH_ASSETS"
    else
      cat "$GH_ASSETS"
    fi
    ;;
  download) cat "$GH_SUMS" ;;
  -H)
    [ "$1" = api ] && [ "$3" = 'Accept: application/octet-stream' ] &&
      [ "$4" = 'https://api.github.com/repos/example/wye/releases/assets/1' ] || exit 2
    printf 'fixture payload\n'
    ;;
  *) exit 2 ;;
esac
GH
chmod 755 "$work/gh/gh"

# Check SHA256SUMS file $1 against the remaining asset names, with an optional
# digest override or missing digest for the first .deb. Write output to
# $work/assets.log and return the validator's status.
published_release() {
  local sums=$1
  shift
  jq -n --arg digest "sha256:$digest" --argjson override "${asset_digest_override:-null}" \
    --argjson legacy "${legacy_asset:-false}" --args '
    {assets: [$ARGS.positional[] | {
      name: .,
      digest: (if . != "wye_1.2.3_amd64.deb" then $digest
               elif $legacy then null
               else $override // $digest end),
      apiUrl: "https://api.github.com/repos/example/wye/releases/assets/1"
    }]}' "$@" >"$work/assets"
  PATH=$work/gh:$PATH GH_ASSETS=$work/assets GH_SUMS=$sums \
    bash "$root/.github/scripts/check-release-assets.sh" v1.2.3 >"$work/assets.log" 2>&1
}

# Print the files a release of version 1.2.3 carries besides SHA256SUMS, one a
# line, its RPMs built on the Fedora whose dist tag is $1. Exit 0.
release_files() {
  printf '%s\n' wye_1.2.3_amd64.deb wye_1.2.3_arm64.deb \
    "wye-1.2.3-1.$1.x86_64.rpm" "wye-1.2.3-1.$1.aarch64.rpm" \
    Wye-1.2.3-x86_64.AppImage Wye-1.2.3-aarch64.AppImage \
    wye-extension-firefox-1.2.3.zip wye-extension-chromium-1.2.3.zip \
    wye-extension-chromium-webstore-1.2.3.zip
}

# The SHA-256 digest of the fixture payload.
digest=$(printf 'fixture payload\n' | sha256sum | cut -d ' ' -f 1)

# Write to $1 a SHA256SUMS that lists the file names on stdin. Exit 0.
sums_of() { sed "s/^/$digest  /" >"$1"; }

sums=$work/SHA256SUMS
mapfile -t complete < <(release_files fc45)
release_files fc45 | sums_of "$sums"
check "a complete release passes" published_release "$sums" SHA256SUMS "${complete[@]}"
asset_digest_override=\"sha256:$(printf '%064d' 0)\" \
  published_release "$sums" SHA256SUMS "${complete[@]}"
check "a release with a mismatched asset digest fails" test $? -eq 1
check "the digest mismatch names the asset" \
  grep -qF "has a SHA-256 mismatch for wye_1.2.3_amd64.deb" "$work/assets.log"
legacy_asset=true check "a legacy asset with matching downloaded bytes passes" \
  published_release "$sums" SHA256SUMS "${complete[@]}"
sed "1s/^$digest/$(printf '%064d' 0)/" "$sums" >"$work/SHA256SUMS.mismatch"
legacy_asset=true published_release "$work/SHA256SUMS.mismatch" SHA256SUMS "${complete[@]}"
check "a legacy asset with mismatched downloaded bytes fails" test $? -eq 1
check "the legacy digest mismatch names the asset" \
  grep -qF "has a SHA-256 mismatch for wye_1.2.3_amd64.deb" "$work/assets.log"
mapfile -t older < <(release_files fc44)
release_files fc44 | sums_of "$work/SHA256SUMS.fc44"
check "a release built on an older Fedora passes" \
  published_release "$work/SHA256SUMS.fc44" SHA256SUMS "${older[@]}"
published_release "$sums" SHA256SUMS "${complete[@]:1}"
check "a release lacking a listed file fails" test $? -eq 1
check "the failure names the missing file" grep -qF "lacks wye_1.2.3_amd64.deb" "$work/assets.log"
echo wye_1.2.3_amd64.deb | sums_of "$work/SHA256SUMS.partial"
published_release "$work/SHA256SUMS.partial" SHA256SUMS wye_1.2.3_amd64.deb
check "a release whose SHA256SUMS lists only some release files fails" test $? -eq 1
check "the failure names a file SHA256SUMS leaves out" \
  grep -qF "lacks Wye-1.2.3-x86_64.AppImage" "$work/assets.log"
published_release "$sums" SHA256SUMS "${complete[@]}" wye-1.2.3-1.fc44.x86_64.rpm
check "a release with a file SHA256SUMS does not list fails" test $? -eq 1
check "the failure names the unlisted file" \
  grep -qF "wye-1.2.3-1.fc44.x86_64.rpm, which its SHA256SUMS does not list" "$work/assets.log"
sed 's/^[[:xdigit:]]*/0123/' "$sums" >"$work/SHA256SUMS.truncated"
published_release "$work/SHA256SUMS.truncated" SHA256SUMS "${complete[@]}"
check "a release whose SHA256SUMS has truncated digests fails" test $? -eq 1
check "the failure quotes a bad line" grep -qF "0123  wye_1.2.3_amd64.deb" "$work/assets.log"
published_release "$work/no-such-sums" "${complete[@]}"
check "a release without SHA256SUMS fails" test $? -eq 1
check "the failure names SHA256SUMS" grep -qF "lacks SHA256SUMS" "$work/assets.log"

# Run the publishing job's file check on a build of version 1.2.3 whose RPMs
# carry the dist tag $1, asking for fc45. Its output goes to $work/assets.log.
# Exit: the check's.
built_packages() {
  release_files "$1" |
    bash "$root/.github/scripts/require-release-files.sh" 1.2.3 "the build" fc45 \
      >"$work/assets.log" 2>&1
}

check "a complete build passes" built_packages fc45
built_packages fc44
check "a build with the RPMs of another Fedora fails" test $? -eq 1
check "the failure names the RPM it wanted" \
  grep -qF "lacks wye-1.2.3-1.fc45.x86_64.rpm" "$work/assets.log"

# A tree with the RPM test, a smoke test it only looks for, and the RPMs of two
# Fedora releases, the older one written last.
rpm_tree=$work/rpm-tree arch=$(uname -m)
mkdir -p "$rpm_tree/packaging/rpm" "$rpm_tree/dist" "$work/docker"
cp "$here/rpm/test.sh" "$rpm_tree/packaging/rpm/"
printf '[workspace.package]\nversion = "1.2.3"\n' >"$rpm_tree/Cargo.toml"
: >"$rpm_tree/packaging/smoke-test.sh"
chmod 755 "$rpm_tree/packaging/smoke-test.sh"
: >"$rpm_tree/dist/wye-1.2.3-1.fc45.$arch.rpm"
: >"$rpm_tree/dist/wye-1.2.3-1.fc44.$arch.rpm"
# A docker whose container is Fedora $FEDORA_TAG: it writes each file copied in
# to $DOCKER_LOG and hands out empty smoke test results.
cat >"$work/docker/docker" <<'DOCKER'
#!/bin/sh
case $1 in
  run) echo box ;;
  exec) case "$*" in *" rpm -E "*) echo "$FEDORA_TAG" ;; esac ;;
  cp)
    case $2 in
      box:*) mkdir -p "$3/screenshots" "$3/logs" ;;
      *) echo "$2" >>"$DOCKER_LOG" ;;
    esac
    ;;
esac
DOCKER
chmod 755 "$work/docker/docker"

# Run the RPM test of $rpm_tree in a container of Fedora dist tag $1 with the
# rest as its arguments. The package it copied in is the line of
# $work/docker.log; its output goes to $work/rpm.log. Exit: the test's.
rpm_test() {
  local tag=$1
  shift
  : >"$work/docker.log"
  DOCKER=$work/docker/docker FEDORA_TAG=$tag DOCKER_LOG=$work/docker.log \
    bash "$rpm_tree/packaging/rpm/test.sh" "$@" >"$work/rpm.log" 2>&1
}

check "the RPM test runs" rpm_test .fc45
check "it installs the RPM of the container's Fedora" \
  grep -qxF "$rpm_tree/dist/wye-1.2.3-1.fc45.$arch.rpm" "$work/docker.log"
rpm_test .fc46
check "without an RPM of the container's Fedora it fails" test $? -eq 1
check "the failure names the RPM it wanted" grep -qF "wye-1.2.3-1.fc46.$arch.rpm" "$work/rpm.log"
check "a named RPM is installed whatever the container" \
  rpm_test .fc46 "$rpm_tree/dist/wye-1.2.3-1.fc44.$arch.rpm"
check "it installs the named RPM" \
  grep -qxF "$rpm_tree/dist/wye-1.2.3-1.fc44.$arch.rpm" "$work/docker.log"

: >"$work/wye.deb"
: >"$work/Wye.AppImage"
# A docker whose container passes: it reads its input and answers an empty tar.
printf '#!/bin/sh\ncat >/dev/null\ntar -c -f - -T /dev/null\n' >"$work/docker/passing"
chmod 755 "$work/docker/passing"

# Run the test of format $1 (deb or appimage), with the rest as its arguments,
# in a checkout that never built a package: it has no dist/. Its output goes to
# $work/fresh.log. Exit: the test's.
fresh_test() {
  local format=$1 tree
  shift
  tree=$(mktemp -d "$work/fresh.XXXXXX")
  mkdir -p "$tree/packaging/$format"
  cp "$here/$format/test.sh" "$tree/packaging/$format/"
  cp "$rpm_tree/Cargo.toml" "$tree/"
  : >"$tree/packaging/smoke-test.sh"
  : >"$tree/packaging/script-test.sh"
  DOCKER=$work/docker/passing WYE_APPIMAGE_TEST_IMAGES=debian:12 \
    bash "$tree/packaging/$format/test.sh" "$@" >"$work/fresh.log" 2>&1
}

check "the .deb test takes a package in a checkout without dist/" fresh_test deb "$work/wye.deb"
check "the AppImage test takes one there too" fresh_test appimage "$work/Wye.AppImage"
fresh_test deb
check "without a .deb or a dist/ the test fails" test $? -eq 1
check "the failure says how to get a .deb" grep -qF "run packaging/deb/build.sh first" "$work/fresh.log"

# Run the command $@ without the user's and the system's git configuration and
# ignore files. Exit: the command's.
without_git_config() (
  export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 XDG_CONFIG_HOME=$work/none
  "$@"
)

# A checkout with a nested file, a symlink, an ignored file and a deleted one.
source_tree=$work/source-tree
mkdir -p "$source_tree/a/b"
echo ignored >"$source_tree/.gitignore"
: >"$source_tree/a/b/file"
: >"$source_tree/a.txt"
: >"$source_tree/ignored"
: >"$source_tree/deleted"
ln -s b/file "$source_tree/a/link"
without_git_config git -C "$source_tree" init -q --template=
without_git_config git -C "$source_tree" add deleted
rm "$source_tree/deleted"
# shellcheck source=packaging/source-tarball.sh
. "$here/source-tarball.sh"
check "the source tarball is written" without_git_config source_tarball "$source_tree" 1.2.3 "$work/source.tar.gz"
check "it holds the files git would commit, each directory right before its contents" \
  test "$(tar -tzf "$work/source.tar.gz" | tr '\n' ' ')" = \
  "wye-1.2.3/.gitignore wye-1.2.3/a/ wye-1.2.3/a/b/ wye-1.2.3/a/b/file wye-1.2.3/a/link wye-1.2.3/a.txt "
check "a symlink keeps its target" \
  grep -qF "wye-1.2.3/a/link -> b/file" <(tar -tvzf "$work/source.tar.gz")

if [ "$failures" -gt 0 ]; then
  echo "script-test: $failures check(s) failed"
  exit 1
fi
echo "script-test: every check passed"
