#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
XNUHOST="$ROOT_DIR/work/runtime/bin/xnuhost"
WAYLAND_DISP="$ROOT_DIR/work/runtime/bin/xnu-wayland-display"
WORK_DIR="$ROOT_DIR/work/oneios"
IMAGE_DIR="${1:-$ROOT_DIR/work/image/24B156}"
CONF="$ROOT_DIR/track1-oneios-linux/profiles/xnuhost.conf"

mkdir -p "$WORK_DIR/session" "$WORK_DIR/data" "$WORK_DIR/control"

if [ ! -x "$XNUHOST" ]; then
  echo "ERROR: $XNUHOST not built/extracted" >&2
  exit 1
fi
if [ ! -x "$WAYLAND_DISP" ]; then
  echo "ERROR: $WAYLAND_DISP not built/extracted" >&2
  exit 1
fi
if [ ! -d "$IMAGE_DIR" ]; then
  echo "ERROR: Image dir $IMAGE_DIR not found." >&2
  exit 1
fi

rm -f "$WORK_DIR/session/display.sock" "$WORK_DIR/session/input.sock"
LOG_FILE="$WORK_DIR/session/last-run.log"
: > "$LOG_FILE"

cleanup() {
  if [ -n "${XNU_PID:-}" ]; then
    kill -TERM "$XNU_PID" 2>/dev/null || true
    wait "$XNU_PID" 2>/dev/null || true
  fi
  if [ -n "${DISP_PID:-}" ]; then
    kill -TERM "$DISP_PID" 2>/dev/null || true
  fi
  rm -f "$WORK_DIR/session/display.sock" "$WORK_DIR/session/input.sock"
}
trap cleanup EXIT INT TERM

"$XNUHOST" \
  --image "$IMAGE_DIR" \
  --data "$WORK_DIR/data" \
  --session "$WORK_DIR/session" \
  --runtime "$ROOT_DIR/work/runtime" \
  --host-device none \
  --config "$CONF" \
  --no-input \
  --gpu "${ONEIOS_GPU:-3d}" \
  ${ONEIOS_EXTRA_ARGS:-} > >(tee -a "$LOG_FILE") 2>&1 &
XNU_PID=$!

"$WAYLAND_DISP" --proto oneios --socket "$WORK_DIR/session/display.sock" --input-socket "$WORK_DIR/session/input.sock" --width 780 --height 1688 --window-width 340 --window-height 736 --buffer-scale 2 --floating --hz "${ONEIOS_HZ:-60}" > >(tee -a "$LOG_FILE") 2>&1 &
DISP_PID=$!

# Exit cleanly as soon as either the Wayland window closes or xnuhost exits.
wait -n "$XNU_PID" "$DISP_PID" 2>/dev/null || true
