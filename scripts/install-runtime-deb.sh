#!/usr/bin/env bash
# Download and install the latest xnu-macos-runtime_arm64.deb on Xiaomi Pad 6S Pro (sheng)
set -euo pipefail

REPO="${XNU_REPO:-alghiffaryfa19/xnu-userspaces}"
TAG="${XNU_TAG:-runtime-latest}"
URL="https://github.com/${REPO}/releases/download/${TAG}/xnu-macos-runtime_arm64.deb"
TMP_DEB="$(mktemp /tmp/xnu-macos-runtime_XXXXXX.deb)"
trap 'rm -f "$TMP_DEB"' EXIT

if [ "$(id -u)" -ne 0 ]; then
  exec sudo -E bash "$0" "$@"
fi

echo "=========================================================="
echo "  Update xnu-macos-runtime_arm64.deb (${REPO}@${TAG})"
echo "=========================================================="
echo "[1/2] Mengunduh paket .deb terbaru..."
curl -fL --progress-bar -o "$TMP_DEB" "$URL"

echo "[2/2] Memasang paket via apt..."
apt-get install -y --reinstall --allow-downgrades "$TMP_DEB"

echo ""
echo "✅ xnu-macos-runtime terbaru berhasil dipasang!"
echo "   Silakan reboot (sudo reboot / Apple Menu -> Restart) untuk mengaktifkan."
