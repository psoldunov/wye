#!/usr/bin/env bash
# Tests of the packaging and release scripts that need no package and no
# container: the AppImage's AppRun against a stand-in AppDir, smoke-test.sh's
# library checks against a failing ldd and a failing bundled loader, and the
# release workflow's asset check against a stand-in gh.
#
#   packaging/script-test.sh
#
# Needs Linux with flock. Prints one line per failed check; exits 1 when any
# check failed.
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
# AppRun with the system data directories it always searches swapped for one of
# the test's own, so that a Wye installed on this machine does not count.
apprun_script=$work/AppRun system=$work/system
sed "s|/usr/local/share /usr/share\$|'$system'|" "$here/appimage/AppRun" >"$apprun_script"
check "AppRun's system data directories are swapped out" grep -qF "'$system'" "$apprun_script"
for program in wye wye-native-host; do
  printf '#!/bin/sh\nexit 0\n' >"$appdir/libexec/$program"
  chmod 755 "$appdir/libexec/$program"
done
printf '#!/bin/sh\necho "$*" >>"%s"\n' "$work/wye.log" >"$appdir/libexec/wye"

# Start a clean session: an empty HOME and runtime directory, named $1.
# Sets home, runtime, entry and bin. Exit 0.
session() {
  home=$work/$1/home runtime=$work/$1/runtime
  entry=$home/.local/share/applications/dev.soldunov.wye.desktop
  bin=$home/.local/bin
  mkdir -p "$bin" "$runtime"
}

# Run AppRun in the current session as the AppImage $1 with the rest as its
# arguments. Its stderr goes to $work/stderr. Exit: AppRun's.
apprun() {
  local appimage=$1
  shift
  env -i PATH="$PATH" HOME="$home" XDG_RUNTIME_DIR="$runtime" XDG_DATA_DIRS="$work/none" \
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
exec 7>>"$runtime/wye-appimage.lock"
flock 7
apprun "$old" --remove-integration >/dev/null 7>&-
check "removal under a held lock exits 1" test $? -eq 1
check "removal under a held lock removes nothing" test -f "$entry"
apprun "$new" 7>&-
check "a start under a held lock still runs" test $? -eq 0
check "a start under a held lock writes nothing" links_to "$bin/wye" "$old"
exec 7>&-

session default
apprun "$old"
: >"$work/wye.log"
apprun "$old" --remove-integration >/dev/null
check "removal gives the default browser back (DEF-05)" grep -qx "default unset" "$work/wye.log"

session shadowed
apprun "$old"
ln -sfn "$theirs" "$home/.local/share/dbus-1/services/dev.soldunov.wye.service"
: >"$work/wye.log"
apprun "$old" --remove-integration >/dev/null
check "removal leaves another installation's default alone (DEF-05)" test ! -s "$work/wye.log"

session installed
mkdir -p "$system/applications"
: >"$system/applications/dev.soldunov.wye.desktop"
apprun "$new"
check "another installation's start writes no desktop entry" absent "$entry"
check "another installation's start makes no link" absent "$bin/wye"
rm -rf "$system"

session no-runtime
runtime=$work/no-runtime/missing
apprun "$old"
check "a start without a runtime directory integrates" links_to "$bin/wye" "$old"
exec 7<"$home"
flock 7
apprun "$old" --remove-integration >/dev/null 7>&-
check "without a runtime directory, removal under a held lock exits 1" test $? -eq 1
check "without a runtime directory, removal under a held lock removes nothing" test -f "$entry"
exec 7>&-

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

# Run smoke-test.sh's check_appimage_libraries against an AppImage whose
# bundled loader exits $1 and lists nothing, and whose lib.path is the empty
# file $2 names (x/lib/lib.path; /dev/null leaves it out). Prints its lines.
# Exit 0.
libraries_with_loader() {
  (
    eval "$(smoke_function check_appimage_libraries)"
    scratch=$(mktemp -d "$work/loader.XXXXXX") logs=$work binaries=(wye) appimage=$work/fake.AppImage
    printf '#!/bin/sh\nmkdir -p x/lib\n: >x/AppRun.sh\n: >%s\n%s\n' "${2:-x/lib/lib.path}" \
      "printf '#!/bin/sh\\nexit $1\\n' >x/lib/ld-linux-test.so.1; chmod 755 x/lib/ld-linux-test.so.1" \
      >"$appimage"
    chmod 755 "$appimage"
    check_appimage_libraries
  )
}

check "a working ldd passes" grep -q '^PASS' <<<"$(libraries_with_ldd 0 'libc.so => /lib/libc.so')"
check "a failing ldd fails" grep -q '^FAIL' <<<"$(libraries_with_ldd 1 'ldd: cannot execute')"
check "a failing bundled loader fails" grep -q '^FAIL' <<<"$(libraries_with_loader 127)"
check "a working bundled loader passes" grep -q '^PASS' <<<"$(libraries_with_loader 0)"
check "an AppImage without lib.path fails" grep -q '^FAIL' <<<"$(libraries_with_loader 0 /dev/null)"

# A gh that lists the release assets in $GH_ASSETS and, as its download, prints
# the file $GH_SUMS, failing when there is none.
mkdir -p "$work/gh"
cat >"$work/gh/gh" <<'GH'
#!/bin/sh
case $2 in
  view) cat "$GH_ASSETS" ;;
  download) cat "$GH_SUMS" ;;
esac
GH
chmod 755 "$work/gh/gh"

# Run the release asset check for a release with the assets named by the rest
# of the arguments and the SHA256SUMS file $1. Its output goes to
# $work/assets.log. Exit: the check's.
published_release() {
  local sums=$1
  shift
  printf '%s\n' "$@" >"$work/assets"
  PATH=$work/gh:$PATH GH_ASSETS=$work/assets GH_SUMS=$sums \
    bash "$root/.github/scripts/check-release-assets.sh" v1.2.3 >"$work/assets.log" 2>&1
}

printf '%s  %s\n' 0123 wye_1.2.3_amd64.deb 4567 Wye-1.2.3-x86_64.AppImage >"$work/SHA256SUMS"
check "a release with every listed file passes" \
  published_release "$work/SHA256SUMS" SHA256SUMS wye_1.2.3_amd64.deb Wye-1.2.3-x86_64.AppImage
published_release "$work/SHA256SUMS" SHA256SUMS wye_1.2.3_amd64.deb
check "a release lacking a listed file fails" test $? -eq 1
check "the failure names the missing file" grep -qF "lacks Wye-1.2.3-x86_64.AppImage" "$work/assets.log"
published_release "$work/no-such-sums" wye_1.2.3_amd64.deb
check "a release without SHA256SUMS fails" test $? -eq 1
check "the failure names SHA256SUMS" grep -qF "lacks SHA256SUMS" "$work/assets.log"

if [ "$failures" -gt 0 ]; then
  echo "script-test: $failures check(s) failed"
  exit 1
fi
echo "script-test: every check passed"
