#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IDROID_DIR="$ROOT_DIR/upstream/iDroid"
GPU_SRC="$ROOT_DIR/work/idroid/gpu-src"
GPU_BUILD="$ROOT_DIR/work/idroid/gpu-build"
RVG="$GPU_SRC/reims-vgpu"
CARGO_HOME_DIR="$ROOT_DIR/work/tools/cargo"
RUNTIME_BIN="$ROOT_DIR/work/runtime/bin"
RUNTIME_LIB="$ROOT_DIR/work/runtime/lib"

if [ ! -d "$RVG" ]; then
  IDROID_GPU_SRC="$GPU_SRC" bash "$IDROID_DIR/scripts/gpu-sources.sh"
fi

cat > "$RVG/rust-toolchain.toml" <<'EOF'
[toolchain]
channel = "stable"
EOF

cat > "$RVG/.cargo/config.toml" <<'EOF'
[alias]
xtask = "run --package xtask --"

[env]
enable_zone_allocator = "no"
EOF

cat > "$GPU_SRC/sdl3-linux.cmake" <<'EOF'
set(SDL_X11 OFF CACHE BOOL "" FORCE)
set(SDL_X11_XSCRNSAVER OFF CACHE BOOL "" FORCE)
EOF

(
  cd "$RVG"
  CMAKE_TOOLCHAIN_FILE="$GPU_SRC/sdl3-linux.cmake" \
  CARGO_HOME="$CARGO_HOME_DIR" \
    cargo rustc --release -p reims-vgpu-c --lib --crate-type cdylib \
      --no-default-features --features vulkan -- -C link-arg=-Wl,-soname,libreims_vgpu.so
  CMAKE_TOOLCHAIN_FILE="$GPU_SRC/sdl3-linux.cmake" \
  CARGO_HOME="$CARGO_HOME_DIR" \
    cargo build --release -p reims-vgpu-c -p reims-vgpu-vulkan \
      --no-default-features --features reims-vgpu-c/vulkan --bin reims-vgpu-compile
)

mkdir -p "$RUNTIME_BIN" "$RUNTIME_LIB" "$GPU_BUILD"
cp "$RVG/target/release/libreims_vgpu_c.so" "$RUNTIME_LIB/libreims_vgpu.so"
cp "$RVG/target/release/reims-vgpu-compile" "$RUNTIME_BIN/reims-vgpu-compile"

cp "$IDROID_DIR/gpu/host/gpu-host.cpp" "$GPU_BUILD/gpu-host.cpp"
cp "$ROOT_DIR/track2-idroid-linux/gpu-host-linux/display_out.hpp" "$GPU_BUILD/display_out.hpp"

g++ -std=c++17 -O2 -Wall -Wextra -Wno-unused-parameter \
  -I "$GPU_BUILD" \
  -I "$RVG/crates/reims-vgpu-c/include" \
  -I "$RVG/crates/reims-vgpu-graphics/include" \
  -I "$RVG/guest/kext/src" \
  -I "$IDROID_DIR/kernel" \
  "$GPU_BUILD/gpu-host.cpp" \
  -o "$RUNTIME_BIN/gpu-host" \
  -L "$RUNTIME_LIB" -lreims_vgpu -lpthread -ldl \
  -Wl,-rpath,'$ORIGIN/../lib:$ORIGIN'

echo "Installed GPU host runtime:"
ls -lh "$RUNTIME_LIB/libreims_vgpu.so" "$RUNTIME_BIN/reims-vgpu-compile" "$RUNTIME_BIN/gpu-host"
