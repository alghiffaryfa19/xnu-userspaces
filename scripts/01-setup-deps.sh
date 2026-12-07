#!/usr/bin/env bash
set -euo pipefail

PKGS=(
  build-essential git curl pkg-config cmake ninja-build meson
  bison flex lld llvm clang python3-dev bc libssl-dev libelf-dev dwarves
  libdrm-dev libgbm-dev libwayland-dev wayland-protocols libxkbcommon-dev
  libpipewire-0.3-dev libepoxy-dev libvulkan-dev vulkan-tools mesa-vulkan-drivers
  iproute2 iptables nftables bridge-utils zstd squashfs-tools
)

MISSING=()
for p in "${PKGS[@]}"; do
  if ! dpkg -s "$p" >/dev/null 2>&1; then
    MISSING+=("$p")
  fi
done

if [ "${#MISSING[@]}" -gt 0 ]; then
  echo "Installing missing packages: ${MISSING[*]}"
  sudo apt-get update
  sudo apt-get install -y "${MISSING[@]}"
else
  echo "All required Debian packages are already installed."
fi

if command -v rustup >/dev/null 2>&1; then
  rustup target add aarch64-unknown-linux-gnu aarch64-unknown-none
else
  echo "WARN: rustup not found; ensure rustc/cargo has aarch64-unknown-linux-gnu and aarch64-unknown-none."
fi
