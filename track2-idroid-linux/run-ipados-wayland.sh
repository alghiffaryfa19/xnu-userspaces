#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IPAD_ROOT="$ROOT_DIR/work/idroid-ipad/root"

# iPad Air 5 (iPad13,16, J407AP, M1): native portrait panel 1640x2360 @ 264 ppi
# Upstream ba07987 reads iPad13,16/J407AP identity automatically from the IOKit registry.
export IDROID_WIDTH="${IDROID_WIDTH:-1640}"
export IDROID_HEIGHT="${IDROID_HEIGHT:-2360}"
export IDROID_PPI="${IDROID_PPI:-264}"
export IDROID_WIN_WIDTH="${IDROID_WIN_WIDTH:-520}"
export IDROID_WIN_HEIGHT="${IDROID_WIN_HEIGHT:-748}"
export IDROID_GPU_BACKEND="${IDROID_GPU_BACKEND:-nativemetal}"
export IDROID_EXTRA_ARGS="--panel ${IDROID_WIDTH}x${IDROID_HEIGHT}@${IDROID_PPI} ${IDROID_EXTRA_ARGS:-}"

exec "$ROOT_DIR/track2-idroid-linux/run-wayland.sh" --root "$IPAD_ROOT" "$@"
