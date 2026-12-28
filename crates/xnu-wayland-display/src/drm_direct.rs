// SPDX-License-Identifier: MIT
//! Direct DRM/KMS zero-copy DMA-BUF presenter + Linux evdev input forwarder.
//! Bypasses Cage/Wayland/EGL completely: imports WindowServer DMA-BUF fds via
//! DRM_IOCTL_PRIME_FD_TO_HANDLE + DRM_IOCTL_MODE_ADDFB2 and presents directly
//! onto the hardware DPU plane via DRM_IOCTL_MODE_SETPLANE (hardware scaling).

use crate::input_proto::{InputEvent, InputKind};
use crate::wayland_app::{FrameSource, InputSink};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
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
const DRM_CLIENT_CAP_ATOMIC: u64 = 3;
const DRM_MODE_OBJECT_PLANE: u32 = 0xeeee_eeee;
const DRM_FORMAT_XRGB8888: u32 = 0x3432_5258; // 'XR24'
const DRM_FORMAT_ARGB8888: u32 = 0x3432_5241; // 'AR24'
const DRM_MODE_FB_MODIFIERS: u32 = 1 << 1;
const DRM_FORMAT_MOD_QCOM_COMPRESSED: u64 = (0x05u64 << 56) | 1u64;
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
struct DrmModeObjGetProperties {
    props_ptr: u64,
    prop_values_ptr: u64,
    count_props: u32,
    obj_id: u32,
    obj_type: u32,
}

#[repr(C)]
struct DrmModeGetProperty {
    values_ptr: u64,
    enum_blob_ptr: u64,
    prop_id: u32,
    flags: u32,
    name: [u8; 32],
    count_values: u32,
    count_enum_blobs: u32,
}

impl Default for DrmModeGetProperty {
    fn default() -> Self {
        Self {
            values_ptr: 0,
            enum_blob_ptr: 0,
            prop_id: 0,
            flags: 0,
            name: [0; 32],
            count_values: 0,
            count_enum_blobs: 0,
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct DrmModeAtomic {
    flags: u32,
    count_objs: u32,
    objs_ptr: u64,
    count_props_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    reserved: u64,
    user_data: u64,
}

#[derive(Clone, Copy, Default)]
struct PlaneProps {
    plane_id: u32,
    fb_id: u32,
    crtc_id: u32,
    src_x: u32,
    src_y: u32,
    src_w: u32,
    src_h: u32,
    crtc_x: u32,
    crtc_y: u32,
    crtc_w: u32,
    crtc_h: u32,
}

impl PlaneProps {
    fn is_complete(&self) -> bool {
        self.fb_id != 0
            && self.crtc_id != 0
            && self.src_x != 0
            && self.src_y != 0
            && self.src_w != 0
            && self.src_h != 0
            && self.crtc_x != 0
            && self.crtc_y != 0
            && self.crtc_w != 0
            && self.crtc_h != 0
    }
}

fn query_plane_props(drm_fd: RawFd, plane_id: u32) -> Option<PlaneProps> {
    let mut gp = DrmModeObjGetProperties {
        obj_id: plane_id,
        obj_type: DRM_MODE_OBJECT_PLANE,
        ..Default::default()
    };
    unsafe { drm_ioctl(drm_fd, iowr::<DrmModeObjGetProperties>(DRM_IOCTL_BASE, 0xB9), &mut gp) }.ok()?;
    if gp.count_props == 0 {
        return None;
    }
    let mut ids = vec![0u32; gp.count_props as usize];
    let mut vals = vec![0u64; gp.count_props as usize];
    gp.props_ptr = ids.as_mut_ptr() as u64;
    gp.prop_values_ptr = vals.as_mut_ptr() as u64;
    unsafe { drm_ioctl(drm_fd, iowr::<DrmModeObjGetProperties>(DRM_IOCTL_BASE, 0xB9), &mut gp) }.ok()?;

    let mut out = PlaneProps {
        plane_id,
        ..Default::default()
    };
    for &pid in &ids {
        let mut p = DrmModeGetProperty {
            prop_id: pid,
            ..Default::default()
        };
        if unsafe { drm_ioctl(drm_fd, iowr::<DrmModeGetProperty>(DRM_IOCTL_BASE, 0xAA), &mut p) }.is_err() {
            continue;
        }
        let end = p.name.iter().position(|&b| b == 0).unwrap_or(p.name.len());
        match std::str::from_utf8(&p.name[..end]).unwrap_or("") {
            "FB_ID" => out.fb_id = pid,
            "CRTC_ID" => out.crtc_id = pid,
            "SRC_X" => out.src_x = pid,
            "SRC_Y" => out.src_y = pid,
            "SRC_W" => out.src_w = pid,
            "SRC_H" => out.src_h = pid,
            "CRTC_X" => out.crtc_x = pid,
            "CRTC_Y" => out.crtc_y = pid,
            "CRTC_W" => out.crtc_w = pid,
            "CRTC_H" => out.crtc_h = pid,
            _ => {}
        }
    }
    if out.is_complete() {
        Some(out)
    } else {
        None
    }
}

#[derive(Clone, Copy)]
struct PlaneRect {
    crtc_id: u32,
    fb_id: u32,
    crtc_x: i32,
    crtc_y: i32,
    crtc_w: u32,
    crtc_h: u32,
    src_x: u32,
    src_y: u32,
    src_w: u32,
    src_h: u32,
}

fn push_plane_atomic(
    pp: &PlaneProps,
    r: &PlaneRect,
    objs: &mut Vec<u32>,
    counts: &mut Vec<u32>,
    props: &mut Vec<u32>,
    vals: &mut Vec<u64>,
) {
    objs.push(pp.plane_id);
    if r.fb_id == 0 {
        counts.push(2);
        props.push(pp.fb_id);
        vals.push(0);
        props.push(pp.crtc_id);
        vals.push(0);
    } else {
        counts.push(10);
        props.push(pp.fb_id);
        vals.push(r.fb_id as u64);
        props.push(pp.crtc_id);
        vals.push(r.crtc_id as u64);
        props.push(pp.src_x);
        vals.push(r.src_x as u64);
        props.push(pp.src_y);
        vals.push(r.src_y as u64);
        props.push(pp.src_w);
        vals.push(r.src_w as u64);
        props.push(pp.src_h);
        vals.push(r.src_h as u64);
        props.push(pp.crtc_x);
        vals.push(r.crtc_x as i64 as u64);
        props.push(pp.crtc_y);
        vals.push(r.crtc_y as i64 as u64);
        props.push(pp.crtc_w);
        vals.push(r.crtc_w as u64);
        props.push(pp.crtc_h);
        vals.push(r.crtc_h as u64);
    }
}

fn atomic_commit_planes(
    drm_fd: RawFd,
    primary: Option<(&PlaneProps, &PlaneRect)>,
    cursor: Option<(&PlaneProps, &PlaneRect)>,
) -> Result<(), std::io::Error> {
    let mut objs = Vec::with_capacity(2);
    let mut counts = Vec::with_capacity(2);
    let mut props = Vec::with_capacity(20);
    let mut vals = Vec::with_capacity(20);
    if let Some((pp, r)) = primary {
        push_plane_atomic(pp, r, &mut objs, &mut counts, &mut props, &mut vals);
    }
    if let Some((cp, r)) = cursor {
        push_plane_atomic(cp, r, &mut objs, &mut counts, &mut props, &mut vals);
    }
    if objs.is_empty() {
        return Ok(());
    }
    let mut atom = DrmModeAtomic {
        flags: 0,
        count_objs: objs.len() as u32,
        objs_ptr: objs.as_ptr() as u64,
        count_props_ptr: counts.as_ptr() as u64,
        props_ptr: props.as_ptr() as u64,
        prop_values_ptr: vals.as_ptr() as u64,
        reserved: 0,
        user_data: 0,
    };
    unsafe { drm_ioctl(drm_fd, iowr::<DrmModeAtomic>(DRM_IOCTL_BASE, 0xBC), &mut atom) }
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
struct DrmModeMapDumb {
    handle: u32,
    pad: u32,
    offset: u64,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeDestroyDumb {
    handle: u32,
}

struct CursorDumbFb {
    handle: u32,
    fb_id: u32,
    width: u32,
    height: u32,
}

fn destroy_cursor_fb(drm_fd: RawFd, fb: CursorDumbFb) {
    unsafe {
        let mut id = fb.fb_id;
        let _ = drm_ioctl(drm_fd, iowr::<u32>(DRM_IOCTL_BASE, 0xAF), &mut id);
        let mut dd = DrmModeDestroyDumb { handle: fb.handle };
        let _ = drm_ioctl(drm_fd, iowr::<DrmModeDestroyDumb>(DRM_IOCTL_BASE, 0xB4), &mut dd);
    }
}

fn create_cursor_fb(drm_fd: RawFd, w: u32, h: u32, rgba: &[u8]) -> Option<CursorDumbFb> {
    let mut dumb = DrmModeCreateDumb {
        width: w,
        height: h,
        bpp: 32,
        ..Default::default()
    };
    if unsafe { drm_ioctl(drm_fd, iowr::<DrmModeCreateDumb>(DRM_IOCTL_BASE, 0xB2), &mut dumb) }.is_err() {
        return None;
    }
    let mut map = DrmModeMapDumb {
        handle: dumb.handle,
        ..Default::default()
    };
    if unsafe { drm_ioctl(drm_fd, iowr::<DrmModeMapDumb>(DRM_IOCTL_BASE, 0xB3), &mut map) }.is_err() {
        let mut dd = DrmModeDestroyDumb { handle: dumb.handle };
        let _ = unsafe { drm_ioctl(drm_fd, iowr::<DrmModeDestroyDumb>(DRM_IOCTL_BASE, 0xB4), &mut dd) };
        return None;
    }
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            dumb.size as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            drm_fd,
            map.offset as libc::off_t,
        )
    };
    if ptr == libc::MAP_FAILED {
        let mut dd = DrmModeDestroyDumb { handle: dumb.handle };
        let _ = unsafe { drm_ioctl(drm_fd, iowr::<DrmModeDestroyDumb>(DRM_IOCTL_BASE, 0xB4), &mut dd) };
        return None;
    }
    unsafe {
        let dst = std::slice::from_raw_parts_mut(ptr as *mut u8, dumb.size as usize);
        let pitch = dumb.pitch as usize;
        for y in 0..(h as usize) {
            for x in 0..(w as usize) {
                let si = (y * (w as usize) + x) * 4;
                let di = y * pitch + x * 4;
                if si + 4 <= rgba.len() && di + 4 <= dst.len() {
                    // RGBA -> ARGB8888 (little-endian BGRA)
                    dst[di] = rgba[si + 2];
                    dst[di + 1] = rgba[si + 1];
                    dst[di + 2] = rgba[si];
                    dst[di + 3] = rgba[si + 3];
                }
            }
        }
        libc::munmap(ptr, dumb.size as usize);
    }
    let mut fb_cmd = DrmModeFbCmd2 {
        width: w,
        height: h,
        pixel_format: DRM_FORMAT_ARGB8888,
        handles: [dumb.handle, 0, 0, 0],
        pitches: [dumb.pitch, 0, 0, 0],
        ..Default::default()
    };
    if unsafe { drm_ioctl(drm_fd, iowr::<DrmModeFbCmd2>(DRM_IOCTL_BASE, 0xB8), &mut fb_cmd) }.is_err() {
        let mut dd = DrmModeDestroyDumb { handle: dumb.handle };
        let _ = unsafe { drm_ioctl(drm_fd, iowr::<DrmModeDestroyDumb>(DRM_IOCTL_BASE, 0xB4), &mut dd) };
        return None;
    }
    Some(CursorDumbFb {
        handle: dumb.handle,
        fb_id: fb_cmd.fb_id,
        width: w,
        height: h,
    })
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
    dmabuf_fd: OwnedFd,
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

// Hardware media/brightness/LED keys intercepted here because EVIOCGRAB prevents host-bridge.py & VT from seeing grabbed keyboards.
const EV_LED: u16 = 0x11;
const LED_CAPSL: u16 = 0x01;
const KEY_CAPSLOCK: u16 = 58;
const KEY_MUTE: u16 = 113;
const KEY_VOLUMEDOWN: u16 = 114;
const KEY_VOLUMEUP: u16 = 115;
const KEY_BRIGHTNESSDOWN: u16 = 224;
const KEY_BRIGHTNESSUP: u16 = 225;

fn adjust_linux_brightness(delta_pct: i32) {
    use std::process::{Command, Stdio};
    let arg = if delta_pct >= 0 {
        format!("{}%+", delta_pct)
    } else {
        format!("{}%-", -delta_pct)
    };
    let ok = Command::new("brightnessctl")
        .args(["-c", "backlight", "-q", "set", &arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        return;
    }
    // Fallback: systemd-logind SetBrightness (works without root/video group on CLI/Direct-DRM!)
    let Ok(entries) = std::fs::read_dir("/sys/class/backlight") else {
        return;
    };
    for ent in entries.flatten() {
        let dir = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        let max_b: i64 = std::fs::read_to_string(dir.join("max_brightness"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let cur_b: i64 = std::fs::read_to_string(dir.join("brightness"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        if max_b <= 0 {
            continue;
        }
        let step = ((max_b * (delta_pct.abs() as i64)) / 100).max(1);
        let min_b = ((max_b * 5) / 100).max(1);
        let next_b = if delta_pct >= 0 {
            (cur_b + step).min(max_b)
        } else {
            (cur_b - step).max(min_b)
        };
        let _ = Command::new("gdbus")
            .args([
                "call",
                "--system",
                "--dest",
                "org.freedesktop.login1",
                "--object-path",
                "/org/freedesktop/login1/session/auto",
                "--method",
                "org.freedesktop.login1.Session.SetBrightness",
                "backlight",
                &name,
                &next_b.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        break;
    }
}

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
    caps_led: bool,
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
        let Ok(file) = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .or_else(|_| OpenOptions::new().read(true).open(&path))
        else {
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

        // Grab evdev device exclusively so Linux TTY never interprets Ctrl+C / Ctrl+Z / Alt+Fn
        // while macOS Direct DRM/KMS owns the screen (auto-released on exit).
        unsafe {
            let _ = libc::ioctl(fd, iow::<libc::c_int>(b'E', 0x90), 1 as libc::c_int);
        }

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
            caps_led: false,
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
        let (hwkey_tx, hwkey_rx) = std::sync::mpsc::sync_channel::<u16>(16);
        std::thread::spawn(move || {
            use std::process::{Command, Stdio};
            while let Ok(code) = hwkey_rx.recv() {
                match code {
                    KEY_BRIGHTNESSUP => adjust_linux_brightness(10),
                    KEY_BRIGHTNESSDOWN => adjust_linux_brightness(-10),
                    KEY_VOLUMEUP => {
                        let _ = Command::new("wpctl")
                            .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "0"])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                        let _ = Command::new("wpctl")
                            .args(["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", "5%+"])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                    KEY_VOLUMEDOWN => {
                        let _ = Command::new("wpctl")
                            .args(["set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                    KEY_MUTE => {
                        let _ = Command::new("wpctl")
                            .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                    _ => {}
                }
            }
        });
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
                                if ev.code == KEY_CAPSLOCK && ev.value == 1 {
                                    dev.caps_led = !dev.caps_led;
                                    let led_ev = LinuxInputEvent {
                                        tv_sec: 0,
                                        tv_usec: 0,
                                        type_: EV_LED,
                                        code: LED_CAPSL,
                                        value: if dev.caps_led { 1 } else { 0 },
                                    };
                                    unsafe {
                                        let _ = libc::write(
                                            dev.file.as_raw_fd(),
                                            &led_ev as *const LinuxInputEvent as *const libc::c_void,
                                            std::mem::size_of::<LinuxInputEvent>(),
                                        );
                                    }
                                }
                                if matches!(ev.value, 1 | 2)
                                    && matches!(
                                        ev.code,
                                        KEY_BRIGHTNESSUP
                                            | KEY_BRIGHTNESSDOWN
                                            | KEY_VOLUMEUP
                                            | KEY_VOLUMEDOWN
                                            | KEY_MUTE
                                    )
                                {
                                    let _ = hwkey_tx.try_send(ev.code);
                                }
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

    let atomic_cap_ok = unsafe {
        // Best-effort DRM master + universal planes + atomic KMS (for flicker-free DPU multi-layer!)
        let _ = libc::ioctl(fd, io(DRM_IOCTL_BASE, 0x1e)); // DRM_IOCTL_SET_MASTER
        let mut cap = DrmSetClientCap {
            capability: DRM_CLIENT_CAP_UNIVERSAL_PLANES,
            value: 1,
        };
        let _ = drm_ioctl(fd, iow::<DrmSetClientCap>(DRM_IOCTL_BASE, 0x0d), &mut cap);
        let mut acap = DrmSetClientCap {
            capability: DRM_CLIENT_CAP_ATOMIC,
            value: 1,
        };
        drm_ioctl(fd, iow::<DrmSetClientCap>(DRM_IOCTL_BASE, 0x0d), &mut acap).is_ok()
    };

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
    let mut cursor_plane = 0u32;
    for &pid in &plane_ids {
        let mut gp = DrmModeGetPlane {
            plane_id: pid,
            ..Default::default()
        };
        if unsafe { drm_ioctl(fd, iowr::<DrmModeGetPlane>(DRM_IOCTL_BASE, 0xB6), &mut gp) }.is_err() {
            continue;
        }
        let compat = (gp.possible_crtcs & (1u32 << chosen_crtc_idx)) != 0;
        if gp.crtc_id == chosen_crtc {
            chosen_plane = pid;
        } else if chosen_plane == 0 && compat {
            chosen_plane = pid;
        } else if cursor_plane == 0 && compat && pid != chosen_plane {
            cursor_plane = pid;
        }
    }
    if chosen_plane == 0 {
        return Err("no usable DRM plane found for CRTC".into());
    }
    let primary_props = if atomic_cap_ok {
        query_plane_props(fd, chosen_plane)
    } else {
        None
    };
    let cursor_props = if atomic_cap_ok && cursor_plane != 0 {
        query_plane_props(fd, cursor_plane)
    } else {
        None
    };
    let mut use_atomic = primary_props.is_some();
    if cursor_plane != 0 {
        eprintln!(
            "xnu-wayland-display(direct-drm): DPU multi-layer hardware cursor plane={cursor_plane} (atomic={})",
            use_atomic && cursor_props.is_some()
        );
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

    // 4. Zero-copy DMA-BUF present loop directly onto hardware DPU plane + atomic multi-layer hardware cursor
    let want_ubwc = std::env::var("IDROID_DRM_UBWC").map(|v| v == "1").unwrap_or(false);
    let disable_hw_cursor = std::env::var("IDROID_DRM_HW_CURSOR").map(|v| v == "0").unwrap_or(false);
    let mut fb_cache: HashMap<u32, CachedFb> = HashMap::new();
    let mut cursor_fb: Option<CursorDumbFb> = None;
    let mut cursor_plane_ok = !disable_hw_cursor && use_atomic && cursor_props.is_some();
    let mut last_seq = 0u32;
    let start = Instant::now();
    let mut first_ok = false;

    loop {
        if let Some(secs) = max_seconds {
            if start.elapsed() >= Duration::from_secs(secs) {
                break;
            }
        }
        let df_opt = source.wait_direct_frame(Duration::from_millis(50));

        // Prepare optional DPU multi-layer hardware cursor plane update (plane #2, 0ms GPU, 144Hz!)
        let mut cursor_rect_update: Option<PlaneRect> = None;
        let mut pending_old_cursor_fb: Option<CursorDumbFb> = None;
        if cursor_plane_ok {
            if let Some(cu) = source.poll_cursor_update() {
                if let Some(rgba) = cu.rgba {
                    if let Some(new_fb) = create_cursor_fb(fd, cu.img_w, cu.img_h, &rgba) {
                        pending_old_cursor_fb = cursor_fb.replace(new_fb);
                    }
                }
                if cu.visible {
                    if let Some(ref cfb) = cursor_fb {
                        let pw = (if cu.panel_w > 0 { cu.panel_w } else { panel_w }).max(1) as i64;
                        let ph = (if cu.panel_h > 0 { cu.panel_h } else { panel_h }).max(1) as i64;
                        let mw = chosen_mode.hdisplay as i64;
                        let mh = chosen_mode.vdisplay as i64;
                        let cw_raw = if cu.w > 0 { cu.w as i64 } else { cfb.width as i64 };
                        let ch_raw = if cu.h > 0 { cu.h as i64 } else { cfb.height as i64 };
                        let dx = (cu.x as i64 * mw) / pw;
                        let dy = (cu.y as i64 * mh) / ph;
                        let dw = ((cw_raw * mw) / pw).max(1);
                        let dh = ((ch_raw * mh) / ph).max(1);
                        let x0 = dx.clamp(0, mw.saturating_sub(1));
                        let y0 = dy.clamp(0, mh.saturating_sub(1));
                        let x1 = (dx + dw).clamp(x0, mw);
                        let y1 = (dy + dh).clamp(y0, mh);
                        let vis_w = (x1 - x0) as u32;
                        let vis_h = (y1 - y0) as u32;
                        if vis_w > 0 && vis_h > 0 {
                            let sx = (((x0 - dx) * cfb.width as i64) / dw).max(0) as u32;
                            let sy = (((y0 - dy) * cfb.height as i64) / dh).max(0) as u32;
                            let sw = ((vis_w as i64 * cfb.width as i64) / dw).clamp(1, cfb.width as i64 - sx as i64) as u32;
                            let sh = ((vis_h as i64 * cfb.height as i64) / dh).clamp(1, cfb.height as i64 - sy as i64) as u32;
                            cursor_rect_update = Some(PlaneRect {
                                crtc_id: chosen_crtc,
                                fb_id: cfb.fb_id,
                                crtc_x: x0 as i32,
                                crtc_y: y0 as i32,
                                crtc_w: vis_w,
                                crtc_h: vis_h,
                                src_x: sx << 16,
                                src_y: sy << 16,
                                src_w: sw << 16,
                                src_h: sh << 16,
                            });
                        }
                    }
                } else {
                    cursor_rect_update = Some(PlaneRect {
                        crtc_id: 0,
                        fb_id: 0,
                        crtc_x: 0,
                        crtc_y: 0,
                        crtc_w: 0,
                        crtc_h: 0,
                        src_x: 0,
                        src_y: 0,
                        src_w: 0,
                        src_h: 0,
                    });
                }
            }
        }

        // Prepare optional primary DPU plane update
        let mut primary_rect_update: Option<(u32, PlaneRect)> = None;
        let mut pending_old_primary_fb: Option<CachedFb> = None;
        if let Some(df) = df_opt {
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
                            fb_id: 0,
                            width: df.width,
                            height: df.height,
                            pixel_format: DRM_FORMAT_XRGB8888,
                            flags: if want_ubwc { DRM_MODE_FB_MODIFIERS } else { 0 },
                            handles: [ph.handle, 0, 0, 0],
                            pitches: [df.stride, 0, 0, 0],
                            offsets: [df.offset, 0, 0, 0],
                            modifier: if want_ubwc {
                                [DRM_FORMAT_MOD_QCOM_COMPRESSED, 0, 0, 0]
                            } else {
                                [0; 4]
                            },
                        };
                        let mut add_res = unsafe {
                            drm_ioctl(fd, iowr::<DrmModeFbCmd2>(DRM_IOCTL_BASE, 0xB8), &mut cmd)
                        };
                        if add_res.is_err() && want_ubwc {
                            cmd.flags = 0;
                            cmd.modifier = [0; 4];
                            add_res = unsafe {
                                drm_ioctl(fd, iowr::<DrmModeFbCmd2>(DRM_IOCTL_BASE, 0xB8), &mut cmd)
                            };
                        }
                        if let Err(e) = add_res {
                            eprintln!("xnu-wayland-display(direct-drm): ADDFB2 failed: {e}");
                            continue;
                        }
                        pending_old_primary_fb = fb_cache.insert(
                            df.surface_id,
                            CachedFb {
                                dmabuf_fd: fd_owned,
                                gem_handle: ph.handle,
                                fb_id: cmd.fb_id,
                                width: df.width,
                                height: df.height,
                                stride: df.stride,
                                offset: df.offset,
                            },
                        );
                    }
                }
                if let Some(cached) = fb_cache.get(&df.surface_id) {
                    // Wait for Adreno GPU write fence on this DMA-BUF before DPU scanout,
                    // preventing stale swapchain frames from flashing while GPU render is in flight.
                    let mut pfd = libc::pollfd {
                        fd: cached.dmabuf_fd.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    unsafe {
                        libc::poll(&mut pfd, 1, 200);
                    }
                    primary_rect_update = Some((
                        df.surface_id,
                        PlaneRect {
                            crtc_id: chosen_crtc,
                            fb_id: cached.fb_id,
                            crtc_x: 0,
                            crtc_y: 0,
                            crtc_w: chosen_mode.hdisplay as u32,
                            crtc_h: chosen_mode.vdisplay as u32,
                            src_x: 0,
                            src_y: 0,
                            src_w: cached.width << 16,
                            src_h: cached.height << 16,
                        },
                    ));
                }
            }
        }

        // Commit primary + cursor planes in ONE SINGLE atomic DPU VSync transaction!
        if primary_rect_update.is_some() || cursor_rect_update.is_some() {
            if use_atomic {
                let p_arg = primary_rect_update
                    .as_ref()
                    .and_then(|(_, r)| primary_props.as_ref().map(|pp| (pp, r)));
                let c_arg = cursor_rect_update
                    .as_ref()
                    .and_then(|r| cursor_props.as_ref().map(|cp| (cp, r)));
                if let Err(e) = atomic_commit_planes(fd, p_arg, c_arg) {
                    eprintln!("xnu-wayland-display(direct-drm): ATOMIC commit failed ({e}) -> falling back to single-plane SETPLANE");
                    use_atomic = false;
                    cursor_plane_ok = false;
                } else if !first_ok {
                    if let Some((surf_id, ref pr)) = primary_rect_update {
                        first_ok = true;
                        eprintln!(
                            "xnu-wayland-display(direct-drm): FIRST ATOMIC MULTI-LAYER DPU SCANOUT surf={} {}x{} -> {}x{} (cursor_plane={})",
                            surf_id, pr.src_w >> 16, pr.src_h >> 16, chosen_mode.hdisplay, chosen_mode.vdisplay,
                            if cursor_plane_ok { cursor_plane } else { 0 }
                        );
                    }
                }
            }
            if !use_atomic {
                if let Some((surf_id, ref pr)) = primary_rect_update {
                    let mut sp = DrmModeSetPlane {
                        plane_id: chosen_plane,
                        crtc_id: pr.crtc_id,
                        fb_id: pr.fb_id,
                        flags: 0,
                        crtc_x: pr.crtc_x,
                        crtc_y: pr.crtc_y,
                        crtc_w: pr.crtc_w,
                        crtc_h: pr.crtc_h,
                        src_x: pr.src_x,
                        src_y: pr.src_y,
                        src_w: pr.src_w,
                        src_h: pr.src_h,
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
                            surf_id, pr.src_w >> 16, pr.src_h >> 16, chosen_mode.hdisplay, chosen_mode.vdisplay
                        );
                    }
                }
            }
        }
        if let Some(old) = pending_old_cursor_fb.take() {
            destroy_cursor_fb(fd, old);
        }
        if let Some(old) = pending_old_primary_fb.take() {
            destroy_fb(fd, old);
        }
    }

    stop.store(true, Ordering::Relaxed);
    if let Some(cfb) = cursor_fb {
        destroy_cursor_fb(fd, cfb);
    }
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
