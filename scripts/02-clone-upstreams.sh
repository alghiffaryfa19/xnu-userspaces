#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UPSTREAM_DIR="$ROOT_DIR/upstream"
mkdir -p "$UPSTREAM_DIR"

clone_repo() {
  local name="$1"
  local url="$2"
  local dest="$UPSTREAM_DIR/$name"
  if [ -d "$dest/.git" ]; then
    echo "Already cloned: $name"
  else
    echo "Cloning $name from $url..."
    git clone --depth 1 "$url" "$dest"
  fi
}

clone_repo "OneiOS"    "https://github.com/akshaynexus/OneiOS.git"
clone_repo "xnulinux"  "https://github.com/AFK-surf/xnulinux.git"
clone_repo "xnuDroid"  "https://github.com/Dere3046/xnuDroid.git"
clone_repo "droidloom" "https://github.com/denialwm/droidloom.git"

echo "=== All upstream repositories ready in $UPSTREAM_DIR ==="
