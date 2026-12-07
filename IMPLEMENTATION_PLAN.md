# Implementation Plan: Menjalankan iPadOS/iOS & macOS Userspace di Atas Debian 13 ARM64 (Xiaomi Pad 6S Pro / `sheng`, RAM 8 GB)

> **Target Eksekutor:** Dokumen ini dirancang sebagai *handoff-grade engineering specification* agar dapat langsung dieksekusi oleh model AI lain (atau engineer) secara bertahap, deterministik, dan terverifikasi di workspace `/home/fauzan/apps/xnu-userspaces`.

---

## 1. Audit Hardware & Environment Host (Data Terverifikasi)

Hasil inspeksi langsung pada host target:

| Parameter | Nilai Aktual pada Host | Implikasi Arsitektural |
|---|---|---|
| **Device / SoC** | Xiaomi Pad 6S Pro (`sheng`), Qualcomm SM8550 (Snapdragon 8 Gen 2) | Sama seperti Galaxy S23 (`kalama`), dukungan ARMv9 penuh |
| **CPU Topology** | 8 core: `cpu0-2` Cortex-A510 (cap `222`, 2.02 GHz), `cpu3-4` Cortex-A710 (cap `657`, 2.80 GHz), `cpu5-6` Cortex-A715 (cap `657`, 2.80 GHz), `cpu7` Cortex-X3 (cap `1024`, 2.96 GHz) | Ideal untuk pinning XNU ke P-cores (`3,4,5,6` atau `4,5,6,7`) dan menyisakan E-cores + 1 P-core untuk Debian Linux & Wayland |
| **ISA Extensions** | Hardware PAC (`paca`, `pacg`), `bti`, `atomics` (LSE), `lrcpc`, `i8mm` | **Memenuhi syarat wajib** binary modern macOS/iPadOS 27 (tidak butuh emulasi non-PAC) |
| **OS & Kernel** | Debian GNU/Linux 13 (`trixie`) `aarch64`, Kernel `7.3.4-sm8550-ga4af4a31d50b-dirty` | Mainline kernel baru (`7.3.4`), headers & `Module.symvers` tersedia di `/usr/src/linux-headers-7.3.4-sm8550-ga4af4a31d50b-dirty` |
| **Page Size & VA/PA** | `4096` bytes (`CONFIG_ARM64_4K_PAGES=y`), `VA_BITS=48`, `PA_BITS=48` | XNU harus memakai mode 4K host granule (`linux64_vm16k` atau 4K); *perhatikan* perbedaan `VA_BITS=48` vs `39` pada OneiOS (S24) |
| **Virtualization (EL2)** | **TIDAK ADA `/dev/kvm`** (meski `CONFIG_KVM=y`, boot di EL1 di bawah QHEE/TZ) | **Hypervisor KVM tidak bisa dipakai.** Wajib pendekatan *hypervisor-less* (`xnuhost` userspace atau `xnu.ko` LKM) |
| **RAM & Swap** | `MemTotal: 7.3 GiB` (`7,645,000 kB`), `SwapTotal: 14.6 GiB` (termasuk `zram`), cmdline aktif: `cma=3840M@0x8c0000000-0xa00000000` | **Batas kritis utama.** Tidak bisa mengalokasikan 8 GB contiguous RAM seperti default `AFK-surf/xnulinux` |
| **GPU & DRM** | Adreno 740 via **mainline `drm/msm`** (`/dev/dri/card0`, `/dev/dri/renderD128`, `qcom,sm8550-dpu`, Mesa `25.0.7` Turnip/Freedreno). **TIDAK ADA `/dev/kgsl-3d0`** | Tidak perlu `drm2kgsl` (Android KGSL)! Bisa pakai passthrough `drm/msm` native context langsung atau `virglrenderer` Venus di atas Turnip |
| **Shared Memory** | `/dev/udmabuf` (`udmabuf.size_limit_mb=256`), `/dev/dma_heap/{system,default_cma_region,reserved}` | Zero-copy DMA-BUF sharing ke Wayland & GPU siap dipakai (naikkan `udmabuf.size_limit_mb` ke `512`–`1024` jika perlu untuk GPU BO) |
| **Display & Compositor** | Panel `3048x2032` (3:2), Wayland compositor **Denial `0.6.5-1`** (`WAYLAND_DISPLAY=wayland-0`), `ktz8866-backlight` | Bisa integrasi langsung dengan Denial Wayland (`xdg-shell`, `linux-dmabuf-v1`, `linux-drm-syncobj`, dan protokol opsional `denial_*`) |
| **Audio / Net / Input** | PipeWire `1.4.2`, `/dev/net/tun`, `/dev/uinput`, `/dev/fuse`, `qcom-battmgr-bat` | Semua primitif bridge Linux desktop tersedia |
| **Toolchain Terpasang** | `gcc 14.2.0`, `clang 19.1.7`, `rustc`/`cargo`, `python3`, `make`, `libvulkan-dev 1.4.309`, `libwayland-dev 1.23.1`, `libpipewire-0.3-dev` | Siap kompilasi Rust, C, dan Linux LKM secara native di device |
| **Disk Tersisa** | `/dev/root`: `170G` total, `151G` terpakai, **HANYA `13 GiB` tersedia** | **BLOCKER WAJIB DICEK DI PHASE 0!** Tidak cukup untuk build XNU + macOS disk (~35–45 GB) atau bahkan IPSW + build cache iPadOS (~15–20 GB) tanpa bersih-bersih atau storage eksternal (USB-C SSD / loop image) |

---

## 2. Analisis & Sintesis 4 Referensi GitHub

| Repo Referensi | Mekanisme Inti | Kelebihan untuk Host Ini | Batasan / Mengapa Tidak Bisa Dipakai Mentah | Peran dalam Arsitektur Kita |
|---|---|---|---|---|
| **1. `akshaynexus/OneiOS`** | Menjalankan XNU 12377 **100% di userspace Linux** (`runtime/xnuhost` Rust) tanpa `.ko` dan tanpa `/dev/kvm`. Proses iOS = proses Linux dari 1 PAC-key factory; `seccomp` menangkap `svc`/fault ke thread vCPU XNU. | • **Aman (zero kernel panic)** di Linux 7.3.4.<br>• **Ramah RAM 8 GB:** mendukung `ram=auto`, `ram-ondemand=1`, `ram-giveback=1`; iOS/iPadOS 27 hanya butuh **2.5–3.5 GB RAM**.<br>• Sudah ada profil SM8550 (`docs/s23.md`).<br>• Tidak butuh Mac/Xcode (`oneios-tool` fetch IPSW CDN & prelink di Linux). | • Target default Android NDK (`aarch64-linux-android`).<br>• Display memakai Android `SurfaceFlinger` (`oneios-display`).<br>• GPU memakai Android `/dev/kgsl-3d0` (`drm2kgsl`).<br>• Audio/BT/Wi-Fi memakai `AAudio`/`hwbinder`/`AIDL`.<br>• Kernel `XNU_HOSTED` menaruh base di `0x2000000000` (asumsi VA 39-bit S24; perlu verifikasi di VA 48-bit). | **Basis utama Track 1 (iPadOS / iOS 27 Userspace).** Kita port `xnuhost` ke `aarch64-unknown-linux-gnu` + tambah backend `hw-backend=linux-desktop` (`drm/msm` + Wayland + PipeWire). |
| **2. `AFK-surf/xnulinux`** | Memuat XNU sebagai **Linux Kernel Module (`xnu.ko`)** + bridge `fki.ko` langsung di EL1. Tanpa hypervisor, tanpa overhead `seccomp`. Mendukung full macOS 27 + `kexts/` (`XnuDrm`, `XnuDisplay`, `XnuInput`, `XnuEthernet`, `XnuChan`) + GPU via `xnudrmd_virgl.c` (virglrenderer Venus) + `XnuCpuMetal`. | • **Performa paling mendekati native** (syscall ~270 ns, tidak ada round-trip `seccomp`).<br>• Mendukung **Linux 7.x** (`scoped_ksimd` sudah ditangani di `fki_arm64.c`).<br>• Sudah ada `xnudrmd_virgl.c` untuk render node non-virtio-gpu (`/dev/dri/renderD128`). | • **Syarat RAM 16 GB:** `mode=3` mewajibkan 1 blok RAM fisik **contiguous** (CMA / `carve_base`, default `RAM_MB=7900`). Di host 8 GB dengan `cma=3840M`, CMA mudah terfragmentasi (`CmaFree: 56 kB`) & macOS 27 standar memakan >4.5 GB.<br>• Pembuatan disk macOS (`mk-macvm-disk.sh`) butuh Mac dengan Xcode (kecuali memakai image/PureDarwin yang sudah ada). | **Basis utama Track 2 (macOS 27 Native-Speed LKM).** Diperbaiki masalah RAM 16 GB-nya menggunakan patch chunked RAM dari `xnuDroid`. |
| **3. `Dere3046/xnuDroid`** | Fork dari `AFK-surf/xnulinux` khusus untuk device ARM64 mobile / RAM terbatas. Menambahkan **`mode=4` 16K-Chunked Non-Contiguous RAM** (`fki_chunk_alloc_16k` + `patches/0002-linux64-add-16k-chunked-ram.patch` + tabel translasi GPA↔HPA `g2h`/`h2g` di XNU `pmap`), `auto_slide=1` untuk jendela L1 VA, dan patch S1PIE (`0001`). | • **Memecahkan tembok RAM 16 GB & CMA!** XNU tidak lagi butuh 1 blok fisik 4–8 GB contiguous; RAM dialokasikan per **16 KB chunk** (order-2) dari `buddy → CMA → reclaim → alloc_contig_range → GFP_KERNEL`.<br>• Bisa jalan stabil dengan `ram_mb=3072`–`3584` di host 8 GB tanpa `mem=` carve-out permanen. | • Dibuat untuk kernel Android GKI menggunakan `Dere3046/KMSDK` (`HooKern` / `hk_*`, clone URL di `fetch-deps.sh` hardcoded SSH `git@github.com:`).<br>• Belum membawa stack `gpu/xnu-drm` + `kexts/` selengkap upstream `AFK-surf/xnulinux`. | **Pemasok patch memori & kernel untuk Track 2:** Kita *cherry-pick / port* `fki_chunk_alloc_16k` (`src/core/fki_mem.c`) + `patches/0002-linux64-add-16k-chunked-ram.patch` + `mode=4` di `xnu_boot.c` ke atas `AFK-surf/xnulinux` (Linux 7.3.4). |
| **4. `denialwm/droidloom`** | Menjalankan userspace Android di atas kernel Linux via namespaces, dengan frontend grafis & desktop terintegrasi sangat bersih ke Wayland (**Denial** / Hyprland): `xdg-shell` + `linux-dmabuf-v1` + `linux-drm-syncobj` (zero-copy, explicit sync), PipeWire audio, clipboard, input Wayland, dan protokol opsional `denial_insets_v1` / `denial_frame_timeline_v1` / `denial_text_input_panel_v1`. | • Host ini **sudah menjalankan Denial `0.6.5-1`**!<br>• Pola arsitektur Wayland presenter + DMA-BUF + PipeWire + explicit sync-nya **100% cocok** untuk menampilkan framebuffer/scanout XNU (baik dari Track 1 maupun Track 2) sebagai jendela native di Debian Wayland. | • Tidak memiliki runtime XNU/Mach-O (Android memakai syscall Linux + Binder secara langsung). | **Blueprint Layer Presentasi & Integrasi Desktop (Shared Component `xnu-wayland-display`)** untuk kedua Track! |

---

## 3. Strategi Dual-Track & Struktur Workspace

Karena host ini memiliki **RAM 8 GB**, **NO `/dev/kvm`**, **Kernel Linux 7.3.4**, dan **Denial Wayland**, implementasi dibagi menjadi **1 Shared Foundation + 2 Track Independen**:

- **Track 1 (DIREKOMENDASIKAN MULAI DULU — iPadOS / iOS 27 via Userspace `xnuhost` + Wayland + `drm/msm`):**
  - Paling aman (0% risiko kernel panic pada Linux 7.3.4).
  - Paling cocok untuk RAM 8 GB (iPadOS/iOS 27 berjalan nyaman di 2.5–3.5 GB dengan `ram-ondemand=1`).
  - Tidak butuh perangkat Mac untuk membuat image sistem.
  - UX paling alami untuk tablet layar sentuh 12.4" `3048x2032`.
- **Track 2 (Performance / Desktop macOS 27 — `xnulinux` + `xnuDroid` Mode 4 Chunked RAM + Wayland):**
  - Jika kebutuhan utama adalah **macOS 27** (`Finder`, `Terminal`, `Safari`, tools Darwin desktop) dengan kecepatan native EL1 tanpa overhead `seccomp`.
  - Memecahkan masalah RAM 16 GB yang sebelumnya gagal di host ini lewat **16K-chunked RAM (`mode=4`)** + pemangkasan daemon macOS + `virglrenderer` mode thread.

### Struktur Direktori Target (`/home/fauzan/apps/xnu-userspaces`)

```text
/home/fauzan/apps/xnu-userspaces/
├── IMPLEMENTATION_PLAN.md          # Dokumen ini
├── scripts/
│   ├── 00-check-host.sh            # Verifikasi prasyarat host (disk, RAM, GPU, kernel)
│   ├── 01-setup-deps.sh            # Instalasi paket Debian 13 & Rust targets
│   └── 02-clone-upstreams.sh       # Clone repo referensi ke upstream/
├── upstream/                       # Git clones read-only (di-gitignore)
│   ├── OneiOS/                     # akshaynexus/OneiOS
│   ├── xnulinux/                   # AFK-surf/xnulinux
│   ├── xnuDroid/                   # Dere3046/xnuDroid
│   └── droidloom/                  # denialwm/droidloom (referensi protokol Wayland/Denial)
├── crates/
│   └── xnu-wayland-display/        # Shared Wayland + DMA-BUF + PipeWire presenter (pola Droidloom)
├── track1-oneios-linux/            # Fork/patch workspace OneiOS untuk Debian arm64 + drm/msm + Wayland
│   ├── patches/                    # Patch terhadap upstream/OneiOS
│   └── profiles/                   # host-xiaomi-pad-6s-pro-sheng.toml & xnuhost.conf
├── track2-xnulinux-lowram/         # Fork/patch workspace xnulinux + xnuDroid mode=4 untuk RAM 8GB
│   ├── patches/                    # Patch port mode=4 ke xnulinux fki-ko, xnu-ko, xnu-patches
│   └── config/                     # xnulinux-sheng-8gb.conf & daftar LaunchDaemons untuk trim RAM
└── work/                           # Build artifacts & images (symlink ke storage besar jika disk internal penuh)
```

> **ATURAN LEGAL & REPO:** Jangan pernah meng-commit binary milik Apple (IPSW, `kernel.kc`, kexts Apple, APFS system/os/app images, dyld shared cache, trust caches) ke git. Semua artefak Apple harus berada di dalam `work/` yang tercantum di `.gitignore`.

---

## 4. Phase 0: Persiapan Host, Storage, Memory & Dependencies (Wajib untuk Semua Track)

### Langkah 0.1 — Mitigasi Kritis: Disk Space & Memory Hygiene
1. **Cek Storage (`df -h`):** Saat ini `/dev/root` hanya tersisa **13 GiB**.
   - **Kebutuhan Minimum:**
     - Track 1 (iPadOS/iOS 27): minimal **20–25 GiB** kosong (Rust build cache + XNU build + IPSW + `os.img`/`systemos.img`/`app.img`/`data.img`).
     - Track 2 (macOS 27): minimal **45–60 GiB** kosong (XNU build + APFS macOS disk 30+ GB).
   - **Tindakan untuk Model Eksekutor:**
     - Cek `df -h /home/fauzan/apps/xnu-userspaces`. Jika ruang kosong `< 25 GiB`, **BERHENTI dan tanya user** apakah ingin:
       1. Memasang SSD/flashdisk USB-C eksternal (misal di `/mnt/xnu-work`) dan membuat symlink `ln -s /mnt/xnu-work /home/fauzan/apps/xnu-userspaces/work`, **ATAU**
       2. Membersihkan direktori besar di `/home` sebelum lanjut.
2. **Audit `udmabuf` & `cma=`:**
   - Saat ini cmdline memiliki `udmabuf.size_limit_mb=256` dan `cma=3840M@0x8c0000000-0xa00000000`.
   - Untuk **Track 1**, `cma=3840M` tidak dibutuhkan oleh `xnuhost` (malah bisa menghambat alokasi non-movable kernel jika terpakai), tetapi **tidak menghalangi pengujian awal** selama `MemAvailable` cukup. Rekomendasi jangka panjang: setelah Track 1 atau Track 2 (`mode=4`) jalan, kurangi `cma=` menjadi `256M` atau `512M` dan naikkan `udmabuf.size_limit_mb=1024` di bootargs kernel.
   - Cek izin akses `/dev/udmabuf`, `/dev/dri/renderD128`, `/dev/net/tun` untuk user `fauzan` (atau pastikan aturan udev / grup `render`, `video`, `kvm`).

### Langkah 0.2 — Instalasi Paket Sistem & Toolchain
Buat dan jalankan `scripts/01-setup-deps.sh` (minta izin `sudo` bila perlu):
- **Build essentials & kernel tools:** `build-essential git curl pkg-config cmake ninja-build meson bison flex lld llvm clang python3-dev bc libssl-dev libelf-dev dwarves`
- **Graphics / Wayland / Audio / Virgl:** `libdrm-dev libgbm-dev libwayland-dev wayland-protocols libxkbcommon-dev libpipewire-0.3-dev libepoxy-dev libvulkan-dev vulkan-tools mesa-vulkan-drivers`
- **Networking & Disk:** `iproute2 iptables nftables bridge-utils zstd squashfs-tools`
- **Rust targets:**
  ```bash
  rustup target add aarch64-unknown-linux-gnu aarch64-unknown-none
  ```

### Langkah 0.3 — Clone 4 Referensi ke `upstream/`
Buat `scripts/02-clone-upstreams.sh` (gunakan HTTPS semua, **jangan SSH**):
```bash
mkdir -p upstream
git clone --depth 1 https://github.com/akshaynexus/OneiOS.git upstream/OneiOS
git clone --depth 1 https://github.com/AFK-surf/xnulinux.git upstream/xnulinux
git clone --depth 1 https://github.com/Dere3046/xnuDroid.git upstream/xnuDroid
git clone --depth 1 https://github.com/denialwm/droidloom.git upstream/droidloom
```
> **Catatan Khusus `xnuDroid`:** Di `upstream/xnuDroid/scripts/fetch-deps.sh` baris 13 terdapat `git clone git@github.com:Dere3046/KMSDK.git .sdk` (SSH). Jangan jalankan skrip tersebut mentah-mentah; jika perlu membaca KMSDK, gunakan HTTPS `https://github.com/Dere3046/KMSDK.git`.

### Verification Gate 0 (Wajib Lulus Sebelum Lanjut)
- [ ] `df -BG work | awk 'NR==2 {print $4}'` ≥ `25G` (Track 1) atau ≥ `50G` (Track 2).
- [ ] `vulkaninfo --summary` menampilkan **Turnip Adreno (TM) 740** (bukan hanya `llvmpipe`).
- [ ] `ls -l /dev/dri/renderD128 /dev/udmabuf /dev/net/tun` semuanya ada.
- [ ] Semua 4 direktori di `upstream/` ter-clone lengkap.

---

## 5. Shared Component: `crates/xnu-wayland-display` (Terinspirasi `denialwm/droidloom`)

Komponen ini dibangun sebagai crate Rust mandiri yang dipakai oleh **Track 1 (`xnuhost`)** dan **Track 2 (`xnulinux` / `xnuDroid`)** untuk menampilkan layar iPadOS/macOS secara native di compositor **Denial Wayland (`wayland-0`)** tanpa `SurfaceFlinger` Android dan tanpa polling file `.raw` yang lambat.

### Spesifikasi Teknis `xnu-wayland-display`
Pelajari protokol & pola dari `upstream/droidloom/graphics/` dan `upstream/droidloom/docs/contracts/`:

1. **Transport Input Frame (Unix Domain Socket + FD Passing `SCM_RIGHTS`):**
   - Mendukung dua protokol sumber (dipilih via CLI flag `--proto oneios|xnulinux`):
     - `oneios`: Kompatibel dengan `session/display.sock` milik `OneiOS` (`runtime/display/`). Menerima descriptor buffer (memfd / DMA-BUF fd) + metadata (`width`, `height`, `stride`, `format` XRGB8888 / ABGR8888 / RGBA16F, `damage rects`, `sync_fd`) dan mengirim balik *release fence / ACK* agar frame pacing mengikuti VSync.
     - `xnulinux`: Membaca framebuffer shared-memory/mmap dari `/dev/xnu-fb` (atau file mmap `fb_dump` pada tahap bring-up) dengan notifikasi frame via `/dev/xnu-chan1` atau timer VSync.
2. **Presentasi Wayland (Zero-Copy DMA-BUF + Fallback SHM):**
   - Wajib gunakan protokol standar Wayland: `xdg-shell` (`xdg_toplevel`), `zwp_linux_dmabuf_v1` (v4), `wp_linux_drm_syncobj_manager_v1` (jika didukung Denial `0.6.5`), dan fallback `wl_shm` (untuk fase bring-up 2D sebelum GPU 3D aktif).
   - **Integrasi Opsional Denial Compositor:** Deteksi keberadaan global `denial_frame_timeline_v1` (frame grant sesuai refresh panel), `denial_insets_v1` (area status bar/gestur tablet), dan `denial_text_input_panel_v1` (OSK). Jika tidak tersedia, jatuh kembali ke `wl_surface.frame` callback standar.
   - Ukuran awal default: `1524x1016` (scale `2.0` dari native `3048x2032` 3:2) untuk mode windowed, atau fullscreen `3048x2032` (`scale=2` untuk iPadOS / macOS HiDPI).
3. **Input Forwarding (Tanpa Exclusive `evdev` Grab):**
   - Tangkap event `wl_touch` (multitouch jari), `zwp_tablet_v2` (stylus jika ada), `wl_pointer` (mouse/trackpad + scroll), dan `wl_keyboard` (xkbcommon keycode → USB HID Usage ID).
   - Kirim paket input lewat socket kontrol ke `xnuhost` (`virtio-input` di Track 1) atau ke queue `XnuInput` (di Track 2).
   - **Keamanan Host:** Tidak pernah meng-grab `/dev/input/event*` secara eksklusif sehingga tombol hardware tablet, gestur Denial, dan aplikasi Debian Linux tetap responsif 100%.

### Verification Gate Shared Component
- [ ] `cargo test --manifest-path crates/xnu-wayland-display/Cargo.toml` lulus.
- [ ] Jalankan self-test producer (`--self-test-pattern`): jendela Wayland muncul di Denial, merender pola animasi 60/120 FPS lewat `wl_shm` dan lewat `/dev/udmabuf` → `linux-dmabuf-v1`, serta mencetak log sentuhan/keyboard/pointer dengan tepat.

---

## 6. Track 1 (Primary Recommended): iPadOS / iOS 27 Userspace via `OneiOS` (`xnuhost`) + Linux Native Bridges

> **Mengapa Track 1 menjadi prioritas pertama?**
> 1. **100% Userspace:** Tidak memuat kernel module ke Linux `7.3.4-sm8550` → nol risiko kernel panic/bootloop.
> 2. **Pas untuk RAM 8 GB:** iPadOS/iOS 27 membutuhkan ~2.5–3.5 GB RAM dan `xnuhost` sudah mendukung `ram-ondemand=1` + `ram-giveback=1` + `ram=auto`.
> 3. **Cocok untuk Tablet 12.4" `3048x2032`:** Touch, rotasi, dan UI iPadOS/iOS langsung terpakai optimal.
> 4. **Zero Mac Dependency:** Seluruh pipeline (fetch IPSW, dekripsi AEA, build XNU 12377, prelink `kernel.kc`, build `NativeAdrenoMetal.bundle`) berjalan di Linux.

### Phase 1A — Porting `runtime/xnuhost` ke Debian Linux ARM64 (`aarch64-unknown-linux-gnu`)

1. **Audit Target & Kompilasi `runtime/`:**
   - Inspeksi `upstream/OneiOS/runtime/Cargo.toml` dan `upstream/OneiOS/runtime/build.sh`.
   - Salin/patch workspace ke `track1-oneios-linux/` (atau buat branch git lokal di `upstream/OneiOS` dan ekspor patch ke `track1-oneios-linux/patches/`).
   - Hilangkan asumsi Android-only saat `#[cfg(target_os = "linux")]` (non-Android):
     - Path `/data/local/tmp/oneios` → jadikan configurable via `--state-dir` / `XDG_STATE_HOME` (`/home/fauzan/apps/xnu-userspaces/work/oneios`).
     - Properti Android `__system_property_get` (`ro.product.model`, dll.) → gunakan fallback Linux (`/proc/device-tree/compatible`, `/proc/device-tree/model`, `/sys/devices/soc0/machine`) yang sebenarnya *sudah sebagian ada* di `runtime/bridges/hw/host_device.rs`.
     - Panggilan bionic-specific libc (jika ada, misal `android_set_abort_message`, `__android_log_write`, `prctl` constants) → bungkus di balik `#[cfg(target_os = "android")]` vs `#[cfg(all(target_os = "linux", not(target_os = "android")))]`.
   - Kompilasi `oneios-tool` dan `xnuhost` untuk target native `aarch64-unknown-linux-gnu`:
     ```bash
     cargo build --release --target aarch64-unknown-linux-gnu --manifest-path runtime/Cargo.toml -p oneios-xnuhost
     ```

2. **Verifikasi Kritis `VA_BITS=48` vs `VA_BITS=39` & PAC-Fork Factory:**
   - Di `upstream/OneiOS/docs/architecture.md`, kernel `XNU_HOSTED` menaruh base kernel di `0x2000000000` (karena S24 Android GKI memiliki user VA limit `2^39 = 0x80_0000_0000`).
   - Host Xiaomi Pad 6S Pro ini memiliki `CONFIG_ARM64_VA_BITS=48` (`0x0001_0000_0000_0000`), yang merupakan **superset** dari `2^39`! Artinya `0x2000000000` tetap valid dan berada di dalam user VA space, **tetapi** periksa `xnuhost --selftest` dan `xnuloader` agar tidak gagal pada assertion `va_bits == 39` (harus `va_bits >= 39`) dan pastikan `mmap` stack/heap guest/task tidak melampaui rentang yang diharapkan `XNU_HOSTED`.
   - Verifikasi apakah Linux `7.3.4` mewariskan kunci PAC (`APIA/APIB/APDA/APDB/APGA`) secara identik dari proses factory ke child `fork()` (syarat wajib agar pointer ter-sign di `dyld_shared_cache` antar task iOS tetap valid).

3. **Verification Gate 1A:**
   - [ ] Binary `xnuhost` terkompilasi bersih untuk `aarch64-unknown-linux-gnu`.
   - [ ] `./xnuhost --selftest` **LULUS 100%** di Xiaomi Pad 6S Pro (page size 4K, address bits ≥ 39, PAC keys across `fork`, `memfd`, `seccomp` trap roundtrip, `/dev/udmabuf`).

---

### Phase 1B — Backend `hw-backend=linux-desktop` di `onebridges` & `xnuhost`

Tambahkan varian backend baru `HwBackend::LinuxDesktop` di `runtime/bridges/hw/hw_backend.rs` (di samping `Samsung` dan `Treble`), sehingga tidak merusak kode Android:

1. **Display Bridge → `xnu-wayland-display`:**
   - Hubungkan `xnuhost` (`display=shm` atau `display=dmabuf` via `session/display.sock`) langsung ke `crates/xnu-wayland-display --proto oneios`.
   - Jangan jalankan `oneios-display` (Android `app_process` / `SurfaceFlinger`).
   - Mode awal bring-up: `2D scanout` (`wl_shm` / `memfd`) pada resolusi `1524x1016@60` (`display-scale=2`) untuk memastikan boot cepat dan stabil. Setelah stabil, naikkan ke `3048x2032@120` atau `2048x1365@120` via `dmabuf`.

2. **Input Bridge (Wayland → `virtio-input`):**
   - Tambahkan sumber input socket di `runtime/xnuhost/src/input.rs` yang menerima event touch/pointer/keyboard/stylus dari `xnu-wayland-display`, sehingga tidak perlu akses root ke `/dev/input/event*`.

3. **GPU Bridge (`gpu3d_msm.rs` — Direct Mainline `drm/msm` Native Context):**
   - **Wawasan Kunci:** Di Android (`OneiOS`), guest `NativeAdrenoMetal.bundle` menggunakan **Mesa Turnip**, yang berbicara protokol **DRM `msm` native context** lewat `virtio-gpu 3D`. Di Android, `xnuhost` terpaksa menerjemahkan protokol `drm/msm` itu ke `/dev/kgsl-3d0` melalui `drm2kgsl`.
   - Di **Debian 13 mainline `sheng`**, kernel host **SUDAH MENGGUNAKAN `drm/msm` ASLI** di `/dev/dri/renderD128`!
   - Implementasikan `runtime/xnuhost/src/gpu3d_msm.rs` (mencontoh langsung struktur `runtime/xnuhost/src/gpu3d_amdgpu.rs` yang dibuat OneiOS untuk Galaxy A56 pada `/dev/dri/renderD128`):
     - Buka `/dev/dri/renderD128`, verifikasi driver name == `"msm"`.
     - Forward `DRM_IOCTL_MSM_GET_PARAM`, `GEM_NEW`, `GEM_INFO`, `SUBMITQUEUE_NEW`, `GEM_SUBMIT`, `WAIT_FENCE` langsung ke kernel DRM `msm` host.
     - Share halaman memori guest ke GPU melalui `/dev/udmabuf` → `DRM_IOCTL_PRIME_FD_TO_HANDLE` (zero-copy!).
     - Export buffer scanout hasil render (`DRM_IOCTL_PRIME_HANDLE_TO_FD`) sebagai DMA-BUF fd ke `xnu-wayland-display`!
   - *Fallback aman jika `gpu3d_msm.rs` butuh iterasi:* Mulai bring-up dengan `gpu=2d` (software/2D scanout) sampai SpringBoard tampil, baru aktifkan `gpu=msm` pada iterasi kedua!

4. **Audio, Network, Battery & Backlight Bridges:**
   - **Audio:** Implementasikan `runtime/bridges/audio/pipewire.rs` (menggunakan `libpipewire-0.3` / `pipewire-rs` atau `pw-cat`/SPA stream) menggantikan `AAudio` saat `hw-backend=linux-desktop`.
   - **Network:** Gunakan bridge TAP Linux (`/dev/net/tun`) yang sudah ada di `xnuhost` + script `nftables`/masquerade kecil ke interface uplink host (`wlan0`), atau user-space slirp/NAT agar tidak butuh konfigurasi rumit.
   - **Battery / Backlight / Thermal:** Baca langsung sysfs host yang sudah terverifikasi:
     - Battery: `/sys/class/power_supply/qcom-battmgr-bat` & `qcom-battmgr-usb`
     - Backlight: `/sys/class/backlight/ktz8866-backlight`
     - Thermal: `/sys/class/thermal/thermal_zone*`
   - **Nonaktifkan bersih bridge Android-only** (`camera` AIDL/HAL, `hwbinder` BT, `OneOS` `usb-repair`, `servicemanager`) secara graceful saat `hw-backend=linux-desktop` agar nol error fatal saat boot.

5. **Verification Gate 1B:**
   - [ ] `cargo test` untuk semua unit test `xnuhost` dan `onebridges` (termasuk test baru `hw_backend=linux-desktop` dan probe `gpu3d_msm` pada `/dev/dri/renderD128`) lulus.
   - [ ] Test standalone `gpu3d_msm` berhasil membuka `/dev/dri/renderD128`, membaca `MSM_PARAM_GPU_ID` (Adreno 740 / `a740`), dan melakukan alokasi + import `udmabuf` via PRIME tanpa `ENOMEM` atau `EINVAL`.

---

### Phase 1C — Host Profile `xiaomi-pad-6s-pro-sheng`, Build XNU & Image iPadOS/iOS 27

1. **Tambahkan Host Device Row (`xiaomi-pad-6s-pro`):**
   - Di `runtime/bridges/hw/host_device.rs` (dan mirror `tools/oneios-tool/crates/oneios-phone/src/host.rs`), tambahkan entry `xiaomi-pad-6s-pro`:
     - Match: `compatible` mengandung `"xiaomi,sheng"` atau `"qcom,sm8550"` + non-Android Linux.
     - Defaults: `hw-backend=linux-desktop`, `takeover=false`, `panel-fallback=1524x1016@120` (windowed) / `3048x2032@120` (fullscreen), `display-scale=2`, **`ram=3072M`** (atau `ram=auto` dengan `ram-host-floor=2560M`), **`ram-ondemand=1`**, **`ram-giveback=1`** (sangat penting di RAM 8 GB agar host Debian + Denial tetap punya ruang napas ~2.5–3 GB + 14.6 GB swap!).
     - `vcpus=4` (atau `6` dengan CPU affinity ke core `3,4,5,6` atau `2,3,4,5,6,7`).

2. **Pemilihan Target Image (iOS vs iPadOS):**
   - **Langkah 1 (Minimum Viable Boot — Risiko Paling Rendah):** Gunakan profil IPSW yang **sudah teruji & di-pin oleh `OneiOS`** terlebih dahulu (misal `24B156` / iOS 27.2.1 `iPhone18,2` seperti di `upstream/OneiOS/profiles/`) dengan resolusi/scale tablet. Ini memisahkan debugging *Linux host porting* dari debugging *perbedaan kext/daemon iPadOS*.
   - **Langkah 2 (Upgrade ke iPadOS 27 Native):** Setelah Step 1 sukses boot ke SpringBoard di Debian Wayland, buat profil baru `profiles/ipad-27.2.1.toml` (misal target `iPad16,x` / `iPad17,x` ARM64e) dengan memetakan tabel prelink kext & MobileGestalt (`UIDeviceFamily=2` untuk UI iPadOS: Dock bawah, Stage Manager/Split View, orientasi landscape 3:2 `3048x2032`!).

3. **Build Pipeline (menggunakan `oneios-tool` di Debian ARM64):**
   - Cek terlebih dahulu apakah `oneios-tool` mendukung build native di `aarch64` Linux (beberapa skrip di `OneiOS` mengasumsikan `x86_64` Linux host untuk download toolchain clang/ld64 — **audit `scripts/setup/ios-toolchain.sh` dan `kernel/build-hosted.sh`!** Jika binary toolchain upstream hanya `x86_64`, kompilasi `cctools-port`/`ld64`/`tapi` secara native untuk `aarch64` dengan `clang 19` sistem yang sudah terpasang di Debian 13, atau bangun di PC x86_64 lalu copy hasilnya ke `work/`).
   - Jalankan tahapan build:
     1. `oneios-tool build fetch --profile 24B156` (download hanya member IPSW yang dibutuhkan dari Apple CDN ke `work/inputs/`).
     2. `oneios-tool build kernel --profile 24B156` (build `XNU 12377` dengan `kernel/patches/oneios-hosted/` + prelink `kernel.kc`).
     3. `oneios-tool build guest --profile 24B156` (build `NativeAdrenoMetal.bundle` + `libvulkan_freedreno.dylib` Turnip).
     4. `oneios-tool build image --profile 24B156` (rakit `os.img`, `systemos.img`, `app.img`, `Data` seed, `trustcache`, `manifest.json`).

### Phase 1D — Boot Bring-Up & Verifikasi Track 1

1. **Boot Tahap 1 (Headless / 2D Scanout):**
   - Jalankan `xnu-wayland-display --proto oneios --socket work/session/display.sock` di Denial Wayland.
   - Jalankan `xnuhost --image work/image/24B156 --config track1-oneios-linux/profiles/xnuhost.conf --set gpu=2d --set ram=3072M --set ram-ondemand=1 -v`.
   - Pantau log `xnuhost.log`:
     - Kernel `arm_init` → APFS mount → `cs_native4k_prepare` → `launchd` → `backboardd` → `SpringBoard`.
     - Pastikan konsumsi memori host (`free -h`) tidak memicu OOM killer Debian.
2. **Boot Tahap 2 (Hardware GPU Acceleration via `gpu3d_msm`):**
   - Ubah `--set gpu=msm`, verifikasi di log bahwa `backboardd` dan `SpringBoard` memuat `NativeAdrenoMetal` + `libvulkan_freedreno.dylib` (`0` GPU page faults, `0` fence timeouts).
   - Aktifkan PipeWire audio dan TAP network.
3. **Verification Gate 1D (Kriteria Selesai Track 1):**
   - [ ] Lock Screen & Home Screen (SpringBoard) tampil di dalam jendela Denial Wayland (tidak crash, 0 kernel panic host).
   - [ ] Input sentuh (multitouch swipe unlock) dan keyboard bekerja tanpa meng-grab evdev host.
   - [ ] Total RAM host tetap stabil (tidak OOM) selama 10 menit operasi ringan (buka Settings, Safari/Notes).
   - [ ] Keluar (`SIGTERM` / tutup jendela Wayland) membersihkan semua proses child iOS dan memori kembali 100% ke Debian.

---

## 7. Track 2 (Alternative / Performance Track): macOS 27 Userspace di RAM 8 GB via `xnulinux` + `xnuDroid` Mode 4

> **Kapan mengeksekusi Track 2?**
> Jika tujuan spesifik adalah menjalankan **macOS 27 desktop/CLI** (`Finder`, `Terminal`, `Safari`, toolchain macOS) dengan performa native EL1 tanpa `seccomp`, dan mengatasi kegagalan **syarat RAM 16 GB** dari `AFK-surf/xnulinux`.
>
> **PERINGATAN KERAS:** Track 2 memuat kernel module tidak bertanda tangan (`fki.ko`, `xnu.ko`) ke kernel Linux `7.3.4-sm8550` dan memanipulasi page table/kprobe. Bug pada LKM dapat menyebabkan **kernel panic / reboot paksa**. Selalu `sync` file sebelum `insmod`, simpan log kernel via `pstore`/serial/SSH, dan uji bertahap mulai dari `mode=1` → `mode=4` (ramdisk kecil) → full disk!

### Phase 2A — Porting `xnuDroid` Mode 4 (16K-Chunked RAM) ke `AFK-surf/xnulinux` (Linux 7.3.4)

Mengapa tidak langsung memakai `Dere3046/xnuDroid` mentah-mentah?
- `xnuDroid` bergantung pada `KMSDK` (khusus GKI Android) dan belum membawa stack `kexts/XnuDrm` + `gpu/xnu-drm/xnudrmd_virgl.c` terbaru dari `AFK-surf/xnulinux`.
- Sebaliknya, `AFK-surf/xnulinux` **sudah kompatibel dengan Linux 7.x** (`scoped_ksimd` di `fki_arm64.c`) dan punya stack GPU + kexts lengkap, hanya kurang **`mode=4` 16K-chunked RAM**!

**Langkah Porting Presisi:**
1. **Tambahkan `fki_chunk_alloc_16k` & `fki_chunk_free_16k` ke `xnulinux/fki-ko/`:**
   - Tambahkan `struct fki_chunk { fki_u64 pa; void *va; void *handle; unsigned int kind; };` dan deklarasi `fki_chunk_alloc_16k` / `fki_chunk_free_16k` / `fki_valloc` / `fki_vfree` ke `fki-ko/fki.h`.
   - Port implementasi `fki_chunk_alloc_16k` & `fki_chunk_free_16k` dari `upstream/xnuDroid/src/core/fki_mem.c` (baris 607–820) ke `fki-ko/fki_arm64.c`:
     - Resolusi simbol opsional via `fki_resolve()` (kprobe `kallsyms_lookup_name`): `alloc_contig_range`, `free_contig_range`, `get_pfnblock_flags_mask`, `cma_alloc`, `cma_release`, `dma_contiguous_default_area`.
     - Pastikan 5-tier fallback alokasi order-2 (16 KB) bekerja: `GFP_HIGHUSER_MOVABLE` buddy → CMA → reclaim (`__GFP_RETRY_MAYFAIL`) → `alloc_contig_range` → `GFP_KERNEL`.
   - **Kompatibilitas Linux 7.3.4:** Verifikasi signature `cma_alloc`, `alloc_contig_range`, `kernel_neon_begin` (sudah di-guard `#ifdef scoped_ksimd`), dan `__do_kernel_fault` terhadap `/usr/src/linux-headers-7.3.4-sm8550-ga4af4a31d50b-dirty`.
2. **Port `mode=4` ke `xnulinux/xnu-ko/`:**
   - Port logika `mode == 4` dari `upstream/xnuDroid/noGPL/src/xnu_main.c` dan `xnu_boot.c` (baris 25–60, 436–484, 640–778):
     - Mengalokasikan `n_chunks` via `fki_chunk_alloc_16k` (dengan `phys_base = XNU_FAKE_PHYS = 0x800000000ULL`).
     - Membangun tabel L3 bootstrap (bukan blok L2 2 MiB) untuk memetakan chunk 16 KB non-contiguous ke jendela VA boot XNU.
     - Membangun tabel translasi `g2h` (flat `u32` array) dan `h2g` (open-addressing hash table dengan konstanta Knuth `11400714819323198485ULL`), lalu menyuntikkannya ke simbol `_linux64_phys_map` di XNU sebelum masuk `arm_init`.
     - Port juga `pick_boot_window` (`auto_slide=1`) untuk mencari slot L1 kosong secara otomatis.
3. **Terapkan Patch XNU `0002-linux64-add-16k-chunked-ram.patch`:**
   - Terapkan `upstream/xnuDroid/patches/0002-linux64-add-16k-chunked-ram.patch` (dan `0001-linux64-add-s1pie-pte-bit.patch` jika belum ada di `xnulinux/xnu-patches/`) ke tree XNU 12377 (`EXTERNAL_HEADERS/linux64/`, `osfmk/arm/arm_init.c`, `osfmk/arm/pmap/pmap.{c,h}`, `osfmk/arm64/arm_vm_init.c`, `osfmk/arm64/machine_routines.c`, `machine_routines_asm.s`).
   - Patch ini mencegat `pa_to_tte`, `tte_to_pa`, `pa_to_pte`, `pte_to_pa`, `pmap_switch_user_ttb`, `mmu_kvtop`, dan `mmu_uvtop` agar menerjemahkan GPA↔HPA secara transparan, serta mematikan block mapping L2 (`ARM64_GRANULE_ALLOW_BLOCK`) saat `n_chunks > 0`.
   - Rebuild `xnu.macho` dan prelink ulang `/lib/firmware/xnu/kc.bin` (menggunakan `scripts/vm-xnu-rebuild.sh` atau `scripts/apple-kc/link.sh`).

4. **Verification Gate 2A:**
   - [ ] `make -C /lib/modules/$(uname -r)/build M=$PWD/fki-ko modules` dan `xnu-ko` kompilasi **0 error, 0 missing symbol**.
   - [ ] `sudo insmod fki-ko/fki.ko` (TANPA `carve_base`/`carve_mb`) sukses dimuat.
   - [ ] Test smoke `mode=1` (`insmod xnu.ko mode=1`) berhasil memanggil `_strlen`/`_crc32` di dalam XNU.
   - [ ] Test smoke `mode=4 ram_mb=1024` (dengan PureDarwin / ramdisk minimal) berhasil menampilkan log `[fki] 16K chunks ...` dan masuk ke `arm_init` tanpa panic, lalu `stop_run=1` & `rmmod xnu` membebaskan seluruh RAM kembali ke Linux!

---

### Phase 2B — Optimasi Anggaran RAM 8 GB untuk macOS 27 (Target: Guest ≤ 3.5 GB)

Alokasi anggaran memori pada host **7.3 GiB RAM + 14.6 GiB Swap**:

| Komponen | Alokasi Target | Teknik Optimasi |
|---|---|---|
| **XNU + macOS 27 Guest (`mode=4`)** | **3.0 – 3.5 GiB** (`ram_mb=3072` atau `3584`) | 1. Gunakan `mode=4` (16K chunks) sehingga tidak perlu `cma=3840M` atau `mem=` carve-out.<br>2. Set bootargs: `vm_compression_limit=393216 kern.memorystatus_highwater_enabled=0 amfi_get_out_of_my_way=1 lp-sip0=2050 droidvm-timebase-hz=24000000`.<br>3. **Disable LaunchDaemons/LaunchAgents berat** pada APFS Data volume (Spotlight `com.apple.metadata.mds*`, Siri `com.apple.siri*`, `photoanalysisd`, `mediaanalysisd`, `bird`/iCloud, `biomesyncd`, `duetexpertd`, `triald`, `intelligencetasksd`). Pemangkasan ini menurunkan konsumsi RAM idle macOS 27 dari ~5.2 GB menjadi **~2.0–2.6 GB**! |
| **Debian 13 Host + Denial Wayland** | **~1.5 – 2.0 GiB** aktif (sisanya bisa swap ke zram 14.6 GB) | Tutup browser/aplikasi berat Debian sebelum boot macOS; aktifkan `vm.swappiness=100` (optimal untuk ZRAM) agar halaman idle Debian bergeser ke ZRAM saat `fki_chunk_alloc_16k` mengalokasikan 3.5 GB untuk XNU. |
| **GPU Bridge (`xnudrmd` + `virglrenderer`)** | **≤ 0.8 – 1.2 GiB** | **KRITIS:** Lihat Phase 2C di bawah (wajib mode `thread`, bukan `process`!). |
| **CPU Pinning (`cpu_list`)** | XNU: **4 CPUs** (`3,4,5,6` — A710×2 + A715×2)<br>Host: `0,1,2` (A510×3) + `7` (X3) | Mengisolasi IRQ storage UFS (`1d84000.ufshc`), GPU Adreno, dan Denial Wayland di `cpu0,1,2,7`, sementara 4 core P seragam (`capacity=657`) melayani XNU tanpa deadlock IRQ. |

**Catatan tentang Disk Image macOS 27:**
- `AFK-surf/xnulinux` mengharuskan disk APFS macOS 27 unencrypted (biasanya dibuat lewat `scripts/mk-macvm-disk.sh` di Mac).
- **Jika user belum memiliki disk macOS 27 di host ini:**
  1. Uji dulu end-to-end dengan **PureDarwin disk** (`scripts/mk-puredarwin-disk.sh` — bisa dibuat 100% di Linux, < 2 GB!) untuk memverifikasi `mode=4` + `XnuDisk` + `XnuEthernet` + `XnuDisplay`.
  2. Setelah PureDarwin lulus, pasang disk macOS 27 milik user di `work/mac.img` (taruh di storage eksternal jika `/dev/root` masih 13 GB) dan terapkan skrip trimming daemon.

---

### Phase 2C — GPU Bridge Rendah-RAM di Adreno 740 (`xnudrmd_virgl` + Mesa Turnip)

Berdasarkan temuan `upstream/xnulinux/tools/dgx-spark/README.md`:
- `xnudrmd_virgl` dengan `-Drender-server-worker=process` memakan **4.7 GB PSS** pada desktop macOS (24 konteks × ~190 MB) — **ini akan langsung OOM di host RAM 8 GB!**
- **Solusi khusus Xiaomi Pad 6S Pro (Adreno 740 / Turnip):**
  1. Build `virglrenderer` dari revisi pinned `upstream/xnulinux/gpu/build-virglrenderer.sh` dengan patch `gpu/venus/virglrenderer-patches`, tetapi ubah opsi meson menjadi:
     ```bash
     -Dvenus=true -Drender-server=true -Drender-server-worker=thread
     ```
     (Satu proses multi-thread berbagi library Mesa Turnip sehingga menghemat ratusan MB–GB RSS/PSS!).
  2. Terapkan patch Venus `0007` (1 queue/family) dan `0008` (nonaktifkan `VK_EXT_host_image_copy` agar WindowServer tidak jatuh ke 9 FPS).
  3. **Perhatian Penting `vm16k=0`:** Ketika `xnudrmd` memakai backend `virglrenderer`, shared memory berupa halaman 4 KB non-contiguous. `XnuDrm` hanya bisa memetakannya ke task macOS jika XNU berjalan dengan **`vm16k=0`** (sudah otomatis diset oleh `xnulinux-boot.sh` baris 196–198).
  4. **Jalur Fallback:** Selalu verifikasi boot pertama dengan `GPU=off` (CPU lavapipe) atau `GPU=remote` (`xm2v-relay` ke PC lain jika tersedia) sebelum mengaktifkan `GPU=auto` (`xnudrmd_virgl`).

---

### Phase 2D — Integrasi Desktop Wayland untuk Track 2

- Upgrade `xnu.ko` framebuffer & input path agar terhubung dengan `crates/xnu-wayland-display --proto xnulinux`:
  - Ganti polling file `fb_dump` berbasis timer 1000 ms menjadi shared buffer mmap + notifikasi via `/dev/xnu-chan1` (atau `fb_dump_ms=16` sebagai langkah transisi awal sebelum membuat character device mmap `/dev/xnu-fb`).
  - Kirim input keyboard/mouse/touch dari jendela Denial Wayland ke `INPUT_IN` (`XnuInput`).
  - Tambahkan daemon kecil di Linux & macOS lewat `/dev/xnu-chan1` untuk **clipboard sync** dan **PipeWire audio forwarding** (mengikuti arsitektur IPC `droidloom`).

### Verification Gate 2D (Kriteria Selesai Track 2)
- [ ] PureDarwin (tahap 1) dan macOS 27 (tahap 2) boot dengan `mode=4 ram_mb=3584 cpus=4` **tanpa `carve_base`** dan **tanpa OOM** pada host 8 GB.
- [ ] `WindowServer`, `Dock`, `Finder`, dan `Terminal` berjalan di jendela Denial Wayland.
- [ ] `xnulinux-boot.sh stop` melakukan `sync`, menghentikan XNU secara bersih, mengembalikan IRQ affinity & cpuidle state Linux, dan `free -h` menunjukkan RAM 3.5 GB kembali bebas.

---

## 8. Risiko Utama & Strategi Mitigasi (Checklist untuk Eksekutor)

| # | Risiko | Gejala | Mitigasi Spesifik Host `sheng` |
|---|---|---|---|
| **1** | **Disk Penuh (`13 GiB` free)** | `No space left on device` saat compile LLVM/XNU atau ekstrak IPSW | **WAJIB cek di Phase 0.** Arahkan `work/` (dan `CARGO_TARGET_DIR`) ke USB-C SSD atau bersihkan ruang kosong ≥ 25 GB (Track 1) / ≥ 50 GB (Track 2) sebelum mulai. |
| **2** | **OOM / CMA Fragmentation pada 8 GB RAM** | `contiguous allocation failed`, host freeze, atau OOM killer membunuh compositor | Track 1: wajib `ram=3072M ram-ondemand=1 ram-giveback=1`. Track 2: wajib `mode=4` (16K chunks dari `xnuDroid`), trim macOS LaunchDaemons, `virglrenderer` mode `thread`, dan hapus `cma=3840M` dari cmdline setelah `mode=4` stabil. |
| **3** | **Tidak Ada `/dev/kgsl-3d0` (Mainline `drm/msm`)** | `OneiOS` `drm2kgsl` gagal membuka `/dev/kgsl-3d0` | Jangan paksa `drm2kgsl`. Mulai bring-up Track 1 dengan `gpu=2d`, lalu bangun `gpu3d_msm.rs` langsung terhadap `/dev/dri/renderD128` (`msm`) + `/dev/udmabuf`. |
| **4** | **Kernel 7.3.4 API Drift (Track 2)** | Error kompilasi `fki.ko` atau kernel panic saat `insmod` | Gunakan basis `AFK-surf/xnulinux` `fki-ko` (sudah support Linux 7.x `scoped_ksimd`), bukan `xnuDroid` KMSDK. Periksa `/proc/kallsyms` (sebagai root) untuk semua simbol non-exported (`set_memory_x`, `__do_kernel_fault`, `cma_alloc`, `alloc_contig_range`) sebelum `insmod`. |
| **5** | **Perbedaan Timer Frequency (`cntfrq_el0`)** | Timeout/hang pada driver Apple atau jam berjalan terlalu cepat/lambat | SM8550 memakai timer 19.2 MHz (Apple mengasumsikan 24 MHz). Pastikan bootarg `droidvm-timebase-hz=24000000` (Track 2) atau skalasi timer `xnuhost` (Track 1) aktif. |
| **6** | **Toolchain Build XNU Asumsi `x86_64`** | Binary `ld64`/`clang` dari skrip upstream gagal dieksekusi (`Exec format error`) di `aarch64` | Periksa arsitektur binary di `scripts/setup/ios-toolchain.sh` dan `scripts/vm-xnu-build.sh`. Gunakan `clang 19` & `lld` native Debian `arm64`, dan bangun `cctools-port`/`ld64` dari source jika binary prebuilt hanya `x86_64`. |
| **7** | **Ketidakcocokan `VA_BITS=48` di `OneiOS`** | `xnuhost --selftest` atau `xnuloader` gagal saat memetakan `0x2000000000` | Longgarkan cek `va_bits` dari `== 39` menjadi `>= 39` dan pastikan `mmap` guest RAM/task berada di bawah batas VA yang diharapkan `XNU_HOSTED`. |

---

## 9. Urutan Eksekusi Ringkas untuk Model Berikutnya

Jika model eksekutor diminta menjalankan rencana ini dari awal hingga boot pertama, ikuti urutan ketat berikut dan **berhenti di setiap Gate jika gagal**:

1. **Jalankan Phase 0:** Pastikan ruang disk `work/` mencukupi (konfirmasi ke user jika < 25 GB), instal dependensi Debian 13, verifikasi Turnip Adreno 740 (`vulkaninfo`), clone 4 repo ke `upstream/`.
2. **Tanyakan / Konfirmasi Pilihan Track (jika user belum memilih):**
   - Default yang direkomendasikan: **Track 1 (iPadOS/iOS 27 via `OneiOS` userspace + Wayland + `drm/msm`)** — paling aman & paling pas untuk 8 GB RAM + layar sentuh tablet.
   - Jika user spesifik meminta **macOS 27** → jalankan **Track 2 (`xnulinux` + `xnuDroid` `mode=4`)** setelah Shared Wayland Presenter.
3. **Bangun `crates/xnu-wayland-display`** dan verifikasi jendela Wayland + DMA-BUF + input di Denial compositor.
4. **Eksekusi Track 1 (Phase 1A → 1B → 1C → 1D):**
   - Port `xnuhost` ke `aarch64-unknown-linux-gnu` → lolos `--selftest`.
   - Sambungkan `hw-backend=linux-desktop` dengan `gpu=2d` + `xnu-wayland-display` + PipeWire + TAP → boot `24B156` ke SpringBoard.
   - Aktifkan akselerasi GPU `gpu3d_msm.rs` pada `/dev/dri/renderD128` → verifikasi akselerasi Metal/Turnip.
   - (Opsional lanjutan) Tambahkan profil iPadOS 27 native untuk layout tablet 3:2.
5. **Eksekusi Track 2 (Phase 2A → 2B → 2C → 2D) — jika dibutuhkan macOS 27:**
   - Port `mode=4` 16K-chunked RAM dari `xnuDroid` ke `xnulinux` → uji `mode=1` → uji `mode=4` PureDarwin.
   - Siapkan disk macOS 27 + trimming LaunchDaemons → boot `ram_mb=3584 cpus=4` → aktifkan `xnudrmd_virgl` (`-Drender-server-worker=thread`) + `xnu-wayland-display`.
