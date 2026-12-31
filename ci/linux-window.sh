#!/usr/bin/env bash
# Opens the app's window on a virtual display and checks that it draws.
# Usage: ci/linux-window.sh x11|wayland
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build -p app --locked
app=${CARGO_TARGET_DIR:-target}/debug/app

case "${1:-}" in
x11)
    output=$(env -u WAYLAND_DISPLAY xvfb-run -a "$app" --smoke-test)
    expected="(X11)"
    ;;
wayland)
    # Weston's headless mode has no keyboard or mouse, which GPUI requires, so
    # Weston runs inside a virtual X11 display instead.
    env -u WAYLAND_DISPLAY xvfb-run -a ci/linux-window.sh wayland-inside-x11
    exit
    ;;
wayland-inside-x11)
    XDG_RUNTIME_DIR=$(mktemp -d)
    export XDG_RUNTIME_DIR
    weston --backend=x11 --socket=smoke --idle-time=0 >"$XDG_RUNTIME_DIR/weston.log" 2>&1 &
    weston=$!
    trap 'kill "$weston" 2>/dev/null || true; wait "$weston" || true; rm -rf "$XDG_RUNTIME_DIR"' EXIT
    for _ in $(seq 100); do
        [[ -S $XDG_RUNTIME_DIR/smoke ]] && break
        sleep 0.1
    done
    if [[ ! -S $XDG_RUNTIME_DIR/smoke ]]; then
        cat "$XDG_RUNTIME_DIR/weston.log"
        exit 1
    fi
    output=$(env -u DISPLAY WAYLAND_DISPLAY=smoke "$app" --smoke-test)
    expected="(Wayland)"
    ;;
*)
    echo "usage: $0 x11|wayland" >&2
    exit 2
    ;;
esac

echo "$output"
[[ $output == *"$expected"* ]]
