#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IDROID_DIR="$ROOT_DIR/upstream/iDroid"
BUILD_DIR="$ROOT_DIR/out/idroid-build"
PATCH="$ROOT_DIR/track2-idroid-linux/patches/0001-debian-glibc-headers.patch"

if [ ! -d "$IDROID_DIR" ]; then
  echo "ERROR: $IDROID_DIR not found. Clone https://github.com/tiann/iDroid.git into upstream/iDroid first." >&2
  exit 1
fi

if ! grep -q '<signal.h>' "$IDROID_DIR/kernel/main.cpp"; then
  git -C "$IDROID_DIR" apply "$PATCH"
fi

cmake -S "$IDROID_DIR" -B "$BUILD_DIR" -G Ninja -DCMAKE_BUILD_TYPE=Release
ninja -C "$BUILD_DIR"
mkdir -p "$ROOT_DIR/work/runtime/bin"
cp "$BUILD_DIR/ikernel" "$ROOT_DIR/work/runtime/bin/ikernel.new"
mv "$ROOT_DIR/work/runtime/bin/ikernel.new" "$ROOT_DIR/work/runtime/bin/ikernel"
echo "Built $ROOT_DIR/work/runtime/bin/ikernel"
