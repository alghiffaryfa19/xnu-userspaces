#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IKERNEL="$ROOT_DIR/work/runtime/bin/ikernel"
WAYLAND_DISP="$ROOT_DIR/work/runtime/bin/xnu-wayland-display"
IDROID_ROOT="${1:-$ROOT_DIR/work/idroid/root}"
LOG_DIR="$ROOT_DIR/work/idroid/session"
PANEL_PORT="${IDROID_PANEL_PORT:-27042}"
REFRESH_HZ="${IDROID_HZ:-60}"

mkdir -p "$LOG_DIR"

if [ ! -x "$IKERNEL" ]; then
  echo "ERROR: $IKERNEL not found. Run ./track2-idroid-linux/build-ikernel.sh first." >&2
  exit 1
fi
if [ ! -x "$WAYLAND_DISP" ]; then
  echo "ERROR: $WAYLAND_DISP not found." >&2
  exit 1
fi
if [ ! -d "$IDROID_ROOT/sbin" ] || [ ! -x "$IDROID_ROOT/sbin/launchd" ]; then
  echo "ERROR: Prepared iDroid iOS rootfs not found at $IDROID_ROOT" >&2
  echo "Prepare it with fwprep (requires Go): fwprep install -firmware <DIR> -root $IDROID_ROOT -ikernel $IKERNEL" >&2
  exit 1
fi

LOG_FILE="$LOG_DIR/last-run.log"
: > "$LOG_FILE"

cleanup() {
  if [ -n "${IK_PID:-}" ]; then
    kill -TERM -- "-$IK_PID" 2>/dev/null || kill -TERM "$IK_PID" 2>/dev/null || true
    wait "$IK_PID" 2>/dev/null || true
  fi
  if [ -n "${DISP_PID:-}" ]; then
    kill -TERM "$DISP_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT INT TERM

setsid "$IKERNEL" \
  --root "$IDROID_ROOT" \
  --panel-port "$PANEL_PORT" \
  --refresh "$REFRESH_HZ" \
  ${IDROID_EXTRA_ARGS:-} \
  /sbin/launchd > >(tee -a "$LOG_FILE") 2>&1 &
IK_PID=$!

"$WAYLAND_DISP" \
  --proto idroid \
  --idroid-addr "127.0.0.1:$PANEL_PORT" \
  --width "${IDROID_WIDTH:-1170}" \
  --height "${IDROID_HEIGHT:-2532}" \
  --window-width "${IDROID_WIN_WIDTH:-340}" \
  --window-height "${IDROID_WIN_HEIGHT:-736}" \
  --buffer-scale "${IDROID_SCALE:-2}" \
  --floating \
  --hz "$REFRESH_HZ" > >(tee -a "$LOG_FILE") 2>&1 &
DISP_PID=$!

wait -n "$IK_PID" "$DISP_PID" 2>/dev/null || true
