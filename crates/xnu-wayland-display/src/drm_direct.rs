// SPDX-License-Identifier: MIT
//! Direct DRM/KMS zero-copy DMA-BUF presenter + Linux evdev input forwarder.
//! Bypasses Cage/Wayland/EGL completely: imports WindowServer DMA-BUF fds via
//! DRM_IOCTL_PRIME_FD_TO_HANDLE + DRM_IOCTL_MODE_ADDFB2 and presents directly
//! onto the hardware DPU plane via DRM_IOCTL_MODE_SETPLANE (hardware scaling).

use crate::input_proto::{InputEvent, InputKind};
use crate::wayland_app::{FrameSource, InputSink};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

// ---- Linux ioctl encoding (aarch64 / x86_64 generic) ----
const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;
const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;
const IOC_NONE: u32 = 0;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> libc::Ioctl {
    (((dir) << IOC_DIRSHIFT)
        | ((ty as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
        | ((size as u32) << IOC_SIZESHIFT)) as libc::Ioctl
}
const fn io(ty: u8, nr: u8) -> libc::Ioctl {
    ioc(IOC_NONE, ty, nr, 0)
}
const fn ior<T>(ty: u8, nr: u8) -> libc::Ioctl {
    ioc(IOC_READ, ty, nr, std::mem::size_of::<T>())
}
const fn iow<T>(ty: u8, nr: u8) -> libc::Ioctl {
    ioc(IOC_WRITE, ty, nr, std::mem::size_of::<T>())
}
const fn iowr<T>(ty: u8, nr: u8) -> libc::Ioctl {
    ioc(IOC_READ | IOC_WRITE, ty, nr, std::mem::size_of::<T>())
}

const DRM_IOCTL_BASE: u8 = b'd';
const DRM_CLIENT_CAP_UNIVERSAL_PLANES: u64 = 2;
const DRM_FORMAT_XRGB8888: u32 = 0x3432_5258; // 'XR24'
const DRM_MODE_TYPE_PREFERRED: u32 = 1 << 3;

#[repr(C)]
#[derive(Default)]
struct DrmSetClientCap {
    capability: u64,
    value: u64,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCardRes {
    fb_id_ptr: u64,
    crtc_id_ptr: u64,
    connector_id_ptr: u64,
    encoder_id_ptr: u64,
    count_fbs: u32,
    count_crtcs: u32,
    count_connectors: u32,
    count_encoders: u32,
    min_width: u32,
    max_width: u32,
    min_height: u32,
    max_height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DrmModeModeInfo {
    clock: u32,
    hdisplay: u16,
    hsync_start: u16,
    hsync_end: u16,
    htotal: u16,
    hskew: u16,
    vdisplay: u16,
    vsync_start: u16,
    vsync_end: u16,
    vtotal: u16,
    vscan: u16,
    vrefresh: u32,
    flags: u32,
    type_: u32,
    name: [u8; 32],
}

#[repr(C)]
#[derive(Default)]
struct DrmModeGetConnector {
    encoders_ptr: u64,
    modes_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    count_modes: u32,
    count_props: u32,
    count_encoders: u32,
    encoder_id: u32,
    connector_id: u32,
    connector_type: u32,
    connector_type_id: u32,
    connection: u32,
    mm_width: u32,
    mm_height: u32,
    subpixel: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeGetEncoder {
    encoder_id: u32,
    encoder_type: u32,
    crtc_id: u32,
    possible_crtcs: u32,
    possible_clones: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCrtc {
    set_connectors_ptr: u64,
    count_connectors: u32,
    crtc_id: u32,
    fb_id: u32,
    x: u32,
    y: u32,
    gamma_size: u32,
    mode_valid: u32,
    mode: DrmModeModeInfo,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeGetPlaneRes {
    plane_id_ptr: u64,
    count_planes: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeGetPlane {
    plane_id: u32,
    crtc_id: u32,
    fb_id: u32,
    possible_crtcs: u32,
    gamma_size: u32,
    count_format_types: u32,
    format_type_ptr: u64,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeSetPlane {
    plane_id: u32,
    crtc_id: u32,
    fb_id: u32,
    flags: u32,
    crtc_x: i32,
    crtc_y: i32,
    crtc_w: u32,
    crtc_h: u32,
    src_x: u32,
    src_y: u32,
    src_h: u32,
    src_w: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmPrimeHandle {
    handle: u32,
    flags: u32,
    fd: i32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeFbCmd2 {
    fb_id: u32,
    width: u32,
    height: u32,
    pixel_format: u32,
    flags: u32,
    handles: [u32; 4],
    pitches: [u32; 4],
    offsets: [u32; 4],
    modifier: [u64; 4],
}

#[repr(C)]
#[derive(Default)]
struct DrmGemClose {
    handle: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeDestroyDumb {
    handle: u32,
}

unsafe fn drm_ioctl<T>(fd: RawFd, req: libc::Ioctl, arg: &mut T) -> Result<(), std::io::Error> {
    loop {
        let r = libc::ioctl(fd, req, arg as *mut T);
        if r == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(err);
    }
}

struct CachedFb {
    gem_handle: u32,
    fb_id: u32,
    width: u32,
    height: u32,
    stride: u32,
    offset: u32,
}

fn destroy_fb(drm_fd: RawFd, fb: CachedFb) {
    unsafe {
        let mut id = fb.fb_id;
        let _ = drm_ioctl(drm_fd, iowr::<u32>(DRM_IOCTL_BASE, 0xAF), &mut id); // DRM_IOCTL_MODE_RMFB
        let mut cl = DrmGemClose {
            handle: fb.gem_handle,
            pad: 0,
        };
        let _ = drm_ioctl(drm_fd, iow::<DrmGemClose>(DRM_IOCTL_BASE, 0x09), &mut cl); // DRM_IOCTL_GEM_CLOSE
    }
}

// ---- Linux evdev direct input forwarder ----
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;

const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_TOUCH: u16 = 0x14a;
const BTN_TOOL_FINGER: u16 = 0x145;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxInputEvent {
    tv_sec: i64,
    tv_usec: i64,
    type_: u16,
    code: u16,
    value: i32,
}

fn bit_is_set(bits: &[u8], bit: usize) -> bool {
    let idx = bit / 8;
    idx < bits.len() && (bits[idx] & (1u8 << (bit % 8))) != 0
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EvKind {
    Touchscreen,
    Pointer,
    Keyboard,
}

struct EvDev {
    file: File,
    kind: EvKind,
    abs_min_x: i32,
    abs_max_x: i32,
    abs_min_y: i32,
    abs_max_y: i32,
    slot: i32,
    mt_id: [i32; 10],
    mt_x: [i32; 10],
    mt_y: [i32; 10],
    mt_dirty: [bool; 10],
    mt_down_sent: [bool; 10],
    mt_up_pending: [bool; 10],
}

fn open_evdev_devices() -> Vec<EvDev> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return out;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.starts_with("event"))
                .unwrap_or(false)
        })
        .collect();
    paths.sort();

    for path in paths {
        let Ok(file) = OpenOptions::new().read(true).open(&path) else {
            continue;
        };
        let fd = file.as_raw_fd();
        unsafe {
            let fl = libc::fcntl(fd, libc::F_GETFL);
            libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
        }
        let mut ev_bits = [0u8; 4];
        let mut key_bits = [0u8; 96];
        let mut rel_bits = [0u8; 4];
        let mut abs_bits = [0u8; 8];
        unsafe {
            let _ = libc::ioctl(fd, ioc(IOC_READ, b'E', 0x20, ev_bits.len()), ev_bits.as_mut_ptr());
            if bit_is_set(&ev_bits, EV_KEY as usize) {
                let _ = libc::ioctl(fd, ioc(IOC_READ, b'E', 0x21, key_bits.len()), key_bits.as_mut_ptr());
            }
            if bit_is_set(&ev_bits, EV_REL as usize) {
                let _ = libc::ioctl(fd, ioc(IOC_READ, b'E', 0x22, rel_bits.len()), rel_bits.as_mut_ptr());
            }
            if bit_is_set(&ev_bits, EV_ABS as usize) {
                let _ = libc::ioctl(fd, ioc(IOC_READ, b'E', 0x23, abs_bits.len()), abs_bits.as_mut_ptr());
            }
        }

        let has_mt = bit_is_set(&abs_bits, ABS_MT_POSITION_X as usize)
            && bit_is_set(&abs_bits, ABS_MT_POSITION_Y as usize);
        let is_touchpad = bit_is_set(&key_bits, BTN_TOOL_FINGER as usize)
            && bit_is_set(&key_bits, BTN_LEFT as usize);
        let has_rel = bit_is_set(&rel_bits, REL_X as usize) && bit_is_set(&rel_bits, REL_Y as usize);
        let has_kbd = bit_is_set(&key_bits, 30) && bit_is_set(&key_bits, 28); // KEY_A + KEY_ENTER

        let kind = if has_mt && !is_touchpad {
            EvKind::Touchscreen
        } else if has_rel || is_touchpad {
            EvKind::Pointer
        } else if has_kbd {
            EvKind::Keyboard
        } else {
            continue;
        };

        let mut abs_x = InputAbsInfo::default();
        let mut abs_y = InputAbsInfo::default();
        if kind == EvKind::Touchscreen {
            unsafe {
                let _ = libc::ioctl(fd, ior::<InputAbsInfo>(b'E', 0x40 + ABS_MT_POSITION_X as u8), &mut abs_x);
                let _ = libc::ioctl(fd, ior::<InputAbsInfo>(b'E', 0x40 + ABS_MT_POSITION_Y as u8), &mut abs_y);
            }
            if abs_x.maximum <= abs_x.minimum {
                abs_x.minimum = 0;
                abs_x.maximum = 3048;
            }
            if abs_y.maximum <= abs_y.minimum {
                abs_y.minimum = 0;
                abs_y.maximum = 2032;
            }
        }

        eprintln!(
            "xnu-wayland-display(direct-drm): evdev {} ({})",
            path.display(),
            match kind {
                EvKind::Touchscreen => "touchscreen",
                EvKind::Pointer => "pointer",
                EvKind::Keyboard => "keyboard",
            }
        );

        out.push(EvDev {
            file,
            kind,
            abs_min_x: abs_x.minimum,
            abs_max_x: abs_x.maximum,
            abs_min_y: abs_y.minimum,
            abs_max_y: abs_y.maximum,
            slot: 0,
            mt_id: [-1; 10],
            mt_x: [0; 10],
            mt_y: [0; 10],
            mt_dirty: [false; 10],
            mt_down_sent: [false; 10],
            mt_up_pending: [false; 10],
        });
    }
    out
}

fn spawn_evdev_thread(panel_w: u32, panel_h: u32, input_sink: InputSink, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut devs = open_evdev_devices();
        let mut px: f32 = (panel_w / 2) as f32;
        let mut py: f32 = (panel_h / 2) as f32;
        let ev_sz = std::mem::size_of::<LinuxInputEvent>();
        let mut buf = vec![0u8; ev_sz * 64];

        while !stop.load(Ordering::Relaxed) {
            let mut pfds: Vec<libc::pollfd> = devs
                .iter()
                .map(|d| libc::pollfd {
                    fd: d.file.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                })
                .collect();
            if pfds.is_empty() {
                std::thread::sleep(Duration::from_millis(500));
                devs = open_evdev_devices();
                continue;
            }
            let r = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, 50) };
            if r <= 0 {
                continue;
            }
            for (idx, pfd) in pfds.iter().enumerate() {
                if (pfd.revents & libc::POLLIN) == 0 {
                    continue;
                }
                let dev = &mut devs[idx];
                let n = unsafe {
                    libc::read(dev.file.as_raw_fd(), buf.as_mut_ptr() as *mut libc::c_void, buf.len())
                };
                if n < ev_sz as isize {
                    continue;
                }
                let count = (n as usize) / ev_sz;
                let mut sink = input_sink.lock().unwrap_or_else(|e| e.into_inner());
                for k in 0..count {
                    let ev: LinuxInputEvent =
                        unsafe { std::ptr::read_unaligned(buf.as_ptr().add(k * ev_sz) as *const LinuxInputEvent) };
                    match dev.kind {
                        EvKind::Keyboard => {
                            if ev.type_ == EV_KEY {
                                sink(InputEvent {
                                    kind: InputKind::Key,
                                    flags: 0,
                                    id: ev.code as u32,
                                    x: 0,
                                    y: 0,
                                    value: ev.value,
                                    extra: 0,
                                });
                            }
                        }
                        EvKind::Pointer => {
                            if ev.type_ == EV_REL {
                                if ev.code == REL_X {
                                    px = (px + ev.value as f32).clamp(0.0, panel_w.saturating_sub(1) as f32);
                                    sink(InputEvent {
                                        kind: InputKind::PointerMove,
                                        flags: 0,
                                        id: 0,
                                        x: px as i32,
                                        y: py as i32,
                                        value: 0,
                                        extra: 0,
                                    });
                                } else if ev.code == REL_Y {
                                    py = (py + ev.value as f32).clamp(0.0, panel_h.saturating_sub(1) as f32);
                                    sink(InputEvent {
                                        kind: InputKind::PointerMove,
                                        flags: 0,
                                        id: 0,
                                        x: px as i32,
                                        y: py as i32,
                                        value: 0,
                                        extra: 0,
                                    });
                                } else if ev.code == REL_WHEEL {
                                    sink(InputEvent {
                                        kind: InputKind::PointerScroll,
                                        flags: 0,
                                        id: 0,
                                        x: px as i32,
                                        y: py as i32,
                                        value: -ev.value * 30,
                                        extra: 0,
                                    });
                                } else if ev.code == REL_HWHEEL {
                                    sink(InputEvent {
                                        kind: InputKind::PointerScroll,
                                        flags: 1,
                                        id: 0,
                                        x: px as i32,
                                        y: py as i32,
                                        value: ev.value * 30,
                                        extra: 0,
                                    });
                                }
                            } else if ev.type_ == EV_KEY
                                && matches!(ev.code, BTN_LEFT | BTN_RIGHT | BTN_MIDDLE)
                            {
                                sink(InputEvent {
                                    kind: InputKind::PointerButton,
                                    flags: 0,
                                    id: ev.code as u32,
                                    x: px as i32,
                                    y: py as i32,
                                    value: ev.value,
                                    extra: 0,
                                });
                            }
                        }
                        EvKind::Touchscreen => {
                            if ev.type_ == EV_ABS {
                                let s = dev.slot.clamp(0, 9) as usize;
                                match ev.code {
                                    ABS_MT_SLOT => dev.slot = ev.value.clamp(0, 9),
                                    ABS_MT_TRACKING_ID => {
                                        if ev.value < 0 {
                                            dev.mt_up_pending[s] = true;
                                            dev.mt_dirty[s] = true;
                                        } else {
                                            dev.mt_id[s] = ev.value;
                                            dev.mt_down_sent[s] = false;
                                            dev.mt_up_pending[s] = false;
                                            dev.mt_dirty[s] = true;
                                        }
                                    }
                                    ABS_MT_POSITION_X => {
                                        let span = (dev.abs_max_x - dev.abs_min_x).max(1) as i64;
                                        let nx = ((ev.value - dev.abs_min_x) as i64 * panel_w as i64) / span;
                                        dev.mt_x[s] = nx.clamp(0, panel_w as i64 - 1) as i32;
                                        dev.mt_dirty[s] = true;
                                    }
                                    ABS_MT_POSITION_Y => {
                                        let span = (dev.abs_max_y - dev.abs_min_y).max(1) as i64;
                                        let ny = ((ev.value - dev.abs_min_y) as i64 * panel_h as i64) / span;
                                        dev.mt_y[s] = ny.clamp(0, panel_h as i64 - 1) as i32;
                                        dev.mt_dirty[s] = true;
                                    }
                                    _ => {}
                                }
                            } else if ev.type_ == EV_SYN && ev.code == 0 {
                                for s in 0..10 {
                                    if !dev.mt_dirty[s] {
                                        continue;
                                    }
                                    dev.mt_dirty[s] = false;
                                    if dev.mt_up_pending[s] {
                                        dev.mt_up_pending[s] = false;
                                        if dev.mt_down_sent[s] {
                                            dev.mt_down_sent[s] = false;
                                            sink(InputEvent {
                                                kind: InputKind::TouchUp,
                                                flags: 0,
                                                id: s as u32,
                                                x: dev.mt_x[s],
                                                y: dev.mt_y[s],
                                                value: 0,
                                                extra: 0,
                                            });
                                        }
                                        dev.mt_id[s] = -1;
                                    } else if dev.mt_id[s] >= 0 {
                                        let kind = if !dev.mt_down_sent[s] {
                                            dev.mt_down_sent[s] = true;
                                            InputKind::TouchDown
                                        } else {
                                            InputKind::TouchMotion
                                        };
                                        sink(InputEvent {
                                            kind,
                                            flags: 0,
                                            id: s as u32,
                                            x: dev.mt_x[s],
                                            y: dev.mt_y[s],
                                            value: 1,
                                            extra: 0,
                                        });
                                    }
                                }
                            } else if ev.type_ == EV_KEY && ev.code == BTN_TOUCH {
                                // Handled via ABS_MT_TRACKING_ID
                            }
                        }
                    }
                }
            }
        }
    });
}

pub fn run_direct_drm(
    drm_card: &str,
    panel_w: u32,
    panel_h: u32,
    mut source: Box<dyn FrameSource>,
    input_sink: Option<InputSink>,
    max_seconds: Option<u64>,
) -> Result<(), String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(drm_card)
        .map_err(|e| format!("open {drm_card}: {e}"))?;
    let fd = file.as_raw_fd();

    unsafe {
        // Best-effort DRM master + universal planes
        let _ = libc::ioctl(fd, io(DRM_IOCTL_BASE, 0x1e)); // DRM_IOCTL_SET_MASTER
        let mut cap = DrmSetClientCap {
            capability: DRM_CLIENT_CAP_UNIVERSAL_PLANES,
            value: 1,
        };
        let _ = drm_ioctl(fd, iow::<DrmSetClientCap>(DRM_IOCTL_BASE, 0x0d), &mut cap);
    }

    // 1. Discover connectors, CRTCs, encoders
    let mut res = DrmModeCardRes::default();
    unsafe { drm_ioctl(fd, iowr::<DrmModeCardRes>(DRM_IOCTL_BASE, 0xA0), &mut res) }
        .map_err(|e| format!("GETRESOURCES(count): {e}"))?;
    let mut crtcs = vec![0u32; res.count_crtcs as usize];
    let mut conns = vec![0u32; res.count_connectors as usize];
    let mut encs = vec![0u32; res.count_encoders as usize];
    let mut fbs = vec![0u32; res.count_fbs as usize];
    res.crtc_id_ptr = crtcs.as_mut_ptr() as u64;
    res.connector_id_ptr = conns.as_mut_ptr() as u64;
    res.encoder_id_ptr = encs.as_mut_ptr() as u64;
    res.fb_id_ptr = fbs.as_mut_ptr() as u64;
    unsafe { drm_ioctl(fd, iowr::<DrmModeCardRes>(DRM_IOCTL_BASE, 0xA0), &mut res) }
        .map_err(|e| format!("GETRESOURCES: {e}"))?;

    let mut chosen_conn = 0u32;
    let mut chosen_mode = DrmModeModeInfo::default();
    let mut chosen_crtc = 0u32;
    let mut chosen_crtc_idx = 0u32;

    for &cid in &conns {
        let mut gc = DrmModeGetConnector {
            connector_id: cid,
            ..Default::default()
        };
        if unsafe { drm_ioctl(fd, iowr::<DrmModeGetConnector>(DRM_IOCTL_BASE, 0xA7), &mut gc) }.is_err() {
            continue;
        }
        if gc.connection != 1 || gc.count_modes == 0 {
            continue;
        }
        let mut modes = vec![DrmModeModeInfo::default(); gc.count_modes as usize];
        let mut c_encs = vec![0u32; gc.count_encoders as usize];
        let mut props = vec![0u32; gc.count_props as usize];
        let mut pvals = vec![0u64; gc.count_props as usize];
        gc.modes_ptr = modes.as_mut_ptr() as u64;
        gc.encoders_ptr = c_encs.as_mut_ptr() as u64;
        gc.props_ptr = props.as_mut_ptr() as u64;
        gc.prop_values_ptr = pvals.as_mut_ptr() as u64;
        if unsafe { drm_ioctl(fd, iowr::<DrmModeGetConnector>(DRM_IOCTL_BASE, 0xA7), &mut gc) }.is_err() {
            continue;
        }
        chosen_conn = cid;
        chosen_mode = modes
            .iter()
            .copied()
            .find(|m| (m.type_ & DRM_MODE_TYPE_PREFERRED) != 0)
            .unwrap_or(modes[0]);
        if gc.encoder_id != 0 {
            let mut ge = DrmModeGetEncoder {
                encoder_id: gc.encoder_id,
                ..Default::default()
            };
            if unsafe { drm_ioctl(fd, iowr::<DrmModeGetEncoder>(DRM_IOCTL_BASE, 0xA6), &mut ge) }.is_ok() {
                if ge.crtc_id != 0 {
                    chosen_crtc = ge.crtc_id;
                } else {
                    for (ci, &crtc) in crtcs.iter().enumerate() {
                        if (ge.possible_crtcs & (1u32 << ci)) != 0 {
                            chosen_crtc = crtc;
                            chosen_crtc_idx = ci as u32;
                            break;
                        }
                    }
                }
            }
        }
        if chosen_crtc == 0 && !crtcs.is_empty() {
            chosen_crtc = crtcs[0];
        }
        if let Some(ci) = crtcs.iter().position(|&c| c == chosen_crtc) {
            chosen_crtc_idx = ci as u32;
        }
        break;
    }

    if chosen_conn == 0 || chosen_crtc == 0 {
        return Err("no connected DRM connector/CRTC found".into());
    }

    // 2. Find primary plane for chosen CRTC
    let mut pres = DrmModeGetPlaneRes::default();
    unsafe { drm_ioctl(fd, iowr::<DrmModeGetPlaneRes>(DRM_IOCTL_BASE, 0xB5), &mut pres) }
        .map_err(|e| format!("GETPLANERESOURCES(count): {e}"))?;
    let mut plane_ids = vec![0u32; pres.count_planes as usize];
    pres.plane_id_ptr = plane_ids.as_mut_ptr() as u64;
    unsafe { drm_ioctl(fd, iowr::<DrmModeGetPlaneRes>(DRM_IOCTL_BASE, 0xB5), &mut pres) }
        .map_err(|e| format!("GETPLANERESOURCES: {e}"))?;

    let mut chosen_plane = 0u32;
    for &pid in &plane_ids {
        let mut gp = DrmModeGetPlane {
            plane_id: pid,
            ..Default::default()
        };
        if unsafe { drm_ioctl(fd, iowr::<DrmModeGetPlane>(DRM_IOCTL_BASE, 0xB6), &mut gp) }.is_err() {
            continue;
        }
        if gp.crtc_id == chosen_crtc {
            chosen_plane = pid;
            break;
        }
        if chosen_plane == 0 && (gp.possible_crtcs & (1u32 << chosen_crtc_idx)) != 0 {
            chosen_plane = pid;
        }
    }
    if chosen_plane == 0 {
        return Err("no usable DRM plane found for CRTC".into());
    }

    // 3. Create one-time black dumb FB so CRTC is active at native mode (3048x2032 @ 144Hz)
    let mut dumb = DrmModeCreateDumb {
        width: chosen_mode.hdisplay as u32,
        height: chosen_mode.vdisplay as u32,
        bpp: 32,
        ..Default::default()
    };
    unsafe { drm_ioctl(fd, iowr::<DrmModeCreateDumb>(DRM_IOCTL_BASE, 0xB2), &mut dumb) }
        .map_err(|e| format!("CREATE_DUMB: {e}"))?;
    let mut dumb_fb = DrmModeFbCmd2 {
        width: dumb.width,
        height: dumb.height,
        pixel_format: DRM_FORMAT_XRGB8888,
        handles: [dumb.handle, 0, 0, 0],
        pitches: [dumb.pitch, 0, 0, 0],
        ..Default::default()
    };
    unsafe { drm_ioctl(fd, iowr::<DrmModeFbCmd2>(DRM_IOCTL_BASE, 0xB8), &mut dumb_fb) }
        .map_err(|e| format!("ADDFB2(dumb): {e}"))?;

    let mut crtc = DrmModeCrtc {
        set_connectors_ptr: &chosen_conn as *const u32 as u64,
        count_connectors: 1,
        crtc_id: chosen_crtc,
        fb_id: dumb_fb.fb_id,
        mode_valid: 1,
        mode: chosen_mode,
        ..Default::default()
    };
    unsafe { drm_ioctl(fd, iowr::<DrmModeCrtc>(DRM_IOCTL_BASE, 0xA2), &mut crtc) }
        .map_err(|e| format!("SETCRTC: {e}"))?;

    eprintln!(
        "xnu-wayland-display(direct-drm): ACTIVE on {drm_card} conn={chosen_conn} crtc={chosen_crtc} plane={chosen_plane} mode={}x{}@{}Hz (panel {}x{}, ZERO Cage/Wayland!)",
        chosen_mode.hdisplay, chosen_mode.vdisplay, chosen_mode.vrefresh, panel_w, panel_h
    );

    let stop = Arc::new(AtomicBool::new(false));
    if let Some(sink) = input_sink {
        spawn_evdev_thread(panel_w, panel_h, sink, stop.clone());
    }

    // 4. Zero-copy DMA-BUF present loop directly onto hardware DPU plane
    let mut fb_cache: HashMap<u32, CachedFb> = HashMap::new();
    let mut last_seq = 0u32;
    let start = Instant::now();
    let mut first_ok = false;

    loop {
        if let Some(secs) = max_seconds {
            if start.elapsed() >= Duration::from_secs(secs) {
                break;
            }
        }
        if let Some(df) = source.poll_direct_frame() {
            if df.seq != last_seq && df.is_dmabuf {
                last_seq = df.seq;
                let need_import = match fb_cache.get(&df.surface_id) {
                    Some(c) => {
                        c.width != df.width
                            || c.height != df.height
                            || c.stride != df.stride
                            || c.offset != df.offset
                    }
                    None => true,
                };
                if need_import {
                    if let Some(fd_owned) = df.dmabuf_fd {
                        let mut ph = DrmPrimeHandle {
                            fd: fd_owned.as_raw_fd(),
                            ..Default::default()
                        };
                        if let Err(e) = unsafe {
                            drm_ioctl(fd, iowr::<DrmPrimeHandle>(DRM_IOCTL_BASE, 0x2e), &mut ph)
                        } {
                            eprintln!("xnu-wayland-display(direct-drm): PRIME_FD_TO_HANDLE failed: {e}");
                            continue;
                        }
                        let mut cmd = DrmModeFbCmd2 {
                            width: df.width,
                            height: df.height,
                            pixel_format: DRM_FORMAT_XRGB8888,
                            handles: [ph.handle, 0, 0, 0],
                            pitches: [df.stride, 0, 0, 0],
                            offsets: [df.offset, 0, 0, 0],
                            ..Default::default()
                        };
                        if let Err(e) = unsafe {
                            drm_ioctl(fd, iowr::<DrmModeFbCmd2>(DRM_IOCTL_BASE, 0xB8), &mut cmd)
                        } {
                            eprintln!("xnu-wayland-display(direct-drm): ADDFB2 failed: {e}");
                            continue;
                        }
                        if let Some(old) = fb_cache.insert(
                            df.surface_id,
                            CachedFb {
                                gem_handle: ph.handle,
                                fb_id: cmd.fb_id,
                                width: df.width,
                                height: df.height,
                                stride: df.stride,
                                offset: df.offset,
                            },
                        ) {
                            destroy_fb(fd, old);
                        }
                    }
                }
                if let Some(cached) = fb_cache.get(&df.surface_id) {
                    let mut sp = DrmModeSetPlane {
                        plane_id: chosen_plane,
                        crtc_id: chosen_crtc,
                        fb_id: cached.fb_id,
                        flags: 0,
                        crtc_x: 0,
                        crtc_y: 0,
                        crtc_w: chosen_mode.hdisplay as u32,
                        crtc_h: chosen_mode.vdisplay as u32,
                        src_x: 0,
                        src_y: 0,
                        src_w: cached.width << 16,
                        src_h: cached.height << 16,
                    };
                    if let Err(e) = unsafe {
                        drm_ioctl(fd, iowr::<DrmModeSetPlane>(DRM_IOCTL_BASE, 0xB7), &mut sp)
                    } {
                        if !first_ok {
                            stop.store(true, Ordering::Relaxed);
                            return Err(format!("SETPLANE failed on first frame (scaling unsupported?): {e}"));
                        }
                    } else if !first_ok {
                        first_ok = true;
                        eprintln!(
                            "xnu-wayland-display(direct-drm): FIRST ZERO-COPY DPU SCANOUT surf={} {}x{} -> {}x{}",
                            df.surface_id, cached.width, cached.height, chosen_mode.hdisplay, chosen_mode.vdisplay
                        );
                    }
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    stop.store(true, Ordering::Relaxed);
    for (_, fb) in fb_cache {
        destroy_fb(fd, fb);
    }
    unsafe {
        let mut id = dumb_fb.fb_id;
        let _ = drm_ioctl(fd, iowr::<u32>(DRM_IOCTL_BASE, 0xAF), &mut id);
        let mut dd = DrmModeDestroyDumb { handle: dumb.handle };
        let _ = drm_ioctl(fd, iowr::<DrmModeDestroyDumb>(DRM_IOCTL_BASE, 0xB4), &mut dd);
    }
    Ok(())
}
