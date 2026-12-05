#!/usr/bin/env bash
# Tests of the packaging scripts that need no package and no container: the
# AppImage's AppRun against a stand-in AppDir, and smoke-test.sh's library
# checks against a failing ldd and a failing bundled loader.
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
    APPDIR="$appdir" APPIMAGE="$appimage" sh "$here/appimage/AppRun" "$@" 2>"$work/stderr"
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
# bundled loader exits $1 and lists nothing. Prints its lines. Exit 0.
libraries_with_loader() {
  (
    eval "$(smoke_function check_appimage_libraries)"
    scratch=$work/loader-$1 logs=$work binaries=(wye) appimage=$work/fake.AppImage
    printf '#!/bin/sh\nmkdir -p x/lib\n: >x/AppRun.sh\n: >x/lib/lib.path\n%s\n' \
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

if [ "$failures" -gt 0 ]; then
  echo "script-test: $failures check(s) failed"
  exit 1
fi
echo "script-test: every check passed"
