// SPDX-License-Identifier: MIT
mod drm_direct;
mod idroid_proto;
mod input_proto;
mod wayland_app;
mod xhd_proto;

use input_proto::InputEvent;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use wayland_app::{run_wayland_window, FrameSource, InputSink};
use xhd_proto::{check_hello, connect_seqpacket, recv_msg_with_fds, send_msg, Hello, XhdMessage};

struct PatternSource {
    tick: u32,
}

impl FrameSource for PatternSource {
    fn fill_frame(&mut self, width: u32, height: u32, stride: u32, dst: &mut [u8]) -> bool {
        self.tick = self.tick.wrapping_add(3);
        let t = self.tick;
        for y in 0..height {
            let row = &mut dst[(y * stride) as usize..((y + 1) * stride) as usize];
            for x in 0..width {
                let idx = (x * 4) as usize;
                let border = x < 3 || y < 3 || x >= width - 3 || y >= height - 3;
                if border {
                    row[idx..idx + 4].copy_from_slice(&[255, 255, 255, 255]);
                } else {
                    let r = ((x + t) & 0xff) as u8;
                    let g = ((y + t / 2) & 0xff) as u8;
                    let b = (((x ^ y) + t) & 0xff) as u8;
                    row[idx] = b;
                    row[idx + 1] = g;
                    row[idx + 2] = r;
                    row[idx + 3] = 255;
                }
            }
        }
        true
    }
}

struct OneIosSource {
    sock: std::os::fd::OwnedFd,
    memfd: std::os::fd::OwnedFd,
    hello: Hello,
    mem_ptr: *const u8,
    mem_len: usize,
}

unsafe impl Send for OneIosSource {}

impl Drop for OneIosSource {
    fn drop(&mut self) {
        if !self.mem_ptr.is_null() && self.mem_len > 0 {
            unsafe {
                libc::munmap(self.mem_ptr as *mut libc::c_void, self.mem_len);
            }
        }
    }
}

impl OneIosSource {
    fn connect(path: &std::path::Path, panel_w: u32, panel_h: u32, hz: u32) -> std::io::Result<Self> {
        let sock = loop {
            match connect_seqpacket(path) {
                Ok(fd) => break fd,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.kind() == std::io::ErrorKind::ConnectionRefused => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(e) => return Err(e),
            }
        };
        send_msg(sock.as_raw_fd(), XhdMessage::new(*b"XHDP", panel_w, panel_h, hz, 0))?;
        let (msg, mut fds) = recv_msg_with_fds(sock.as_raw_fd(), false)?
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "no hello"))?;
        let memfd = fds.pop().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing memfd"))?;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(memfd.as_raw_fd(), &mut st) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mem_len = st.st_size.max(0) as usize;
        let hello = check_hello(msg, mem_len)?;
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                mem_len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                memfd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        eprintln!(
            "xnu-wayland-display: connected to {} ({}x{}, stride {}, format {:#x})",
            path.display(),
            hello.width,
            hello.height,
            hello.stride,
            hello.format
        );
        Ok(Self {
            sock,
            memfd,
            hello,
            mem_ptr: ptr as *const u8,
            mem_len,
        })
    }
}

impl FrameSource for OneIosSource {
    fn direct_shm(&self) -> Option<(std::os::fd::RawFd, usize, u32, u32, u32)> {
        Some((
            self.memfd.as_raw_fd(),
            self.mem_len,
            self.hello.width,
            self.hello.height,
            self.hello.stride,
        ))
    }

    fn poll_dirty(&mut self) -> bool {
        let mut dirty = false;
        while let Ok(Some((msg, _))) = recv_msg_with_fds(self.sock.as_raw_fd(), true) {
            if msg.magic == *b"XHDF" {
                dirty = true;
            }
        }
        dirty
    }

    fn fill_frame(&mut self, width: u32, height: u32, dst_stride: u32, dst: &mut [u8]) -> bool {
        let mut dirty = false;
        while let Ok(Some((msg, _))) = recv_msg_with_fds(self.sock.as_raw_fd(), true) {
            if msg.magic == *b"XHDF" {
                dirty = true;
            }
        }
        if !dirty {
            return false;
        }
        let src_w = self.hello.width as usize;
        let src_h = self.hello.height as usize;
        let dst_w = width as usize;
        let dst_h = height as usize;
        let src_stride = self.hello.stride as usize;
        let dst_stride_u = dst_stride as usize;
        let src_slice = unsafe { std::slice::from_raw_parts(self.mem_ptr, self.mem_len) };

        if src_w == dst_w && src_h == dst_h {
            let row_bytes = src_w * 4;
            for y in 0..dst_h {
                let s = y * src_stride;
                let d = y * dst_stride_u;
                if s + row_bytes <= src_slice.len() && d + row_bytes <= dst.len() {
                    dst[d..d + row_bytes].copy_from_slice(&src_slice[s..s + row_bytes]);
                }
            }
            return true;
        }

        // Aspect-preserving fit inside (dst_w, dst_h) so the entire iOS screen (including the bottom bar) is always visible.
        let (draw_w, draw_h, off_x, off_y) = wayland_app::fit_rect(src_w as u32, src_h as u32, width, height);
        let (draw_w, draw_h, off_x, off_y) = (draw_w as usize, draw_h as usize, off_x as usize, off_y as usize);
        dst.fill(0);
        if draw_w == 0 || draw_h == 0 {
            return true;
        }
        for dy in 0..draw_h {
            let sy = (dy * src_h) / draw_h;
            let src_row_off = sy * src_stride;
            let dst_row_off = (off_y + dy) * dst_stride_u + off_x * 4;
            if src_row_off + src_w * 4 > src_slice.len() || dst_row_off + draw_w * 4 > dst.len() {
                continue;
            }
            let src_row = &src_slice[src_row_off..src_row_off + src_w * 4];
            let dst_row = &mut dst[dst_row_off..dst_row_off + draw_w * 4];
            for dx in 0..draw_w {
                let sx = (dx * src_w) / draw_w;
                let si = sx * 4;
                let di = dx * 4;
                dst_row[di..di + 4].copy_from_slice(&src_row[si..si + 4]);
            }
        }
        true
    }
}

fn print_usage() {
    eprintln!(
        "Usage: xnu-wayland-display [--self-test-pattern | --proto oneios --socket PATH] [--width W] [--height H] [--hz HZ] [--fullscreen] [--seconds N] [--log-input]"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut width = 1524u32;
    let mut height = 1016u32;
    let mut win_width: Option<u32> = None;
    let mut win_height: Option<u32> = None;
    let mut hz = 120u32;
    let mut buffer_scale = 1u32;
    let mut floating = false;
    let mut fullscreen = false;
    let mut direct_drm = false;
    let mut drm_card = String::from("/dev/dri/card0");
    let mut self_test = false;
    let mut proto: Option<String> = None;
    let mut socket_path: Option<PathBuf> = None;
    let mut input_socket_path: Option<PathBuf> = None;
    let mut idroid_addr = String::from("127.0.0.1:27042");
    let mut max_seconds: Option<u64> = None;
    let mut log_input = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--self-test-pattern" => self_test = true,
            "--fullscreen" => fullscreen = true,
            "--floating" => floating = true,
            "--direct-drm" => direct_drm = true,
            "--drm-card" => {
                i += 1;
                if let Some(c) = args.get(i) {
                    drm_card = c.clone();
                }
            }
            "--log-input" => log_input = true,
            "--width" => {
                i += 1;
                width = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(width);
            }
            "--height" => {
                i += 1;
                height = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(height);
            }
            "--window-width" => {
                i += 1;
                win_width = args.get(i).and_then(|s| s.parse().ok());
            }
            "--window-height" => {
                i += 1;
                win_height = args.get(i).and_then(|s| s.parse().ok());
            }
            "--hz" => {
                i += 1;
                hz = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(hz);
            }
            "--buffer-scale" => {
                i += 1;
                buffer_scale = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(buffer_scale);
            }
            "--seconds" => {
                i += 1;
                max_seconds = args.get(i).and_then(|s| s.parse().ok());
            }
            "--proto" => {
                i += 1;
                proto = args.get(i).cloned();
            }
            "--socket" => {
                i += 1;
                socket_path = args.get(i).map(PathBuf::from);
            }
            "--input-socket" => {
                i += 1;
                input_socket_path = args.get(i).map(PathBuf::from);
            }
            "--idroid-addr" => {
                i += 1;
                if let Some(a) = args.get(i) {
                    idroid_addr = a.clone();
                }
            }
            "-h" | "--help" => {
                print_usage();
                return;
            }
            other => {
                eprintln!("Unknown option: {other}");
                print_usage();
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let mut idroid_input_sink: Option<InputSink> = None;
    let source: Box<dyn FrameSource> = if self_test {
        Box::new(PatternSource { tick: 0 })
    } else if proto.as_deref() == Some("oneios") {
        let sock = socket_path.expect("--socket is required with --proto oneios");
        Box::new(OneIosSource::connect(&sock, width, height, hz).expect("failed to connect to display.sock"))
    } else if proto.as_deref() == Some("idroid") {
        let hw_cursor = direct_drm
            && std::env::var("IDROID_DRM_HW_CURSOR").map(|v| v == "1").unwrap_or(false);
        let (src, sink) = idroid_proto::connect_idroid(idroid_addr, width, height, log_input, hw_cursor);
        idroid_input_sink = Some(sink);
        Box::new(src)
    } else {
        print_usage();
        std::process::exit(2);
    };

    let input_sink: Option<InputSink> = if let Some(sink) = idroid_input_sink {
        Some(sink)
    } else if let Some(in_path) = input_socket_path {
        let dgram = std::os::unix::net::UnixDatagram::unbound().ok();
        Some(Arc::new(Mutex::new(Box::new(move |ev: InputEvent| {
            if log_input {
                eprintln!("input: {:?}", ev);
            }
            if let Some(ref s) = dgram {
                let _ = s.send_to(&ev.to_bytes(), &in_path);
            }
        }))))
    } else if log_input {
        Some(Arc::new(Mutex::new(Box::new(|ev: InputEvent| {
            eprintln!("input: {:?}", ev);
        }))))
    } else {
        None
    };

    if direct_drm {
        if let Err(e) = drm_direct::run_direct_drm(&drm_card, width, height, source, input_sink, max_seconds) {
            eprintln!("xnu-wayland-display(direct-drm) error: {e}");
            std::process::exit(1);
        }
        return;
    }

    let buf_w = win_width.map(|w| w * buffer_scale.max(1)).unwrap_or(width);
    let buf_h = win_height.map(|h| h * buffer_scale.max(1)).unwrap_or(height);
    if let Err(e) = run_wayland_window("XNU Display", buf_w, buf_h, width, height, buffer_scale, floating, fullscreen, source, input_sink, max_seconds) {
        eprintln!("xnu-wayland-display error: {e}");
        std::process::exit(1);
    }
}
