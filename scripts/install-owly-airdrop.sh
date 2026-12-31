#!/usr/bin/env bash
# Install & configure Owly (t4t5/owly) on Xiaomi Pad 6S Pro (ARM64 Linux) for AirDrop
# with iPhones, iPads, and Macs — saving received files directly into macOS ~/Downloads.
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "Jalankan dengan sudo: curl -fsSL https://raw.githubusercontent.com/alghiffaryfa19/xnu-userspaces/main/scripts/install-owly-airdrop.sh | sudo bash"
  exit 1
fi

MAC_DOWNLOADS="/opt/xnu-userspaces/work/idroid-mac/root/Users/darwin/Downloads"
mkdir -p "$MAC_DOWNLOADS"

echo "[1/3] Memasang dependensi build (libpcap, libnl, cargo/rustc jika belum ada)..."
apt-get update -qq
apt-get install -y --no-install-recommends \
  git curl ca-certificates pkg-config build-essential \
  libpcap-dev libnl-3-dev libnl-genl-3-dev libdbus-1-dev libavahi-client-dev

if ! command -v cargo >/dev/null 2>&1; then
  curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal
  export PATH="$HOME/.cargo/bin:$PATH"
fi

echo "[2/3] Mengunduh & meng-compile t4t5/owly (ARM64)..."
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT
git clone --depth 1 https://github.com/t4t5/owly.git "$TMP_DIR/owly"
cargo build --manifest-path "$TMP_DIR/owly/Cargo.toml" --release --bin owly
install -m 0755 "$TMP_DIR/owly/target/release/owly" /usr/local/bin/owly

echo "[3/3] Mengonfigurasi systemd service owly.service (allow_untested=true -> macOS Downloads)..."
mkdir -p /etc/owly
cat > /etc/owly/config.toml <<EOF
allow_untested = true
download_dir = "${MAC_DOWNLOADS}"
EOF

cat > /etc/systemd/system/owly.service <<'EOF'
[Unit]
Description=Owly AirDrop Receiver for macOS Userspace
After=network.target bluetooth.service

[Service]
Type=simple
ExecStart=/usr/local/bin/owly receive --config /etc/owly/config.toml
Restart=on-failure
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF

cat > /etc/sudoers.d/xnu-owly-airdrop <<'EOF'
ALL ALL=(root) NOPASSWD: /usr/bin/systemctl start owly, /usr/bin/systemctl stop owly, /usr/bin/systemctl status owly
EOF
chmod 0440 /etc/sudoers.d/xnu-owly-airdrop

systemctl daemon-reload
echo ""
echo "Selesai! Cara pakai dari Terminal macOS:"
echo "  hostctl airdrop on                     # Aktifkan penerima AirDrop (masuk ke ~/Downloads)"
echo "  hostctl airdrop off                    # Matikan penerima AirDrop"
echo "  hostctl airdrop send ~/Desktop/a.jpg   # Kirim file via AirDrop"
