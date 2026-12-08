#!/usr/bin/env python3
"""Patch UniXNU/NativeMetal Rust crates for OneiOS iOS arm64e target.

1. Injects OneiOS 0x4149 (DROIDVM_VIRTGPU_*) `pub mod iokit` under `#[cfg(target_os = "ios")]`
   into `rust/backend-xnu-adreno/src/transport.rs`.
2. Extends `target_os = "macos"` cfg gates in `rust/native-metal-v2-ffi/src/lib.rs` to
   `any(target_os = "macos", target_os = "ios")` so iOS uses real `IoKitAdrenoTransport`
   instead of `MockXnuTransport`.
"""
import pathlib
import sys

def main() -> int:
    if len(sys.argv) != 3:
        print(f"Usage: {sys.argv[0]} <nativemetal_root> <oneios_virtgpu_transport.rs>", file=sys.stderr)
        return 2

    nm_root = pathlib.Path(sys.argv[1])
    transport_addon = pathlib.Path(sys.argv[2]).read_text(encoding="utf-8")

    transport_rs = nm_root / "rust/backend-xnu-adreno/src/transport.rs"
    src = transport_rs.read_text(encoding="utf-8")
    if 'target_os = "ios"' not in src:
        src = src.rstrip() + "\n\n" + transport_addon.lstrip()
        transport_rs.write_text(src, encoding="utf-8")
        print(f"Patched {transport_rs} with OneiOS virtgpu transport")

    ffi_rs = nm_root / "rust/native-metal-v2-ffi/src/lib.rs"
    ffi_src = ffi_rs.read_text(encoding="utf-8")
    replacements = [
        (
            '#[cfg(all(target_os = "macos", not(test), not(feature = "host-mock")))]',
            '#[cfg(all(any(target_os = "macos", target_os = "ios"), not(test), not(feature = "host-mock")))]',
        ),
        (
            '#[cfg(any(not(target_os = "macos"), test, feature = "host-mock"))]',
            '#[cfg(any(not(any(target_os = "macos", target_os = "ios")), test, feature = "host-mock"))]',
        ),
        (
            '#[cfg(not(all(target_os = "macos", not(test), not(feature = "host-mock"))))]',
            '#[cfg(not(all(any(target_os = "macos", target_os = "ios"), not(test), not(feature = "host-mock"))))]',
        ),
        (
            '#[cfg(target_os = "macos")]',
            '#[cfg(any(target_os = "macos", target_os = "ios"))]',
        ),
        (
            'const DESKTOP_MIN_RESIDENT_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB',
            'const DESKTOP_MIN_RESIDENT_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB (iOS 3 GiB guest)',
        ),
        (
            'const DESKTOP_MAX_RESIDENT_BYTES: u64 = 8 * 1024 * 1024 * 1024; // 8 GiB',
            'const DESKTOP_MAX_RESIDENT_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB (iOS 3 GiB guest)',
        ),
        (
            'const DESKTOP_MAX_RECLAIMABLE_POOL_BYTES: u64 = 256 * 1024 * 1024;',
            'const DESKTOP_MAX_RECLAIMABLE_POOL_BYTES: u64 = 16 * 1024 * 1024;',
        ),
    ]
    total = 0
    for old, new in replacements:
        c = ffi_src.count(old)
        if c:
            ffi_src = ffi_src.replace(old, new)
            total += c
    ffi_rs.write_text(ffi_src, encoding="utf-8")
    print(f"Patched {ffi_rs}: {total} target_os cfg gate(s) extended to iOS")
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
