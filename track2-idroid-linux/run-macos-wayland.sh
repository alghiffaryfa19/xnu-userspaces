#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MAC_ROOT="$ROOT_DIR/work/idroid-mac/root"

# MacBook Pro 14" PROLED XDR (Mac17,9, J714sAP): macOS 27.2.1 (26B131)
# 2280x1520@227 (3:2, @2x = 1140x760 pt: exact 1:1 logical match with 1140x760 Wayland window)
export IDROID_WIDTH="${IDROID_WIDTH:-2280}"
export IDROID_HEIGHT="${IDROID_HEIGHT:-1520}"
export IDROID_PPI="${IDROID_PPI:-227}"
export IDROID_HZ="${IDROID_HZ:-120}"
export IDROID_WIN_WIDTH="${IDROID_WIN_WIDTH:-1140}"
export IDROID_WIN_HEIGHT="${IDROID_WIN_HEIGHT:-760}"
export IDROID_POINTER_MODE="mac"
# macOS WindowServer (SkyLight) runs on NativeMetal (direct drm/msm Adreno 740 + zero-copy DMA-BUF)
export IDROID_GPU_BACKEND="${IDROID_GPU_BACKEND:-nativemetal}"
export IDROID_EXTRA_ARGS="--panel ${IDROID_WIDTH}x${IDROID_HEIGHT}@${IDROID_PPI} ${IDROID_EXTRA_ARGS:-}"

exec "$ROOT_DIR/track2-idroid-linux/run-wayland.sh" --root "$MAC_ROOT" "$@"
