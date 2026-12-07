#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ONEIOS_DIR="$ROOT_DIR/track1-oneios-linux/OneiOS"
XNUHOST="$ONEIOS_DIR/runtime/target/release/xnuhost"
WAYLAND_DISP="$ROOT_DIR/crates/xnu-wayland-display/target/debug/xnu-wayland-display"
WORK_DIR="$ROOT_DIR/work/oneios"
IMAGE_DIR="${1:-$ONEIOS_DIR/out/image/24B156}"
CONF="$ROOT_DIR/track1-oneios-linux/profiles/xnuhost.conf"

mkdir -p "$WORK_DIR/session" "$WORK_DIR/data" "$WORK_DIR/control"

if [ ! -x "$XNUHOST" ]; then
  echo "ERROR: $XNUHOST not built" >&2
  exit 1
fi
if [ ! -x "$WAYLAND_DISP" ]; then
  echo "ERROR: $WAYLAND_DISP not built" >&2
  exit 1
fi
if [ ! -d "$IMAGE_DIR" ]; then
  echo "ERROR: Image dir $IMAGE_DIR not found. Run oneios-tool build all --profile 24B156 first." >&2
  exit 1
fi

cleanup() {
  if [ -n "${DISP_PID:-}" ]; then
    kill "$DISP_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

"$WAYLAND_DISP" --proto oneios --socket "$WORK_DIR/session/display.sock" --width 1524 --height 1016 --hz 120 &
DISP_PID=$!

exec "$XNUHOST" \
  --image "$IMAGE_DIR" \
  --config "$CONF" \
  --set "display-socket=$WORK_DIR/session/display.sock" \
  -v
