#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IKERNEL="$ROOT_DIR/work/runtime/bin/ikernel"
GPU_HOST="$ROOT_DIR/work/runtime/bin/gpu-host"
WAYLAND_DISP="$ROOT_DIR/work/runtime/bin/xnu-wayland-display"
IDROID_ROOT="${1:-$ROOT_DIR/work/idroid/root}"
LOG_DIR="$ROOT_DIR/work/idroid/session"
PANEL_PORT="${IDROID_PANEL_PORT:-27042}"
REFRESH_HZ="${IDROID_HZ:-60}"
GPU_SOCK="${IDROID_GPU_SOCKET:-$LOG_DIR/gpu-host.sock}"
BUNDLE_DST="$IDROID_ROOT/System/Library/Extensions/reims-graphics.bundle"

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
  echo "Prepare it with: ./track2-idroid-linux/prepare-rootfs.sh" >&2
  exit 1
fi

# Auto-install reims-graphics.bundle if the user downloaded/extracted it in workspace root or work/idroid/
if [ ! -f "$BUNDLE_DST/reims-graphics" ]; then
  for cand in \
    "$ROOT_DIR/reims-graphics.bundle" \
    "$ROOT_DIR/work/idroid/reims-graphics.bundle" \
    "$ROOT_DIR/reims-graphics-bundle/reims-graphics.bundle"; do
    if [ -f "$cand/reims-graphics" ]; then
      echo "Installing reims-graphics.bundle from $cand -> $BUNDLE_DST"
      rm -rf "$BUNDLE_DST"
      mkdir -p "$(dirname "$BUNDLE_DST")"
      cp -a "$cand" "$BUNDLE_DST"
      break
    fi
  done
  if [ ! -f "$BUNDLE_DST/reims-graphics" ] && [ -f "$ROOT_DIR/reims-graphics-bundle.zip" ]; then
    echo "Extracting $ROOT_DIR/reims-graphics-bundle.zip -> $(dirname "$BUNDLE_DST")"
    mkdir -p "$(dirname "$BUNDLE_DST")"
    unzip -qo "$ROOT_DIR/reims-graphics-bundle.zip" -d "$(dirname "$BUNDLE_DST")"
  fi
fi

LOG_FILE="$LOG_DIR/last-run.log"
GPU_LOG="$LOG_DIR/gpu-host.log"
: > "$LOG_FILE"

kill_all_by_exe() {
  local target
  target="$(readlink -f "$1" 2>/dev/null || echo "$1")"
  local pid exe
  for pid in /proc/[0-9]*; do
    pid="${pid#/proc/}"
    exe="$(readlink -f "/proc/$pid/exe" 2>/dev/null || true)"
    if [ "$exe" = "$target" ]; then
      kill -9 "$pid" 2>/dev/null || true
    fi
  done
}

# Ensure no stale ikernel or gpu-host processes hold sockets or SQLite locks
kill_all_by_exe "$IKERNEL"
kill_all_by_exe "$GPU_HOST"
rm -f "$GPU_SOCK"

cleanup() {
  if [ -n "${DISP_PID:-}" ]; then
    kill -TERM "$DISP_PID" 2>/dev/null || true
  fi
  if [ -n "${GPU_PID:-}" ]; then
    kill -TERM "$GPU_PID" 2>/dev/null || true
  fi
  kill_all_by_exe "$IKERNEL"
  kill_all_by_exe "$GPU_HOST"
  rm -f "$GPU_SOCK"
}
trap cleanup EXIT INT TERM

GPU_ARGS=()
if [ "${IDROID_SW:-0}" != "1" ] && [ -x "$GPU_HOST" ] && [ -f "$BUNDLE_DST/reims-graphics" ]; then
  echo "Starting iDroid GPU host (Mesa Turnip Vulkan) on $GPU_SOCK ..."
  : > "$GPU_LOG"
  VK_ICD_DEFAULT="/usr/share/vulkan/icd.d/freedreno_icd.json"
  if [ -z "${VK_ICD_FILENAMES:-}" ] && [ -f "$VK_ICD_DEFAULT" ]; then
    export VK_ICD_FILENAMES="$VK_ICD_DEFAULT"
  fi
  HOME="$LOG_DIR" TMPDIR="$LOG_DIR" \
    "$GPU_HOST" -v "$GPU_SOCK" > "$GPU_LOG" 2>&1 &
  GPU_PID=$!
  i=0
  while [ "$i" -lt 100 ]; do
    if grep -q "listening on" "$GPU_LOG" 2>/dev/null; then
      break
    fi
    if ! kill -0 "$GPU_PID" 2>/dev/null; then
      echo "ERROR: gpu-host exited early. See $GPU_LOG:" >&2
      cat "$GPU_LOG" >&2
      exit 1
    fi
    sleep 0.1
    i=$((i + 1))
  done
  if ! grep -q "listening on" "$GPU_LOG" 2>/dev/null; then
    echo "ERROR: gpu-host did not become ready. See $GPU_LOG:" >&2
    cat "$GPU_LOG" >&2
    exit 1
  fi
  echo "gpu-host ready (log: $GPU_LOG)"
  GPU_ARGS=(
    --gpu "$GPU_SOCK"
    --gpu-not cameracaptured
    --guest-env CA_DISABLE_PRECOMPILED_PIPELINES=1
    --guest-env CA_DISABLE_COMPRESSED_CG_IMAGES=1
    --guest-env RB_DISABLE_GPU=1
    --guest-env CA_DISABLE_COMPUTE_BLUR=1
  )
else
  echo "Running iDroid in CPU/software mode (set reims-graphics.bundle in $BUNDLE_DST for GPU)."
fi

setsid "$IKERNEL" \
  --root "$IDROID_ROOT" \
  --panel-port "$PANEL_PORT" \
  --refresh "$REFRESH_HZ" \
  "${GPU_ARGS[@]}" \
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
