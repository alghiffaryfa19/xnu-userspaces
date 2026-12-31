# xnu-userspaces

> **Runs Linux at the Core. Impersonates macOS on the Surface.**

Run real **macOS 27 (`26C5035r`, `MacBookPro18,3`)** and **iOS 27 (`24B156`)** userspaces natively on **mainline Linux (`aarch64`)** — **zero QEMU, zero GNOME, zero Wayland compositor** — powered by direct **Adreno 740 (`drm/msm`) NativeMetal (`0x4147`)**, **Direct DRM/KMS Zero-Copy DPU Scanout**, and a **Native 16 KB Page-Size Linux Kernel**.

> **Reference Hardware:** Xiaomi Pad 6S Pro (`sheng` / Snapdragon 8 Gen 2 `SM8550` / Adreno 740 / 8 GB RAM) running minimal Debian 13 (`trixie`) `aarch64` with mainline Linux `7.3.4-16k` (`CONFIG_ARM64_16K_PAGES=y`, `CONFIG_ARM64_VA_BITS=48`, `CONFIG_HZ=1000`, `PREEMPT`).

---

## Feature & Status Matrix

| Category | Feature | Status | Notes |
| :--- | :--- | :---: | :--- |
| **Core & Kernel** | Native ARM64 macOS 27 (`26C5035r`, `MacBookPro18,3`) | ✅ **Works** | Native ARM64 execution via `ikernel` (`tiann/iDroid`), no CPU emulation |
| **Core & Kernel** | Linux 16 KB Page Size (`CONFIG_ARM64_16K_PAGES=y`) | ✅ **Works** | Exact 1:1 match with Apple Silicon (`16384` B pages, `48-bit` VA, `THP=madvise`) |
| **Core & Kernel** | Darwin QoS (`RLIMIT_NICE -20`) | ✅ **Works** | `WindowServer` (`NI -5`) & foreground UI (`NI -4`) prioritized on P/Prime cores |
| **Display & GPU** | NativeMetal `0x4147` (`UniXNU/NativeMetal` ABI v2) | ✅ **Works** | Direct `drm/msm` Adreno 740, 0 IOMMU faults, O(1) BO submit |
| **Display & GPU** | Direct DRM/KMS Zero-Copy Scanout (No Cage/Wayland) | ✅ **Works** | `xnu-wayland-display --direct-drm` (`1.5 MB` RAM), Qualcomm DPU hardware scaler (`2280×1520 → 3048×2032 @ 144 Hz`) |
| **Display & GPU** | Zero-Flicker Touch & DMA-BUF Fence Sync | ✅ **Works** | `poll(dmabuf_fd, POLLIN)` waits for Adreno write fence before DPU flip + `Condvar` zero-poll wakeup |
| **Display & GPU** | 120 Hz ProMotion | ✅ **Works** | `kMaxFps=120`, `IDROID_HZ=120`, peaks up to `114.3 fps` zero-copy DMA-BUF |
| **Display & GPU** | Liquid Glass, Wallpaper, Dock & Settings Icons | ✅ **Works** | Pure-GPU YCbCr→BGRA8 CSC, CoreUI glyph patch, `--gpu-not iconservicesagent/ControlCenter/Terminal` |
| **Apps** | Safari, Terminal, TextEdit, Finder, QuickTime, System Settings | ✅ **Works** | Real-time typing via IOSurface seed sync, 1080p/4K video playback in QuickTime & Safari |
| **Apps** | VS Code (Electron) | ✅ **Works** | Runs smoothly with zero glitches; supports Remote-SSH to Linux host (`127.0.0.1`) |
| **Input & Hardware** | Touchscreen, Pogo Keyboard (`nanosic_wn8030`), Touchpad | ✅ **Works** | Direct `evdev` with `EVIOCGRAB` + `stty -isig` (`Ctrl+C` safe, never drops to Linux TTY) |
| **Input & Hardware** | Hardware Volume Keys, Power Sleep/Wake, Brightness Keys | ✅ **Works** | Bridged via `host-bridge.py` (`wpctl` + `brightnessctl`) |
| **Audio** | Quad-Speaker Audio & macOS Volume Slider | ✅ **Works** | `iDroidAudio.driver` → `audio-player.py` (`nice -10`, PipeWire 200 ms) + bidirectional `IDVL` |
| **Power & System** | Battery %, Live Charging Indicator & Power Adapter | ✅ **Works** | Real Linux `/sys/class/power_supply/*` (`IDBT`) → macOS `powerd` + menu bar lightning bolt |
| **Power & System** | Apple Menu → Restart / Shut Down / Log Out | ✅ **Works** | Clean `ikernel.reboot` → `systemctl reboot` / `poweroff` |
| **Power & System** | Performance Profiles (`hostctl perf`) | ✅ **Works** | `eco` / `balanced` / `turbo` GPU/CPU/UFS tuning + 5.5 GiB `zstd` ZRAM (`page-cluster=0`) |
| **Networking** | Wi-Fi + Internet Browsing + Clean Menu Bar Icon | ✅ **Works** | Live RSSI signal polling + `en0` IPv4/DNS sync in `preferences.plist` (no `!` badge; full Internet in Safari, VS Code, Terminal) |
| **Networking** | SSH Bidirectional (`macOS ↔ Linux/Laptop` port `2222`) | ✅ **Works** | `ikernel` `B_chroot` patch (`0007`) + `dev.idroid.sshd` LaunchDaemon on port `2222` (`ssh -J xiaomi-sheng@<ip> -p 2222 darwin@127.0.0.1`) |
| **Apple Services** | Mac App Store, Apple Music, Anisette-v3 (`unixnu-anisetted`) | ✅ **Works** | Ported UniXNU `unixnu-anisetted` (`127.0.0.1:6969`), `auth-compat`, `ids-compat`, `MusicBridge` (EME+MSE), `corefp-helper`, exec-time `ikernel` dylib injection (`0009`), and restored `amsaccountsd`/`amsengagementd`/`cloudd`/`apsd`/`fairplay`/`AirPlay`; App Store & Apple Music storefront load cleanly |
| **Video Decode** | Qualcomm Iris Hardware Video Decode (`VA-API`) | 🚧 **In Progress** | `libva-v4l2-iris` (`VAAPI_OK` for H.264/HEVC/VP9/AV1), `26C5035r` VideoToolbox + `VTDecoderXPCService` hook + `video-bridge.py`; embeds & QuickTime 4K work (`youtube.com` direct watch player blocked by YouTube JS/PO-token check) |
| **Display & GPU** | DPU 9.0 Multi-Layer Atomic KMS (`plane[47]` + `plane[53]`) | ✅ **Works** | `DRM_IOCTL_MODE_ATOMIC` commits primary (`plane[47]`) + 144 Hz `ARGB8888` hardware cursor (`plane[53]`) on the same VSync; Native 1:1 `3048×2032` (zero seam) or `2280×1520` (max FPS) |
| **Display & GPU** | UBWC 4.0 GPU Compression | ✅ **Works** | `NativeAdrenoMetal` runs UBWC 4.0 internally (`ubwc_version=4`, `macrotile=1`); `surf=4` DPU scanout stays linear (`IDROID_DRM_UBWC=1` / `IDROID_UBWC_GMEM_CLEAR=1` opt-in) |
| **Input & Hardware** | Native Control Center Brightness Slider | ❌ **Not Yet** | `ikernel` backlight bridge currently targets iOS (`AppleARMBacklight`), not macOS `DisplayServices`; use keyboard brightness keys or `hostctl brightness <1-100>` |
| **Apps** | Antigravity IDE (Electron 34+/37+ `UtilityProcess`) | ❌ **Not Yet** | UI/GPU opens cleanly, but `UtilityProcess` workers hit `brk` (`signal 5`) on V8/sandbox init |
| **Hardware** | Bluetooth (BlueZ `hostctl bt` + Native `hci0` HCI Bridge) | 🚧 **In Progress** | Linux BlueZ + PipeWire audio/HID works via `hostctl bt`; native macOS `bluetoothd` H4 HCI bridge (`bt-bridge.py` + `0010` patch) ready via `IDROID_BT_NATIVE=1` |
| **Hardware** | AirDrop (`UniXNU airdrop-compat` + Linux `owly` AWDL) | 🚧 **In Progress** | `libunixnu_airdrop_compat.dylib` injected into `rapportd` (`0009`) + `scripts/install-owly-airdrop.sh` & `hostctl airdrop on/off/send` saving directly to macOS `~/Downloads` |
| **Hardware** | Camera, Handoff | ❌ **Not Yet** | Virtual UVC camera & Handoff not wired yet |

---

## Architecture Highlights

- **Zero-Compositor Direct DRM/KMS (`crates/xnu-wayland-display/src/drm_direct.rs`)**:
  - Bypasses `Cage`, `wlroots`, `Wayland`, and `EGL/Mesa` entirely (~`1.5 MB` RSS, `< 1%` CPU).
  - Imports `WindowServer` DMA-BUF fds via `PRIME_FD_TO_HANDLE` + `ADDFB2`, waits for the Adreno GPU write fence via `poll(dmabuf_fd, POLLIN)`, and scans out directly to the Qualcomm DPU hardware plane (`2280×1520 → 3048×2032 @ 144 Hz`).
  - Automatic fallback to `Cage` if DRM master or plane scaling fails.
- **Direct Mainline `drm/msm` NativeMetal (`track2-idroid-linux/patches/0003-ikernel-nativemetal-direct-msm.patch`)**:
  - Serves `NativeAdreno ABI v2` (`0x4147`) directly over `/dev/dri/renderD128` with O(1) BO deduplication, reusable scratch buffers, and automatic IOSurface `seed` synchronization for CPU-rendered apps (`Terminal`, `Safari` text inputs, `ControlCenter`).
- **16 KB Kernel & System Tuning (`macos-perf-tune`)**:
  - Runs on `Linux 7.3.4-16k` (`16384` B pages, `48-bit` VA) with `THP=madvise` (eliminates 32 MiB huge-page bloat, saving `~1.4 GiB` RAM), UFS 4.0 `scheduler=none` + `read_ahead_kb=256`, `vm.swappiness=10`, `vm.page-cluster=0`, 5.5 GiB `zstd` ZRAM, and 10 ms Adreno devfreq polling.

---

## Quick Update (On Device)

Install or update the latest prebuilt `xnu-macos-runtime_arm64.deb` directly on your Xiaomi Pad 6S Pro:

```bash
curl -fsSL https://raw.githubusercontent.com/alghiffaryfa19/xnu-userspaces/main/scripts/install-runtime-deb.sh | sudo bash
```

Switch performance profiles anytime from macOS Terminal:

```bash
hostctl perf eco       # Battery saver (GPU 220–475 MHz)
hostctl perf balanced  # Daily default (GPU 475–680 MHz)
hostctl perf turbo     # Max responsiveness (GPU 680 MHz, Prime X3 min 2.34 GHz)
hostctl brightness 70  # Set panel brightness (1–100%)
```

---

## Repository Layout

```text
.
├── .github/workflows/
│   ├── build-macos-runtime-deb.yml   # Builds xnu-macos-runtime_arm64.deb (Ubuntu ARM64 fast path)
│   └── build-nativemetal-bundle-macos.yml  # Builds NativeAdrenoMetal-mac.bundle + helpers on macOS
├── crates/
│   └── xnu-wayland-display/          # Direct DRM/KMS presenter (drm_direct.rs) + Wayland fallback
├── scripts/
│   └── install-runtime-deb.sh        # One-liner .deb updater for Xiaomi Pad 6S Pro
├── track2-idroid-linux/
│   ├── patches/                      # 0003 (drm/msm), 0004 (backlight), 0005 (MacBookPro 120Hz),
│   │                                 # 0006 (26C5035r VideoToolbox), 0007 (B_chroot sshd)
│   ├── host-bridge.py                # Battery, Wi-Fi, Volume, evdev keys, hostctl bridge
│   ├── audio-player.py               # Low-jitter PipeWire PCM player (nice -10)
│   ├── video-bridge.py               # Qualcomm Iris VA-API / FFmpeg VideoToolbox decoder bridge
│   ├── run-wayland.sh                # Unified iDroid launcher (Direct DRM / Wayland)
│   └── run-macos-wayland.sh          # macOS 27 (2280×1520@120Hz) launcher wrapper
├── track1-oneios-linux/              # Track 1: iOS 27 on OneiOS + drm/msm
├── screenshot/                       # Device screenshots
└── LICENSE                           # MIT License
```

> **Note:** Proprietary Apple firmware, macOS/iOS images, and build outputs under `work/`, `out/`, and `upstream/` are intentionally gitignored and **not** distributed in this repository.

---

## Credits & Acknowledgements

- **[`tiann/iDroid`](https://github.com/tiann/iDroid)** — Core `ikernel`, `fwprep`, `idroid-dns`, `iDroidAudio.driver`, and VideoToolbox bridge architecture.
- **[`UniXNU/NativeMetal`](https://github.com/UniXNU/NativeMetal) & [`UniXNU/UniXNU-sheng`](https://github.com/UniXNU/UniXNU-sheng)** — Native Adreno 740 Metal translation (`fuxi/ycbcr-csc-turnip`) and DPU 9.0 multi-layer / `26C5035r` inspiration.
- **[`akshaynexus/OneiOS`](https://github.com/akshaynexus/OneiOS)** — Track 1 runtime & `drm/msm` sync design.
- **[`phxinyang/qualcomm-iris-vaapi`](https://github.com/phxinyang/qualcomm-iris-vaapi)** & **SM8550 Mainline Linux contributors** — Qualcomm Iris V4L2 VA-API driver and `sm8550-mainline` 7.3.4 kernel support.
- **[`smithay-client-toolkit`](https://github.com/Smithay/client-toolkit) & [`wayland-rs`](https://github.com/Smithay/wayland-rs)** — Rust Wayland client bindings for fallback mode.

---

## License

Original code in this repository (`crates/xnu-wayland-display`, scripts, bridges, and patches) is licensed under the **MIT License** — see [LICENSE](LICENSE). Upstream projects remain under their respective licenses. Users must supply their own legally obtained Apple firmware.
