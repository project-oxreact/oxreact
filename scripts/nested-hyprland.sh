#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Run one command against a private nested Hyprland, so desktop input and
# other windows cannot reach or resize the windows it opens. The nested
# compositor shows its output on one headless monitor and disables its own
# window on the desktop: the desktop can neither tile that window to another
# size nor deliver pointer input to it. With no gaps, borders, rounding or
# animations, a window the command opens gets the whole monitor.
#
# Usage: scripts/nested-hyprland.sh [options] -- command [args...]
#   --hz N        the monitor's refresh rate (default 60)
#   --size WxH    the monitor's size in pixels (default 1280x800)
#   --timeout S   seconds the command may run (default 150)
#   --log FILE    write the compositor's log to FILE (default: discard it)
# The command runs with WAYLAND_DISPLAY and XDG_RUNTIME_DIR of the nested
# session, and this script exits with its status. Run it from an active
# Wayland session with Hyprland installed.

set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
hz=60
size=1280x800
limit=150
compositor_log=/dev/null
while (( $# > 0 )); do
    case $1 in
        --hz) hz=$2; shift 2 ;;
        --size) size=$2; shift 2 ;;
        --timeout) limit=$2; shift 2 ;;
        --log) compositor_log="$(realpath -m "$2")"; shift 2 ;;
        --) shift; break ;;
        *) echo "nested-hyprland.sh: unknown option $1" >&2; exit 2 ;;
    esac
done
if (( $# == 0 )); then
    echo "Usage: scripts/nested-hyprland.sh [--hz N] [--size WxH] [--timeout S] [--log FILE] -- command [args...]" >&2
    exit 2
fi
if [[ ! $size =~ ^([0-9]+)x([0-9]+)$ ]]; then
    echo "nested-hyprland.sh: --size must be WxH, not $size" >&2
    exit 2
fi
width=${BASH_REMATCH[1]}
height=${BASH_REMATCH[2]}

: "${WAYLAND_DISPLAY:?Run this from an active Wayland session}"
outer_display=$WAYLAND_DISPLAY
if [[ $outer_display != /* ]]; then
    : "${XDG_RUNTIME_DIR:?The parent Wayland session needs XDG_RUNTIME_DIR}"
    outer_display="$XDG_RUNTIME_DIR/$outer_display"
fi
if [[ ! -S $outer_display ]] || ! command -v Hyprland hyprctl >/dev/null; then
    echo "An active Wayland socket and the Hyprland installation are required."
    exit 1
fi

mkdir -p "$root/target"
work="$(mktemp -d "$root/target/nested-XXXXXX")"
compositor=""
cleanup() {
    if [[ -n $compositor ]]; then
        kill "$compositor" 2>/dev/null || true
        wait "$compositor" 2>/dev/null || true
    fi
    for hyprlog in "$work"/hypr/*/hyprland.log; do
        if [[ -f $hyprlog ]]; then
            cat "$hyprlog" >> "$compositor_log"
        fi
    done
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

cat > "$work/hyprland.lua" <<LUA
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.monitor({ output = "OXREACT", mode = "${width}x${height}@$hz", position = "0x0", scale = 1 })
hl.config({
  general = { gaps_in = 0, gaps_out = 0, border_size = 0 },
  decoration = { rounding = 0 },
  debug = { enable_stdout_logs = true, vfr = true, fifo_pending_workaround = false },
  animations = { enabled = false },
  xwayland = { enabled = false },
  misc = { disable_hyprland_logo = true, disable_splash_rendering = true, force_default_wallpaper = 0 },
})
LUA

# A short path keeps Wayland and Hyprland's Unix socket names below sun_path.
(
    cd "$work"
    exec timeout -k 5s "$((limit + 90))s" env -u DISPLAY -u WAYLAND_SOCKET -u HYPRLAND_INSTANCE_SIGNATURE \
        XDG_RUNTIME_DIR="/proc/$BASHPID/cwd" WAYLAND_DISPLAY="$outer_display" \
        Hyprland -c "$work/hyprland.lua"
) > "$compositor_log" 2>&1 &
compositor=$!
nested="/proc/$compositor/cwd"

display=""
headless=false
ready=false
last_monitors="no Hyprland monitor response received"
deadline=$((SECONDS + 30))
while (( SECONDS < deadline )); do
    if ! kill -0 "$compositor" 2>/dev/null; then
        last_monitors="nested Hyprland exited before its monitor became ready"
        break
    fi
    display="$(find "$work" -maxdepth 1 -type s -name 'wayland-*' -printf '%f\n' -quit)"
    if [[ -n $display && -d $work/hypr ]]; then
        instance="$(find "$work/hypr" -mindepth 1 -maxdepth 1 -type d -printf '%f\n' -quit)"
        if [[ -n $instance ]]; then
            if [[ $headless != true ]] && timeout 1s env XDG_RUNTIME_DIR="$nested" \
                HYPRLAND_INSTANCE_SIGNATURE="$instance" hyprctl output create headless OXREACT >/dev/null 2>&1; then
                headless=true
            fi
            monitors="$(timeout 1s env XDG_RUNTIME_DIR="$nested" HYPRLAND_INSTANCE_SIGNATURE="$instance" hyprctl -j monitors 2>/dev/null || true)"
            if [[ -n $monitors ]]; then
                last_monitors="$monitors"
                if node -e 'const [w, h] = process.argv.slice(2).map(Number);
                    process.exit(JSON.parse(process.argv[1]).some(m =>
                    m.dpmsStatus && m.name === "OXREACT" && m.width === w && m.height === h) ? 0 : 1)' \
                    "$monitors" "$width" "$height" 2>/dev/null; then
                    ready=true
                    break
                fi
            fi
        fi
    fi
    sleep 0.05
done
if [[ $ready != true ]]; then
    echo "Nested Hyprland did not configure an active output within 30 seconds. Last monitor state: $last_monitors"
    exit 1
fi
echo "Nested monitor: $(node -e 'const m = JSON.parse(process.argv[1]).find(m => m.name === "OXREACT");
    console.log(`${m.name} ${m.width}x${m.height}@${m.refreshRate.toFixed(2)}`)' "$last_monitors")"
echo "Load average: $(cut -d' ' -f1-3 /proc/loadavg)"

status=0
timeout -k 5s "${limit}s" env -u DISPLAY -u WAYLAND_SOCKET -u HYPRLAND_INSTANCE_SIGNATURE \
    XDG_RUNTIME_DIR="$nested" WAYLAND_DISPLAY="$display" "$@" || status=$?
exit "$status"
