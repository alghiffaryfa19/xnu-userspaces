#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GO_DIR="$ROOT_DIR/work/tools/go"
GO_VER="${GO_VER:-1.26.0}"
OUT_BIN="$ROOT_DIR/work/runtime/bin/fwprep"

if [ ! -x "$GO_DIR/bin/go" ]; then
  mkdir -p "$ROOT_DIR/work/tools"
  TAR="go${GO_VER}.linux-arm64.tar.gz"
  echo "Downloading Go $GO_VER (linux-arm64)..."
  curl -fsSL "https://go.dev/dl/${TAR}" -o "$ROOT_DIR/work/tools/${TAR}"
  rm -rf "$GO_DIR"
  tar -C "$ROOT_DIR/work/tools" -xzf "$ROOT_DIR/work/tools/${TAR}"
  rm -f "$ROOT_DIR/work/tools/${TAR}"
fi

export PATH="$GO_DIR/bin:$PATH"
export GOPATH="$ROOT_DIR/work/tools/gopath"
export GOCACHE="$ROOT_DIR/work/tools/gocache"
mkdir -p "$ROOT_DIR/work/runtime/bin" "$GOPATH" "$GOCACHE"

cd "$ROOT_DIR/upstream/iDroid/tools/fwprep"
CGO_ENABLED=1 go build -trimpath -o "$OUT_BIN" .
echo "Built $OUT_BIN"
