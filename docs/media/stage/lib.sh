# Shared by the KDE and GNOME stages (docs/media/{kde,gnome}/stage): the demo's
# home directory and the arithmetic of cut-outs.
# shellcheck shell=bash

# demo_home TEMPLATE HOME PYTHON: create HOME from the home/ both stages share
# and the stage's own TEMPLATE over it, writable. Both Firefox profiles get the
# one user.js. The history's times are seconds before the stage starts: PYTHON
# makes them absolute.
demo_home() {
    local template=$1 home=$2 python=$3 profiles=$2/.mozilla/firefox/Profiles
    cp -a "$(dirname "${BASH_SOURCE[0]}")/home" "$home"
    cp -a "$template/." "$home"
    chmod -R u+w "$home"
    cp -a "$profiles/k3x9q2ab.default-release" "$profiles/p7m4r8tc.research"
    "$python" - "$home/.local/state/wye/history.json" <<'PYTHON'
import json, sys, time
path = sys.argv[1]
with open(path, encoding="utf-8") as file:
    history = json.load(file)
now = int(time.time())
for entry in history["entries"]:
    entry["time"] += now
with open(path, "w", encoding="utf-8") as file:
    json.dump(history, file, indent=2, ensure_ascii=False)
PYTHON
}

# cut NAME SCREEN X Y W H: cut a box (device pixels, grown by the padding and
# kept on the screen) out of a screenshot, into $out/NAME.png. Reads the
# capture's $pad, $scale and $out, and reports through its `saved`.
cut() {
    # shellcheck disable=SC2154 # set by the capture script and its lib.sh
    local name=$1 screen=$2 p=$((pad * scale)) width height left top right bottom
    width=$(magick identify -format '%w' "$screen")
    height=$(magick identify -format '%h' "$screen")
    left=$(($3 - p < 0 ? 0 : $3 - p))
    top=$(($4 - p < 0 ? 0 : $4 - p))
    right=$(($3 + $5 + p > width ? width : $3 + $5 + p))
    bottom=$(($4 + $6 + p > height ? height : $4 + $6 + p))
    # shellcheck disable=SC2154
    magick "$screen" -crop "$((right - left))x$((bottom - top))+$left+$top" +repage "$out/$name.png"
    saved "$name"
}

# union X Y W H X Y W H: the box around two boxes.
union() {
    local left=$(($1 < $5 ? $1 : $5)) top=$(($2 < $6 ? $2 : $6))
    local right=$(($1 + $3 > $5 + $7 ? $1 + $3 : $5 + $7)) bottom=$(($2 + $4 > $6 + $8 ? $2 + $4 : $6 + $8))
    echo "$left $top $((right - left)) $((bottom - top))"
}
