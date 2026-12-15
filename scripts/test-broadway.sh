#!/usr/bin/env bash
# GTK must stay on its initial thread, so run each test in a fresh process.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
cleanup() {
    if [[ -n ${daemon:-} ]]; then
        kill "$daemon" 2>/dev/null || true
        wait "$daemon" 2>/dev/null || true
    fi
    rm -rf -- "$tmp"
}
trap cleanup EXIT
export SNOTES_NON_UNIQUE=1 GDK_BACKEND=broadway GTK_A11Y=none
export SNOTES_ROOT="$tmp/library" XDG_STATE_HOME="$tmp/state" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_RUNTIME_DIR="$tmp" BROADWAY_DISPLAY=:8
unset OPENROUTER_API_KEY SNOTES_TRANSCRIBE_BACKEND
gtk4-broadwayd --unixsocket="$tmp/web" "$BROADWAY_DISPLAY" &
daemon=$!
for _ in {1..100}; do
    [[ -S $tmp/broadway9.socket ]] && break
    sleep 0.02
done
run_test() {
    cargo test --offline --features gui "$1" -- --ignored --nocapture
}
export SNOTES_SHOT_OUT="${SNOTES_SHOT_OUT:-/tmp/snotes-dark.png}" SNOTES_SHOT_DARK=1
run_test window_screenshot
if [[ ${1:-} == all ]]; then
    run_test navigation_and_write_races
    run_test delayed_ink_render_after_fit_and_pan
    run_test search_finds_handwriting
    run_test sidebar_operations
    run_test selection_actions_work_on_a_page
    run_test dragging_a_grip
    run_test pen_width_choices_keep_saved_pens
    run_test opening_a_deck_renders
    SNOTES_SHOT_WIDTH=620 SNOTES_SHOT_OUT=/tmp/snotes-narrow.png run_test window_screenshot
    SNOTES_SHOT_DECK=1 SNOTES_SHOT_PANEL=1 SNOTES_SHOT_OUT=/tmp/snotes-panel.png run_test window_screenshot
    unset SNOTES_SHOT_DARK
    SNOTES_SHOT_SELECTION=1 SNOTES_SHOT_OUT=/tmp/snotes-light.png run_test window_screenshot
fi
