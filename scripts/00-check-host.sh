#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK_DIR="$ROOT_DIR/work"
mkdir -p "$WORK_DIR"

echo "=== Host Check: Xiaomi Pad 6S Pro (sheng) ==="
echo "Kernel: $(uname -a)"
echo "Page size: $(getconf PAGESIZE)"
free -h

AVAIL_GB=$(df -BG "$WORK_DIR" | awk 'NR==2 {gsub(/G/, "", $4); print $4}')
echo "Disk available in $WORK_DIR: ${AVAIL_GB}G"
if [ "$AVAIL_GB" -lt 25 ]; then
  echo "ERROR: Need at least 25G free in $WORK_DIR for Track 1 (found ${AVAIL_GB}G)." >&2
  exit 1
fi

for dev in /dev/dri/renderD128 /dev/udmabuf /dev/net/tun; do
  if [ -r "$dev" ] && [ -w "$dev" ]; then
    echo "Device RW OK: $dev"
  else
    echo "ERROR: Cannot RW $dev" >&2
    exit 1
  fi
done

if command -v vulkaninfo >/dev/null 2>&1; then
  echo "=== Vulkan Summary ==="
  vulkaninfo --summary 2>/dev/null | grep -E "deviceName|driverName|driverInfo|apiVersion" || true
else
  echo "WARN: vulkaninfo not installed yet (run 01-setup-deps.sh)"
fi

echo "=== Host Check PASSED ==="
