#!/usr/bin/env bash
# Run a Wayland program in an invisible Sway session and screenshot it.
# Usage: sway-shot.sh OUT.png SECONDS PROGRAM [ARGS...]
set -euo pipefail
(($# >= 3)) || { sed -n '2,3p' "$0" >&2; exit 2; }
out=$1 seconds=$2
shift 2

session=$(mktemp -d)
sway='' app=''
cleanup() {
    [[ -z "$app" ]] || kill "$app" 2>/dev/null || true
    [[ -z "$sway" ]] || kill "$sway" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$session"
}
trap cleanup EXIT

cat > "$session/config" <<'CONFIG'
output HEADLESS-1 resolution 1400x900
for_window [app_id="^mtga-draft-tool-overlay$"] floating enable, sticky enable
CONFIG

# Keep the real session out of reach of everything started below.
unset SWAYSOCK I3SOCK WAYLAND_DISPLAY DISPLAY
export XDG_RUNTIME_DIR=$session WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1
export WLR_RENDERER=pixman LIBGL_ALWAYS_SOFTWARE=1
sway -c "$session/config" > "$session/sway.log" 2>&1 & sway=$!
for _ in {1..50}; do
    SWAYSOCK=$(find "$session" -name 'sway-ipc.*.sock' -print -quit)
    WAYLAND_DISPLAY=$(basename "$(find "$session" -name 'wayland-*' ! -name '*.lock' -print -quit)")
    [[ -z "$SWAYSOCK" || -z "$WAYLAND_DISPLAY" ]] || break
    sleep 0.1
done
[[ -n "$SWAYSOCK" && -n "$WAYLAND_DISPLAY" ]] || { cat "$session/sway.log" >&2; exit 1; }
export SWAYSOCK WAYLAND_DISPLAY

"$@" & app=$!
sleep "$seconds"
kill -0 "$app" || { echo "error: the program exited early" >&2; exit 1; }
swaymsg -t get_tree | grep -E '"app_id": "|"type": "floating_con"'
grim "$out"
