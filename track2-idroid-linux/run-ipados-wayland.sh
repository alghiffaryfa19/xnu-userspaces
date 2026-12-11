#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IPAD_ROOT="$ROOT_DIR/work/idroid-ipad/root"

# iPad Air 5 (iPad13,16, J407AP, M1): 2360x1640 @ 264 ppi (landscape by default)
export IDROID_WIDTH="${IDROID_WIDTH:-2360}"
export IDROID_HEIGHT="${IDROID_HEIGHT:-1640}"
export IDROID_PPI="${IDROID_PPI:-264}"
export IDROID_WIN_WIDTH="${IDROID_WIN_WIDTH:-980}"
export IDROID_WIN_HEIGHT="${IDROID_WIN_HEIGHT:-681}"
export IDROID_GPU_BACKEND="${IDROID_GPU_BACKEND:-nativemetal}"
export IDROID_EXTRA_ARGS="--machine iPad13,16 --target J407AP --panel ${IDROID_WIDTH}x${IDROID_HEIGHT}@${IDROID_PPI} --gpu-not MercuryPosterExtension --poke 227850cc4=d503201f ${IDROID_EXTRA_ARGS:-}"

exec "$ROOT_DIR/track2-idroid-linux/run-wayland.sh" --root "$IPAD_ROOT" "$@"
