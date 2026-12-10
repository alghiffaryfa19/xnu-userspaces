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
use crate::wayland_app::{FrameSource, InputSink};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAGIC_IDFB: u32 = 0x4246_4449; // 'IDFB'
const MAGIC_IDPW: u32 = 0x5750_4449; // 'IDPW'
const MAGIC_IDTC: u32 = 0x4354_4449; // 'IDTC'
const MAGIC_IDTM: u32 = 0x4d54_4449; // 'IDTM'

#[derive(Default)]
struct SharedFrame {
    width: u32,
    height: u32,
    seq: u32,
    bgra: Vec<u8>,
}

pub struct IdroidSource {
    frame: Arc<Mutex<SharedFrame>>,
    last_seq: u32,
}

fn monotonic_ns() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    (ts.tv_sec as u64).saturating_mul(1_000_000_000).saturating_add(ts.tv_nsec as u64)
}

fn send_touch_packet(stream: &mut TcpStream, finger: u32, phase: u32, x: f32, y: f32) -> std::io::Result<()> {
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

pub fn connect_idroid(
    addr: String,
    panel_w: u32,
    panel_h: u32,
    log_input: bool,
) -> (IdroidSource, InputSink) {
    let frame = Arc::new(Mutex::new(SharedFrame::default()));
    let writer: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));

    let frame_bg = Arc::clone(&frame);
    let writer_bg = Arc::clone(&writer);
    std::thread::spawn(move || {
        let mut rgba = Vec::<u8>::new();
        loop {
            let mut stream = match TcpStream::connect(&addr) {
                Ok(s) => s,
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            };
            let _ = stream.set_nodelay(true);
            eprintln!("xnu-wayland-display: connected to iDroid panel at {addr}");
            if let Ok(w) = stream.try_clone() {
                *writer_bg.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
            }

            let mut hdr = [0u8; 16];
            while stream.read_exact(&mut hdr).is_ok() {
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
                        if stream.read_exact(&mut rgba).is_err() {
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
                    MAGIC_IDPW => {
                        eprintln!("xnu-wayland-display: iDroid panel power={a} hz={b}");
                    }
                    _ => break,
                }
            }
            *writer_bg.lock().unwrap_or_else(|e| e.into_inner()) = None;
            std::thread::sleep(Duration::from_millis(250));
        }
    });

    let mut pointer_down = false;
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
        let res = match ev.kind {
            InputKind::TouchDown => send_touch_packet(s, ev.id, 0, nx, ny),
            InputKind::TouchMotion => send_touch_packet(s, ev.id, 1, nx, ny),
            InputKind::TouchUp => send_touch_packet(s, ev.id, 2, nx, ny),
            InputKind::PointerButton => {
                if ev.value != 0 {
                    pointer_down = true;
                    send_touch_packet(s, 0, 0, nx, ny)
                } else if pointer_down {
                    pointer_down = false;
                    send_touch_packet(s, 0, 2, nx, ny)
                } else {
                    Ok(())
                }
            }
            InputKind::PointerMove => {
                if pointer_down {
                    send_touch_packet(s, 0, 1, nx, ny)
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

    (IdroidSource { frame, last_seq: 0 }, input_sink)
}

impl FrameSource for IdroidSource {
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
