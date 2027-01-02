// SPDX-License-Identifier: MIT
//! iDroid (`tiann/iDroid`) hostlink TCP protocol client (`127.0.0.1:27042`).
//!
//! Server -> Client (16-byte LE headers):
//!   'IDFB' (0x42464449), width, height, seq, followed by width * height * 4 bytes RGBA.
//!   'IDPW' (0x57504449), power_on, refresh_hz, 0.
//!
//! Client -> Server (20-byte LE packets):
//!   'IDTC' (0x43544449), finger, phase (0=down, 1=move, 2=up, 3=cancel), f32 x, f32 y.
//!   'IDTM' (0x4d544449), u64 monotonic_ns, u64 0.
//!   'IDKY' (0x594b4449), usage_page, usage, down, 0.

use crate::input_proto::{InputEvent, InputKind};
use crate::wayland_app::{CursorUpdate, DirectFrame, FrameSource, InputSink};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const MAGIC_IDFB: u32 = 0x4246_4449; // 'IDFB'
const MAGIC_IDPW: u32 = 0x5750_4449; // 'IDPW'
const MAGIC_IDTC: u32 = 0x4354_4449; // 'IDTC'
const MAGIC_IDPT: u32 = 0x5450_4449; // 'IDPT' (pointer: buttons, flags, f32 x, f32 y)
const MAGIC_IDCR: u32 = 0x5243_4449; // 'IDCR' (scroll wheel: f32 dy, f32 dx, 0, 0)
const MAGIC_IDTM: u32 = 0x4d54_4449; // 'IDTM'
const MAGIC_IDKY: u32 = 0x594b_4449; // 'IDKY'
const MAGIC_IDZC: u32 = 0x435a_4449; // 'IDZC'
const MAGIC_IDSH: u32 = 0x4853_4449; // 'IDSH'
const MAGIC_IDDB: u32 = 0x4244_4449; // 'IDDB' (DMA-BUF)
const MAGIC_IDSR: u32 = 0x5253_4449; // 'IDSR' (sensor rate, 16-byte header)
const MAGIC_IDCU: u32 = 0x5543_4449; // 'IDCU' (client -> server: hardware cursor opt-in)
const MAGIC_IDCB: u32 = 0x4243_4449; // 'IDCB' (server -> client: cursor RGBA bitmap)
const MAGIC_IDCP: u32 = 0x5043_4449; // 'IDCP' (server -> client: cursor pos/size/visible)

enum PanelStream {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl PanelStream {
    fn try_clone(&self) -> std::io::Result<Self> {
        match self {
            PanelStream::Tcp(s) => s.try_clone().map(PanelStream::Tcp),
            PanelStream::Unix(s) => s.try_clone().map(PanelStream::Unix),
        }
    }

    fn is_unix(&self) -> bool {
        matches!(self, PanelStream::Unix(_))
    }

    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        match self {
            PanelStream::Tcp(s) => s.write_all(buf),
            PanelStream::Unix(s) => s.write_all(buf),
        }
    }

    fn read_exact_with_fd(&mut self, buf: &mut [u8], out_fd: &mut Option<OwnedFd>) -> std::io::Result<()> {
        match self {
            PanelStream::Tcp(s) => s.read_exact(buf),
            PanelStream::Unix(s) => {
                let fd = s.as_raw_fd();
                let mut offset = 0usize;
                while offset < buf.len() {
                    let mut iov = libc::iovec {
                        iov_base: unsafe { buf.as_mut_ptr().add(offset) } as *mut libc::c_void,
                        iov_len: buf.len() - offset,
                    };
                    let mut cbuf = [0u8; 64];
                    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
                    msg.msg_iov = &mut iov;
                    msg.msg_iovlen = 1;
                    msg.msg_control = cbuf.as_mut_ptr() as *mut libc::c_void;
                    msg.msg_controllen = cbuf.len() as _;
                    let r = unsafe { libc::recvmsg(fd, &mut msg, libc::MSG_CMSG_CLOEXEC) };
                    if r < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        return Err(err);
                    }
                    if r == 0 {
                        return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "eof"));
                    }
                    unsafe {
                        let mut cm = libc::CMSG_FIRSTHDR(&msg);
                        while !cm.is_null() {
                            if (*cm).cmsg_level == libc::SOL_SOCKET && (*cm).cmsg_type == libc::SCM_RIGHTS {
                                let mut got_fd: libc::c_int = -1;
                                std::ptr::copy_nonoverlapping(
                                    libc::CMSG_DATA(cm),
                                    &mut got_fd as *mut libc::c_int as *mut u8,
                                    std::mem::size_of::<libc::c_int>(),
                                );
                                if got_fd >= 0 {
                                    *out_fd = Some(OwnedFd::from_raw_fd(got_fd));
                                }
                            }
                            cm = libc::CMSG_NXTHDR(&msg, cm);
                        }
                    }
                    offset += r as usize;
                }
                Ok(())
            }
        }
    }
}

#[derive(Clone, Default)]
struct DirectMeta {
    surface_id: u32,
    path: String,
    width: u32,
    height: u32,
    stride: u32,
    offset: u32,
    seq: u32,
    is_dmabuf: bool,
}

#[derive(Default)]
struct SharedFrame {
    width: u32,
    height: u32,
    seq: u32,
    bgra: Vec<u8>,
    direct: Option<DirectMeta>,
    pending_dmabuf_fds: HashMap<u32, OwnedFd>,
    cursor_dirty_seq: u32,
    cursor_img_seq: u32,
    cursor_img_w: u32,
    cursor_img_h: u32,
    cursor_rgba: Option<Vec<u8>>,
    cursor_x: i32,
    cursor_y: i32,
    cursor_w: u32,
    cursor_h: u32,
    cursor_panel_w: u32,
    cursor_panel_h: u32,
    cursor_visible: bool,
}

pub struct IdroidSource {
    frame: Arc<Mutex<SharedFrame>>,
    frame_cvar: Arc<Condvar>,
    last_seq: u32,
    last_direct_seq: u32,
    last_cursor_dirty_seq: u32,
    last_cursor_img_seq: u32,
}

fn monotonic_ns() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    (ts.tv_sec as u64).saturating_mul(1_000_000_000).saturating_add(ts.tv_nsec as u64)
}

fn send_touch_packet(stream: &mut PanelStream, finger: u32, phase: u32, x: f32, y: f32) -> std::io::Result<()> {
    let mut tm = [0u8; 20];
    tm[0..4].copy_from_slice(&MAGIC_IDTM.to_le_bytes());
    tm[4..12].copy_from_slice(&monotonic_ns().to_le_bytes());
    stream.write_all(&tm)?;

    let mut tc = [0u8; 20];
    tc[0..4].copy_from_slice(&MAGIC_IDTC.to_le_bytes());
    tc[4..8].copy_from_slice(&finger.to_le_bytes());
    tc[8..12].copy_from_slice(&phase.to_le_bytes());
    tc[12..16].copy_from_slice(&x.clamp(0.0, 1.0).to_le_bytes());
    tc[16..20].copy_from_slice(&y.clamp(0.0, 1.0).to_le_bytes());
    stream.write_all(&tc)
}

fn send_key_packet(stream: &mut PanelStream, page: u32, usage: u32, down: bool) -> std::io::Result<()> {
    let mut k = [0u8; 20];
    k[0..4].copy_from_slice(&MAGIC_IDKY.to_le_bytes());
    k[4..8].copy_from_slice(&page.to_le_bytes());
    k[8..12].copy_from_slice(&usage.to_le_bytes());
    k[12..16].copy_from_slice(&(down as u32).to_le_bytes());
    stream.write_all(&k)
}

fn send_pointer_packet(stream: &mut PanelStream, buttons: u32, x: f32, y: f32) -> std::io::Result<()> {
    let mut tm = [0u8; 20];
    tm[0..4].copy_from_slice(&MAGIC_IDTM.to_le_bytes());
    tm[4..12].copy_from_slice(&monotonic_ns().to_le_bytes());
    stream.write_all(&tm)?;

    let mut pt = [0u8; 20];
    pt[0..4].copy_from_slice(&MAGIC_IDPT.to_le_bytes());
    pt[4..8].copy_from_slice(&buttons.to_le_bytes());
    pt[8..12].copy_from_slice(&1u32.to_le_bytes()); // bit 0: absolute 0..1 across panel
    pt[12..16].copy_from_slice(&x.clamp(0.0, 1.0).to_le_bytes());
    pt[16..20].copy_from_slice(&y.clamp(0.0, 1.0).to_le_bytes());
    stream.write_all(&pt)
}

fn send_wheel_packet(stream: &mut PanelStream, dy: f32, dx: f32) -> std::io::Result<()> {
    let mut w = [0u8; 20];
    w[0..4].copy_from_slice(&MAGIC_IDCR.to_le_bytes());
    w[4..8].copy_from_slice(&dy.to_le_bytes());
    w[8..12].copy_from_slice(&dx.to_le_bytes());
    stream.write_all(&w)
}

/// Linux evdev keycode -> (HID usage page, usage).
fn evdev_to_hid(code: u32) -> Option<(u32, u32)> {
    const KB: u32 = 0x07;
    const CONSUMER: u32 = 0x0C;
    let u = match code {
        1 => 0x29,                       // Esc
        2..=10 => 0x1E + (code - 2),     // 1..9
        11 => 0x27,                      // 0
        12 => 0x2D, 13 => 0x2E, 14 => 0x2A, 15 => 0x2B, // - = Backspace Tab
        16 => 0x14, 17 => 0x1A, 18 => 0x08, 19 => 0x15, 20 => 0x17, // q w e r t
        21 => 0x1C, 22 => 0x18, 23 => 0x0C, 24 => 0x12, 25 => 0x13, // y u i o p
        26 => 0x2F, 27 => 0x30, 28 => 0x28, 29 => 0xE0, // [ ] Enter LCtrl
        30 => 0x04, 31 => 0x16, 32 => 0x07, 33 => 0x09, 34 => 0x0A, // a s d f g
        35 => 0x0B, 36 => 0x0D, 37 => 0x0E, 38 => 0x0F, // h j k l
        39 => 0x33, 40 => 0x34, 41 => 0x35, 42 => 0xE1, 43 => 0x31, // ; ' ` LShift \
        44 => 0x1D, 45 => 0x1B, 46 => 0x06, 47 => 0x19, 48 => 0x05, // z x c v b
        49 => 0x11, 50 => 0x10, 51 => 0x36, 52 => 0x37, 53 => 0x38, // n m , . /
        54 => 0xE5, 55 => 0x55, 56 => 0xE2, 57 => 0x2C, 58 => 0x39, // RShift KP* LAlt Space Caps
        59..=68 => 0x3A + (code - 59),   // F1..F10
        87 => 0x44, 88 => 0x45,          // F11 F12
        69 => 0x53, 70 => 0x47,          // NumLock ScrollLock
        71 => 0x5F, 72 => 0x60, 73 => 0x61, 74 => 0x56, // KP7 KP8 KP9 KP-
        75 => 0x5C, 76 => 0x5D, 77 => 0x5E, 78 => 0x57, // KP4 KP5 KP6 KP+
        79 => 0x59, 80 => 0x5A, 81 => 0x5B, 82 => 0x62, 83 => 0x63, // KP1 KP2 KP3 KP0 KP.
        86 => 0x64,                      // 102nd
        96 => 0x58, 97 => 0xE4, 98 => 0x54, 99 => 0x46, 100 => 0xE6, // KPEnter RCtrl KP/ SysRq RAlt
        102 => 0x4A, 103 => 0x52, 104 => 0x4B, 105 => 0x50, 106 => 0x4F, // Home Up PgUp Left Right
        107 => 0x4D, 108 => 0x51, 109 => 0x4E, 110 => 0x49, 111 => 0x4C, // End Down PgDn Insert Delete
        119 => 0x48,                     // Pause
        125 => 0xE3, 126 => 0xE7, 127 => 0x65, // LMeta(Cmd) RMeta Menu
        113 => return Some((CONSUMER, 0xE2)), // Mute
        114 => return Some((CONSUMER, 0xEA)), // VolumeDown
        115 => return Some((CONSUMER, 0xE9)), // VolumeUp
        163 => return Some((CONSUMER, 0xB5)), // NextSong
        164 => return Some((CONSUMER, 0xCD)), // PlayPause
        165 => return Some((CONSUMER, 0xB6)), // PreviousSong
        224 => return Some((CONSUMER, 0x70)), // BrightnessDown
        225 => return Some((CONSUMER, 0x6F)), // BrightnessUp
        _ => return None,
    };
    Some((KB, u))
}

pub fn connect_idroid(
    addr: String,
    panel_w: u32,
    panel_h: u32,
    log_input: bool,
    want_cursor: bool,
) -> (IdroidSource, InputSink) {
    let frame = Arc::new(Mutex::new(SharedFrame::default()));
    let frame_cvar = Arc::new(Condvar::new());
    let writer: Arc<Mutex<Option<PanelStream>>> = Arc::new(Mutex::new(None));

    let frame_bg = Arc::clone(&frame);
    let frame_cvar_bg = Arc::clone(&frame_cvar);
    let writer_bg = Arc::clone(&writer);
    std::thread::spawn(move || {
        let (bright_tx, bright_rx) = std::sync::mpsc::channel::<u32>();
        std::thread::spawn(move || {
            while let Ok(mut pct) = bright_rx.recv() {
                while let Ok(newer) = bright_rx.try_recv() {
                    pct = newer;
                }
                let ok = std::process::Command::new("brightnessctl")
                    .args(["-c", "backlight", "-q", "set", &format!("{pct}%")])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if !ok {
                    if let Ok(entries) = std::fs::read_dir("/sys/class/backlight") {
                        for entry in entries.flatten() {
                            let dir = entry.path();
                            let max_b: i64 = std::fs::read_to_string(dir.join("max_brightness"))
                                .ok()
                                .and_then(|s| s.trim().parse().ok())
                                .unwrap_or(0);
                            if max_b > 0 {
                                let target = ((max_b * pct as i64) / 100).clamp(1, max_b);
                                let name = entry.file_name().to_string_lossy().to_string();
                                let _ = std::process::Command::new("gdbus")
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
                                        &target.to_string(),
                                    ])
                                    .stdout(std::process::Stdio::null())
                                    .stderr(std::process::Stdio::null())
                                    .status();
                                break;
                            }
                        }
                    }
                }
            }
        });
        let mut last_brightness_pct: Option<u32> = None;
        let mut rgba = Vec::<u8>::new();
        loop {
            let mut stream = if let Some(upath) = addr.strip_prefix("unix:") {
                match UnixStream::connect(upath) {
                    Ok(s) => PanelStream::Unix(s),
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    }
                }
            } else {
                match TcpStream::connect(&addr) {
                    Ok(s) => {
                        let _ = s.set_nodelay(true);
                        PanelStream::Tcp(s)
                    }
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    }
                }
            };
            eprintln!("xnu-wayland-display: connected to iDroid panel at {addr}");
            // Request zero-copy frames: w[0]=1 (IDSH shm), w[1]=1 (IDDM GPU DMA-BUF over Unix socket)
            let mut zc = [0u8; 20];
            zc[0..4].copy_from_slice(&MAGIC_IDZC.to_le_bytes());
            zc[4..8].copy_from_slice(&1u32.to_le_bytes());
            if stream.is_unix() {
                zc[8..12].copy_from_slice(&1u32.to_le_bytes());
            }
            let _ = stream.write_all(&zc);
            if want_cursor {
                let mut cu = [0u8; 20];
                cu[0..4].copy_from_slice(&MAGIC_IDCU.to_le_bytes());
                cu[4..8].copy_from_slice(&1u32.to_le_bytes());
                let _ = stream.write_all(&cu);
            }
            if let Ok(w) = stream.try_clone() {
                *writer_bg.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
            }

            let mut hdr = [0u8; 16];
            loop {
                let mut got_fd: Option<OwnedFd> = None;
                if stream.read_exact_with_fd(&mut hdr, &mut got_fd).is_err() {
                    break;
                }
                let magic = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
                let a = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
                let b = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
                let c = u32::from_le_bytes(hdr[12..16].try_into().unwrap());
                match magic {
                    MAGIC_IDFB => {
                        let w = a;
                        let h = b;
                        let seq = c;
                        let bytes = (w as usize).saturating_mul(h as usize).saturating_mul(4);
                        if bytes == 0 || bytes > 64 * 1024 * 1024 {
                            break;
                        }
                        if rgba.len() != bytes {
                            rgba.resize(bytes, 0);
                        }
                        let mut dummy_fd = None;
                        if stream.read_exact_with_fd(&mut rgba, &mut dummy_fd).is_err() {
                            break;
                        }
                        let mut g = frame_bg.lock().unwrap_or_else(|e| e.into_inner());
                        if g.seq == 0 {
                            eprintln!("xnu-wayland-display: first iDroid frame {w}x{h} seq={seq}");
                        }
                        if g.bgra.len() != bytes {
                            g.bgra.resize(bytes, 0);
                        }
                        // Convert RGBA -> BGRA (Wayland XRGB8888)
                        for (src, dst) in rgba.chunks_exact(4).zip(g.bgra.chunks_exact_mut(4)) {
                            dst[0] = src[2];
                            dst[1] = src[1];
                            dst[2] = src[0];
                            dst[3] = 255;
                        }
                        g.width = w;
                        g.height = h;
                        g.seq = seq.wrapping_add(1).max(1);
                    }
                    MAGIC_IDSH => {
                        let w = a;
                        let h = b;
                        let seq = c;
                        let mut ext = [0u8; 16];
                        let mut dummy_fd = None;
                        if stream.read_exact_with_fd(&mut ext, &mut dummy_fd).is_err() {
                            break;
                        }
                        let surface_id = u32::from_le_bytes(ext[0..4].try_into().unwrap());
                        let stride = u32::from_le_bytes(ext[4..8].try_into().unwrap());
                        let offset = u32::from_le_bytes(ext[8..12].try_into().unwrap());
                        let path_len = u32::from_le_bytes(ext[12..16].try_into().unwrap()) as usize;
                        if path_len == 0 || path_len > 4096 {
                            break;
                        }
                        let mut pbuf = vec![0u8; path_len];
                        if stream.read_exact_with_fd(&mut pbuf, &mut dummy_fd).is_err() {
                            break;
                        }
                        if let Ok(path) = String::from_utf8(pbuf) {
                            let mut g = frame_bg.lock().unwrap_or_else(|e| e.into_inner());
                            let next_seq = g.direct.as_ref().map(|d| d.seq).unwrap_or(0).wrapping_add(1).max(1);
                            if g.direct.is_none() {
                                eprintln!("xnu-wayland-display: first zero-copy iDroid frame {w}x{h} surf={surface_id} seq={seq}");
                            }
                            g.direct = Some(DirectMeta {
                                surface_id,
                                path,
                                width: w,
                                height: h,
                                stride,
                                offset,
                                seq: next_seq,
                                is_dmabuf: false,
                            });
                            frame_cvar_bg.notify_one();
                        }
                    }
                    MAGIC_IDDB => {
                        let w = a;
                        let h = b;
                        let seq = c;
                        let mut ext = [0u8; 16];
                        let mut ext_fd: Option<OwnedFd> = None;
                        if stream.read_exact_with_fd(&mut ext, &mut ext_fd).is_err() {
                            break;
                        }
                        let surface_id = u32::from_le_bytes(ext[0..4].try_into().unwrap());
                        let stride = u32::from_le_bytes(ext[4..8].try_into().unwrap());
                        let offset = u32::from_le_bytes(ext[8..12].try_into().unwrap());
                        let has_fd = u32::from_le_bytes(ext[12..16].try_into().unwrap());
                        let dmabuf_fd = got_fd.or(ext_fd);
                        let mut g = frame_bg.lock().unwrap_or_else(|e| e.into_inner());
                        let next_seq = g.direct.as_ref().map(|d| d.seq).unwrap_or(0).wrapping_add(1).max(1);
                        if g.direct.is_none() {
                            eprintln!("xnu-wayland-display: first zero-copy DMA-BUF iDroid frame {w}x{h} surf={surface_id} seq={seq} has_fd={has_fd}");
                        }
                        if has_fd != 0 {
                            if let Some(fd) = dmabuf_fd {
                                g.pending_dmabuf_fds.insert(surface_id, fd);
                            }
                        }
                        g.direct = Some(DirectMeta {
                            surface_id,
                            path: String::new(),
                            width: w,
                            height: h,
                            stride,
                            offset,
                            seq: next_seq,
                            is_dmabuf: true,
                        });
                        frame_cvar_bg.notify_one();
                    }
                    MAGIC_IDPW => {
                        if c > 0 {
                            let slider = (c - 1).min(65536) as u64;
                            let pct = ((slider * 100 + 32768) / 65536).clamp(1, 100) as u32;
                            if last_brightness_pct != Some(pct) {
                                last_brightness_pct = Some(pct);
                                let _ = bright_tx.send(pct);
                                eprintln!(
                                    "xnu-wayland-display: iDroid panel power={a} hz={b} brightness={pct}%"
                                );
                            }
                        } else {
                            eprintln!("xnu-wayland-display: iDroid panel power={a} hz={b}");
                        }
                    }
                    MAGIC_IDCB => {
                        let cw = a;
                        let ch = b;
                        let img_seq = c;
                        let bytes = (cw as usize).saturating_mul(ch as usize).saturating_mul(4);
                        if cw == 0 || ch == 0 || cw > 1024 || ch > 1024 || bytes == 0 {
                            break;
                        }
                        let mut cbuf = vec![0u8; bytes];
                        let mut dummy_fd = None;
                        if stream.read_exact_with_fd(&mut cbuf, &mut dummy_fd).is_err() {
                            break;
                        }
                        let mut g = frame_bg.lock().unwrap_or_else(|e| e.into_inner());
                        g.cursor_img_w = cw;
                        g.cursor_img_h = ch;
                        g.cursor_img_seq = img_seq;
                        g.cursor_rgba = Some(cbuf);
                        g.cursor_dirty_seq = g.cursor_dirty_seq.wrapping_add(1).max(1);
                        frame_cvar_bg.notify_one();
                    }
                    MAGIC_IDCP => {
                        let x = (a & 0xFFFF) as u16 as i16 as i32;
                        let y = ((a >> 16) & 0xFFFF) as u16 as i16 as i32;
                        let w = b & 0xFFFF;
                        let h = (b >> 16) & 0xFFFF;
                        let visible = (c & 0x8000_0000) != 0;
                        let spw = c & 0xFFFF;
                        let sph = (c >> 16) & 0x7FFF;
                        let mut g = frame_bg.lock().unwrap_or_else(|e| e.into_inner());
                        g.cursor_x = x;
                        g.cursor_y = y;
                        g.cursor_w = w;
                        g.cursor_h = h;
                        g.cursor_visible = visible;
                        if spw > 0 && sph > 0 {
                            g.cursor_panel_w = spw;
                            g.cursor_panel_h = sph;
                        }
                        g.cursor_dirty_seq = g.cursor_dirty_seq.wrapping_add(1).max(1);
                        frame_cvar_bg.notify_one();
                    }
                    MAGIC_IDSR => {
                        // Upstream iDroid sensor rate notification (16 bytes total), safe to ignore.
                    }
                    _ => break,
                }
            }
            *writer_bg.lock().unwrap_or_else(|e| e.into_inner()) = None;
            std::thread::sleep(Duration::from_millis(250));
        }
    });

    let mut pointer_down = false;
    let mut pointer_buttons: u32 = 0;
    let mut touch_menubar = false;
    let mac_pointer = std::env::var("IDROID_POINTER_MODE").map(|v| v == "mac").unwrap_or(false);
    let pw = panel_w.max(1) as f32;
    let ph = panel_h.max(1) as f32;
    let input_sink: InputSink = Arc::new(Mutex::new(Box::new(move |ev: InputEvent| {
        if log_input {
            eprintln!("idroid-input: {:?}", ev);
        }
        let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref mut s) = *guard else {
            return;
        };
        let nx = ev.x as f32 / pw;
        let ny = ev.y as f32 / ph;
        // ikernel's kRimY is ~1.4% (2mm). Snap touches starting in the bottom 5% to 0.995
        // so the Home bar swipe-up gesture reliably sets kFromEdgeTip on a scaled desktop window.
        let snap_down_y = |y: f32| if y >= 0.95 { 0.995 } else if y <= 0.03 { 0.005 } else { y };
        let res = match ev.kind {
            InputKind::TouchDown => {
                if mac_pointer && ny <= 0.045 {
                    // Top Menu Bar (Apple logo, Control Center, Battery, status icons) needs
                    // pointer click (IDPT); the rest of the screen uses native macOS touchscreen (IDTC).
                    touch_menubar = true;
                    pointer_buttons |= 1u32;
                    let _ = send_pointer_packet(s, 0, nx, ny);
                    send_pointer_packet(s, pointer_buttons, nx, ny)
                } else {
                    touch_menubar = false;
                    send_touch_packet(s, ev.id % 5, 0, nx, if mac_pointer { ny } else { snap_down_y(ny) })
                }
            }
            InputKind::TouchMotion => {
                if mac_pointer && touch_menubar {
                    send_pointer_packet(s, pointer_buttons, nx, ny)
                } else {
                    send_touch_packet(s, ev.id % 5, 1, nx, ny)
                }
            }
            InputKind::TouchUp => {
                if mac_pointer && touch_menubar {
                    touch_menubar = false;
                    pointer_buttons &= !1u32;
                    send_pointer_packet(s, pointer_buttons, nx, ny)
                } else {
                    send_touch_packet(s, ev.id % 5, 2, nx, ny)
                }
            }
            InputKind::PointerButton => {
                if mac_pointer {
                    let bit = match ev.id {
                        273 => 2u32, // BTN_RIGHT
                        274 => 4u32, // BTN_MIDDLE
                        _ => 1u32,   // BTN_LEFT
                    };
                    if ev.value != 0 {
                        pointer_buttons |= bit;
                    } else {
                        pointer_buttons &= !bit;
                    }
                    send_pointer_packet(s, pointer_buttons, nx, ny)
                } else if ev.value != 0 {
                    pointer_down = true;
                    send_touch_packet(s, 0, 0, nx, snap_down_y(ny))
                } else if pointer_down {
                    pointer_down = false;
                    send_touch_packet(s, 0, 2, nx, ny)
                } else {
                    Ok(())
                }
            }
            InputKind::PointerMove => {
                if mac_pointer {
                    send_pointer_packet(s, pointer_buttons, nx, ny)
                } else if pointer_down {
                    send_touch_packet(s, 0, 1, nx, ny)
                } else {
                    Ok(())
                }
            }
            InputKind::PointerScroll => {
                if mac_pointer {
                    let dy = -(ev.y as f32) / 10.0;
                    let dx = -(ev.x as f32) / 10.0;
                    send_wheel_packet(s, dy, dx)
                } else if !pointer_down && ev.y != 0 {
                    // Convert desktop scroll wheel/trackpad into a quick vertical touch swipe
                    let dir = if ev.y > 0 { -1.0f32 } else { 1.0f32 };
                    let start_y = 0.55f32;
                    let step_dy = dir * 0.035;
                    let mut r = send_touch_packet(s, 0, 0, 0.5, start_y);
                    for step in 1..=5 {
                        if r.is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(8));
                        r = send_touch_packet(s, 0, 1, 0.5, (start_y + step_dy * step as f32).clamp(0.1, 0.9));
                    }
                    if r.is_ok() {
                        std::thread::sleep(Duration::from_millis(8));
                        r = send_touch_packet(s, 0, 2, 0.5, (start_y + step_dy * 5.0).clamp(0.1, 0.9));
                    }
                    r
                } else {
                    Ok(())
                }
            }
            InputKind::Key => {
                // Escape still triggers the Home
                // swipe-up gesture (there is no Home key on the panel); every other key goes to
                // iOS as a hardware keyboard key (HID usage page 7) or a consumer key.
                if ev.extra == 0xff1b && ev.value != 0 {
                    let mut r = send_touch_packet(s, 0, 0, 0.5, 0.995);
                    for step in 1..=8 {
                        if r.is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(12));
                        let y = 0.995 - (step as f32) * 0.07;
                        r = send_touch_packet(s, 0, 1, 0.5, y);
                    }
                    if r.is_ok() {
                        std::thread::sleep(Duration::from_millis(12));
                        r = send_touch_packet(s, 0, 2, 0.5, 0.435);
                    }
                    r
                } else if ev.extra == 0xff1b {
                    Ok(())
                } else if let Some((page, usage)) = evdev_to_hid(ev.id) {
                    send_key_packet(s, page, usage, ev.value != 0)
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        };
        if res.is_err() {
            *guard = None;
        }
    })));

    (
        IdroidSource {
            frame,
            frame_cvar,
            last_seq: 0,
            last_direct_seq: 0,
            last_cursor_dirty_seq: 0,
            last_cursor_img_seq: 0,
        },
        input_sink,
    )
}

impl FrameSource for IdroidSource {
    fn poll_direct_frame(&mut self) -> Option<DirectFrame> {
        let mut g = self.frame.lock().unwrap_or_else(|e| e.into_inner());
        let dm = g.direct.as_ref()?.clone();
        if dm.seq == self.last_direct_seq {
            return None;
        }
        self.last_direct_seq = dm.seq;
        let dmabuf_fd = if dm.is_dmabuf {
            g.pending_dmabuf_fds.remove(&dm.surface_id)
        } else {
            None
        };
        Some(DirectFrame {
            surface_id: dm.surface_id,
            path: dm.path,
            width: dm.width,
            height: dm.height,
            stride: dm.stride,
            offset: dm.offset,
            seq: dm.seq,
            is_dmabuf: dm.is_dmabuf,
            dmabuf_fd,
        })
    }
    fn wait_direct_frame(&mut self, timeout: Duration) -> Option<DirectFrame> {
        let mut g = self.frame.lock().unwrap_or_else(|e| e.into_inner());
        let last = self.last_direct_seq;
        let last_c = self.last_cursor_dirty_seq;
        let has_event = |s: &SharedFrame| {
            s.direct.as_ref().map(|d| d.seq != 0 && d.seq != last).unwrap_or(false)
                || (s.cursor_dirty_seq != 0 && s.cursor_dirty_seq != last_c)
        };
        if !has_event(&g) {
            let (guard, _) = self
                .frame_cvar
                .wait_timeout_while(g, timeout, |s| !has_event(s))
                .unwrap_or_else(|e| e.into_inner());
            g = guard;
        }
        let dm = g.direct.clone()?;
        if dm.seq == 0 || dm.seq == self.last_direct_seq {
            return None;
        }
        self.last_direct_seq = dm.seq;
        let dmabuf_fd = if dm.is_dmabuf {
            g.pending_dmabuf_fds.remove(&dm.surface_id)
        } else {
            None
        };
        Some(DirectFrame {
            surface_id: dm.surface_id,
            path: dm.path,
            width: dm.width,
            height: dm.height,
            stride: dm.stride,
            offset: dm.offset,
            seq: dm.seq,
            is_dmabuf: dm.is_dmabuf,
            dmabuf_fd,
        })
    }
    fn poll_cursor_update(&mut self) -> Option<CursorUpdate> {
        let mut g = self.frame.lock().unwrap_or_else(|e| e.into_inner());
        if g.cursor_dirty_seq == 0 || g.cursor_dirty_seq == self.last_cursor_dirty_seq {
            return None;
        }
        self.last_cursor_dirty_seq = g.cursor_dirty_seq;
        let rgba = if g.cursor_img_seq != self.last_cursor_img_seq {
            self.last_cursor_img_seq = g.cursor_img_seq;
            g.cursor_rgba.take()
        } else {
            None
        };
        Some(CursorUpdate {
            img_seq: g.cursor_img_seq,
            img_w: g.cursor_img_w,
            img_h: g.cursor_img_h,
            rgba,
            x: g.cursor_x,
            y: g.cursor_y,
            w: g.cursor_w,
            h: g.cursor_h,
            panel_w: g.cursor_panel_w,
            panel_h: g.cursor_panel_h,
            visible: g.cursor_visible,
        })
    }
    fn fill_frame(&mut self, width: u32, height: u32, stride: u32, dst: &mut [u8]) -> bool {
        let g = self.frame.lock().unwrap_or_else(|e| e.into_inner());
        if g.seq == 0 || g.seq == self.last_seq || g.width == 0 || g.height == 0 {
            return false;
        }
        self.last_seq = g.seq;
        let src_w = g.width as usize;
        let src_h = g.height as usize;
        let dst_w = width as usize;
        let dst_h = height as usize;
        let dst_stride = stride as usize;

        if src_w == dst_w && src_h == dst_h && dst_stride == dst_w * 4 && g.bgra.len() == dst.len() {
            dst.copy_from_slice(&g.bgra);
            return true;
        }

        for dy in 0..dst_h {
            let sy = (dy * src_h) / dst_h;
            let src_row_off = sy * src_w * 4;
            let dst_row_off = dy * dst_stride;
            if src_row_off + src_w * 4 > g.bgra.len() || dst_row_off + dst_w * 4 > dst.len() {
                continue;
            }
            let src_row = &g.bgra[src_row_off..src_row_off + src_w * 4];
            let dst_row = &mut dst[dst_row_off..dst_row_off + dst_w * 4];
            for dx in 0..dst_w {
                let sx = (dx * src_w) / dst_w;
                let si = sx * 4;
                let di = dx * 4;
                dst_row[di..di + 4].copy_from_slice(&src_row[si..si + 4]);
            }
        }
        true
    }
}
