# xnu-userspaces

Run real **iOS 27.2.1 (`24B156`, `iPhone18,2`)** userspace on **mainline Linux (`aarch64`)** with hardware-accelerated **Adreno 740 (`drm/msm`)** 3D Metal/Turnip rendering, multi-touch/mouse/keyboard input, and a zero-copy **Wayland** Retina presenter (`wl_shm` + `wp_viewporter`).

> Tested on **Xiaomi Pad 6S Pro (`sheng`)** running Debian 13 (`trixie`) `aarch64`, mainline Linux kernel `7.3.4-sm8550` (`drm/msm`, Adreno 740).

---

## Screenshots

| Boot Logo | Lock Screen (iOS 27.2.1) | Settings — Display & Appearance |
| :---: | :---: | :---: |
| ![Apple Boot Logo](screenshot/Screenshot%20From%202026-12-08%2000-06-53.png) | ![iOS Lock Screen](screenshot/Screenshot%20From%202026-12-08%2000-08-18.png) | ![iOS Settings Appearance](screenshot/Screenshot%20From%202026-12-08%2000-10-20.png) |

---

## Key Features

- **Native Mainline Linux `drm/msm` 3D GPU Backend (`gpu3d_msm.rs`)**:
  - Serves the `virglrenderer` `msm` native context protocol directly over mainline Linux `DRM_IOCTL_MSM_*` (`/dev/dri/renderD128`) without Android KGSL or `drm2kgsl`.
  - Uses native `DRM_IOCTL_MSM_GEM_NEW` (`MSM_BO_CACHED` / `MSM_BO_WC`) shadow BOs to work cleanly on non-coherent Adreno 740 (`3d00000.gpu`) hardware.
  - 4-thread persistent `SyncPool` with 1 MiB chunking, 4-way parallel 4 KiB page hashing, per-page ARM64 `dc cvac` cache cleaning, `BoLife` write-back safety, and cross-context `IOSurface` fence synchronization (`~1.8 ms` upload, `~0.86 ms` download per submit).
- **Zero-Copy Wayland Display & Input Forwarder (`crates/xnu-wayland-display`)**:
  - Zero-copy `wl_shm` presentation directly from `xnuhost`'s `memfd` framebuffer (no CPU frame copy).
  - Hardware GPU bilinear scaling via `wp_viewporter` (`780x1688` Retina `@2x` → `340x736` logical floating window, with automatic `SlotPool` fallback when `wp_viewporter` is unavailable).
  - Standard Wayland client (works on GNOME/Mutter, Sway, and other Wayland compositors) with multi-touch, pointer click/drag, and keyboard forwarding over an `AF_UNIX` `SOCK_DGRAM` input socket (`input.sock`).
- **Linux 7.x + glibc 2.41 Compatibility**:
  - Unregisters `rseq` (`SYS_rseq`, `RSEQ_FLAG_UNREGISTER`) before spawning Darwin child tasks in `task.rs`, preventing `SIGSEGV (si_code=128)` crashes on modern Linux kernels.
  - Clean lifecycle handling (`trap cleanup EXIT INT TERM` and `wait -n`) so closing the Wayland window exits cleanly with zero leftover processes.

---

## Repository Layout

```text
.
├── crates/
│   └── xnu-wayland-display/          # Zero-copy Wayland presenter + input forwarder
├── screenshot/                       # Live screenshots from Xiaomi Pad 6S Pro
├── scripts/                          # Host environment inspection & helper scripts
├── track1-oneios-linux/
│   ├── patches/
│   │   └── 0001-linux-desktop-and-msm-gpu.patch   # Mainline Linux + drm/msm patch for OneiOS
│   ├── profiles/
│   │   └── xnuhost.conf              # Display (780x1688@60), RAM, CPU, Wi-Fi profile
│   └── run-wayland.sh                # One-command launcher for xnuhost + Wayland window
├── IMPLEMENTATION_PLAN.md            # Engineering notes and bring-up plan
└── LICENSE                           # MIT License
```

> **Note:** Proprietary Apple firmware, iOS images, and runtime artifacts under `work/`, `out/`, `upstream/`, and `track1-oneios-linux/OneiOS/` are intentionally gitignored and **not** distributed in this repository.

---

## Requirements

- **Hardware:** ARM64 (`aarch64`) Linux device with Qualcomm Adreno GPU supported by mainline `drm/msm` (tested on Snapdragon 8 Gen 2 / Adreno 740, 8 GB RAM + zram).
- **OS & Kernel:** Mainline Linux `aarch64` with `/dev/dri/renderD128` (`msm` driver) and a Wayland desktop session (`WAYLAND_DISPLAY`).
- **Toolchain:** Rust (`cargo` / `rustc`), `git`, and an unpacked OneiOS runtime + iOS image prepared in `work/` (see `track1-oneios-linux/OneiOS` upstream instructions).

---

## Quick Start

1. **Apply the Linux desktop & `drm/msm` patch** to `track1-oneios-linux/OneiOS` (if setting up from a fresh upstream checkout):
   ```bash
   git -C track1-oneios-linux/OneiOS apply ../../track1-oneios-linux/patches/0001-linux-desktop-and-msm-gpu.patch
   ```

2. **Build `xnuhost` and `xnu-wayland-display`**:
   ```bash
   cargo build --release --manifest-path track1-oneios-linux/OneiOS/runtime/Cargo.toml -p xnuhost
   cp track1-oneios-linux/OneiOS/runtime/target/release/xnuhost work/runtime/bin/xnuhost

   cargo build --release --manifest-path crates/xnu-wayland-display/Cargo.toml
   cp crates/xnu-wayland-display/target/release/xnu-wayland-display work/runtime/bin/xnu-wayland-display
   ```

3. **Launch iOS on Wayland**:
   ```bash
   ./track1-oneios-linux/run-wayland.sh
   ```

### Performance Tip (iOS 26/27 Liquid Glass)
Heavy multi-pass translucency shaders (Liquid Glass on Lock Screen / Control Center) can cause occasional stutters or Adreno PM4 opcode faults. For the smoothest UI experience, enable **Settings → Accessibility → Display & Text Size → Reduce Transparency** inside iOS.

---

## Credits & Acknowledgements

This project builds on and is inspired by the remarkable work of the open-source XNU, Darwin, and Adreno Linux communities:

- **[OneiOS (`akshaynexus/OneiOS`)](https://github.com/akshaynexus/OneiOS)** — Core `xnuhost` runtime, Darwin userspace loader, virtio-gpu/display/HID architecture, and `gpu3d_kgsl_svm` sync design that informed our mainline `drm/msm` backend.
- **Linux `drm/msm` & Mesa Turnip / Freedreno contributors** — Mainline Qualcomm Adreno kernel driver and open-source Vulkan/Turnip stack.
- **[`smithay-client-toolkit`](https://github.com/Smithay/client-toolkit) & [`wayland-rs`](https://github.com/Smithay/wayland-rs)** — Pure-Rust Wayland client bindings powering `xnu-wayland-display`.
- **Community references** — [UniXNU (`UniXNU/Adreno740`, `UniXNU/NativeMetal`)](https://github.com/UniXNU) and `droidloom` for architectural inspiration around native Adreno Metal translation and zero-copy Wayland presentation.

---

## License

This repository's original code (including `crates/xnu-wayland-display`, scripts, profiles, and patches) is licensed under the **MIT License** — see [LICENSE](LICENSE) for details.

Upstream projects (such as `OneiOS` and its dependencies) remain under their respective licenses. This repository does **not** contain or distribute any Apple proprietary binaries, firmware, or iOS images; users must supply their own legally obtained firmware.
