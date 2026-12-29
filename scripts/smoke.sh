#!/bin/bash
# Starts the real app on a virtual display, types a search, and leaves a screenshot.
#   scripts/smoke.sh OUT.png     (Linux; needs xvfb xdotool imagemagick openbox)
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:?usage: smoke.sh OUT.png}
if [ -z "${ZENBU_SMOKE:-}" ]; then
  exec env ZENBU_SMOKE=1 xvfb-run -a -s "-screen 0 1100x720x24" dbus-run-session "$0" "$out"
fi
data=$(mktemp -d)
trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$data"' EXIT
printf '{"roots":["%s"],"exclude":["target",".git"]}' "$PWD" > "$data/config.json"
openbox 2>/dev/null &
ZENBU_DATA_DIR=$data GDK_BACKEND=x11 WEBKIT_DISABLE_COMPOSITING_MODE=1 target/release/zenbu-app &
app=$!
win=$(timeout 20 xdotool search --sync --onlyvisible --name '^Zenbu$' | head -1)
sleep 3
xdotool windowactivate --sync "$win"
xdotool type --delay 40 'cargo ext:toml'
sleep 1.5
import -window root "$out"
xdotool windowclose "$win" || true
for _ in $(seq 50); do kill -0 $app 2>/dev/null || break; sleep 0.1; done
test -s "$data/index.bin" && echo "smoke: index saved, screenshot at $out"
