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

rm -f "$WORK_DIR/session/display.sock"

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
  --data "$WORK_DIR/data" \
  --session "$WORK_DIR/session" \
  --runtime "$ROOT_DIR/work/runtime" \
  --host-device none \
  --config "$CONF" \
  --no-input \
  --gpu "${ONEIOS_GPU:-3d}" \
  ${ONEIOS_EXTRA_ARGS:-}
