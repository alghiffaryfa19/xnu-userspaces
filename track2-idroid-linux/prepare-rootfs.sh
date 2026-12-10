#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FW_DIR="$ROOT_DIR/work/idroid/firmware"
IDROID_ROOT="${1:-$ROOT_DIR/work/idroid/root}"
FWPREP="$ROOT_DIR/work/runtime/bin/fwprep"
IKERNEL="$ROOT_DIR/work/runtime/bin/ikernel"

if [ ! -x "$FWPREP" ]; then
  "$ROOT_DIR/track2-idroid-linux/build-fwprep.sh"
fi
if [ ! -x "$IKERNEL" ]; then
  "$ROOT_DIR/track2-idroid-linux/build-ikernel.sh"
fi

python3 "$ROOT_DIR/track2-idroid-linux/download-firmware.py" "$FW_DIR"
"$FWPREP" install -firmware "$FW_DIR" -root "$IDROID_ROOT" -ikernel "$IKERNEL"
echo "iDroid rootfs ready at $IDROID_ROOT"
