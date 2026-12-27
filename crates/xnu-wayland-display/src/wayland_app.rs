// SPDX-License-Identifier: MIT
//! Wayland window presenter using smithay-client-toolkit (xdg-shell + wl_shm + seat input).

use crate::input_proto::{InputEvent, InputKind};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm, delegate_touch, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        touch::TouchHandler,
        Capability, SeatHandler, SeatState,
    },
    shell::{
        xdg::{
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::collections::HashMap;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd, RawFd};
use std::sync::{Arc, Mutex};
use wayland_client::{
    delegate_noop,
    globals::registry_queue_init,
    protocol::{wl_buffer, wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_shm_pool, wl_surface, wl_touch},
    Connection, QueueHandle,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{Flags as DmabufFlags, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};

#[derive(Debug)]
pub struct DirectFrame {
    pub surface_id: u32,
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub offset: u32,
    pub seq: u32,
    pub is_dmabuf: bool,
    pub dmabuf_fd: Option<OwnedFd>,
}

#[derive(Clone, Debug)]
pub struct CursorUpdate {
    pub img_seq: u32,
    pub img_w: u32,
    pub img_h: u32,
    pub rgba: Option<Vec<u8>>,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub panel_w: u32,
    pub panel_h: u32,
    pub visible: bool,
}

pub trait FrameSource: Send {
    /// Fill `dst` (width * height * 4 bytes, XRGB8888 / BGRX8888 little-endian) with the next frame.
    /// Returns `true` if `dst` was updated and should be committed.
    fn fill_frame(&mut self, width: u32, height: u32, stride: u32, dst: &mut [u8]) -> bool;

    /// Optional zero-copy backing memfd: `(fd, byte_len, src_w, src_h, src_stride)`.
    fn direct_shm(&self) -> Option<(RawFd, usize, u32, u32, u32)> {
        None
    }

    /// Poll whether a new frame arrived in the zero-copy backing memfd.
    fn poll_dirty(&mut self) -> bool {
        false
    }

    /// Optional multi-surface zero-copy IOSurface frame (iDroid 'IDSH').
    fn poll_direct_frame(&mut self) -> Option<DirectFrame> {
        None
    }

    /// Block until a new direct frame or cursor update arrives, or `timeout` elapses.
    fn wait_direct_frame(&mut self, timeout: std::time::Duration) -> Option<DirectFrame> {
        if let Some(f) = self.poll_direct_frame() {
            return Some(f);
        }
        std::thread::sleep(timeout.min(std::time::Duration::from_millis(1)));
        self.poll_direct_frame()
    }

    /// Poll latest hardware cursor image/position update (iDroid 'IDCB'/'IDCP').
    fn poll_cursor_update(&mut self) -> Option<CursorUpdate> {
        None
    }
}

pub fn fit_rect(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> (u32, u32, u32, u32) {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return (dst_w, dst_h, 0, 0);
    }
    if (dst_w as u64) * (src_h as u64) <= (dst_h as u64) * (src_w as u64) {
        let draw_w = dst_w;
        let draw_h = ((dst_w as u64 * src_h as u64) / src_w as u64) as u32;
        let off_y = (dst_h.saturating_sub(draw_h)) / 2;
        (draw_w, draw_h, 0, off_y)
    } else {
        let draw_h = dst_h;
        let draw_w = ((dst_h as u64 * src_w as u64) / src_h as u64) as u32;
        let off_x = (dst_w.saturating_sub(draw_w)) / 2;
        (draw_w, draw_h, off_x, 0)
    }
}

pub type InputSink = Arc<Mutex<Box<dyn FnMut(InputEvent) + Send>>>;

struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    viewporter: Option<WpViewporter>,
    viewport: Option<WpViewport>,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    _direct_pool: Option<wl_shm_pool::WlShmPool>,
    direct_buf: Option<wl_buffer::WlBuffer>,
    direct_size: (u32, u32),
    direct_presented: bool,
    shm_surfaces: HashMap<u32, (wl_shm_pool::WlShmPool, wl_buffer::WlBuffer, u32, u32, u32, u32)>,
    dmabuf_surfaces: HashMap<u32, (wl_buffer::WlBuffer, u32, u32, u32)>,
    active_shm_surface: Option<u32>,
    zero_copy_logged: bool,
    dmabuf_logged: bool,
    window: Window,
    width: u32,
    height: u32,
    src_width: u32,
    src_height: u32,
    buffer_scale: u32,
    configured: bool,
    exit: bool,
    frame_pending: bool,
    source: Box<dyn FrameSource>,
    input_sink: Option<InputSink>,
    pointer_pos: (i32, i32),
    pointer_pressed: Option<u32>,
    active_touches: HashMap<i32, (i32, i32)>,
}

impl App {
    fn draw(&mut self, qh: &QueueHandle<Self>) {
        if !self.configured || self.exit {
            return;
        }
        let surface = self.window.wl_surface();
        if self.viewporter.is_some() {
            if let Some(df) = self.source.poll_direct_frame() {
                if self.viewport.is_none() {
                    if let Some(vp) = &self.viewporter {
                        self.viewport = Some(vp.get_viewport(surface, qh, ()));
                    }
                }
                if df.is_dmabuf {
                    if let Some(dmabuf) = &self.dmabuf {
                        if let Some(fd) = df.dmabuf_fd {
                            let params = dmabuf.create_params(qh, ());
                            params.add(fd.as_fd(), 0, df.offset, df.stride, 0, 0);
                            let buf = params.create_immed(
                                df.width as i32,
                                df.height as i32,
                                drm_fourcc::DrmFourcc::Xrgb8888 as u32,
                                DmabufFlags::empty(),
                                qh,
                                (),
                            );
                            params.destroy();
                            if let Some((old_buf, _, _, _)) =
                                self.dmabuf_surfaces.insert(df.surface_id, (buf, df.width, df.height, df.stride))
                            {
                                old_buf.destroy();
                            }
                            if self.dmabuf_surfaces.len() > 8 {
                                let keep = df.surface_id;
                                self.dmabuf_surfaces.retain(|&k, (b, _, _, _)| {
                                    if k == keep {
                                        true
                                    } else {
                                        b.destroy();
                                        false
                                    }
                                });
                            }
                            if !self.dmabuf_logged {
                                let scale = self.buffer_scale.max(1);
                                let lw = (self.width / scale).max(1);
                                let lh = (self.height / scale).max(1);
                                eprintln!(
                                    "xnu-wayland-display: zero-copy DMA-BUF + wp_viewporter active (surf={} {}x{} -> {}x{} logical)",
                                    df.surface_id, df.width, df.height, lw, lh
                                );
                                self.dmabuf_logged = true;
                            }
                        }
                        if let (Some(viewport), Some((buf, w, h, _))) =
                            (&self.viewport, self.dmabuf_surfaces.get(&df.surface_id))
                        {
                            let scale = self.buffer_scale.max(1);
                            let logical_w = (self.width / scale).max(1);
                            let logical_h = (self.height / scale).max(1);
                            self.src_width = *w;
                            self.src_height = *h;
                            surface.set_buffer_scale(1);
                            viewport.set_destination(logical_w as i32, logical_h as i32);
                            surface.attach(Some(buf), 0, 0);
                            surface.damage_buffer(0, 0, *w as i32, *h as i32);
                            self.active_shm_surface = Some(df.surface_id);
                            self.direct_presented = true;
                            surface.frame(qh, surface.clone());
                            surface.commit();
                            self.frame_pending = true;
                            return;
                        }
                    }
                }
                let need_create = match self.shm_surfaces.get(&df.surface_id) {
                    Some((_, _, w, h, s, o)) => *w != df.width || *h != df.height || *s != df.stride || *o != df.offset,
                    None => true,
                };
                if need_create {
                    match std::fs::OpenOptions::new().read(true).write(true).open(&df.path) {
                        Ok(file) => {
                            if let Ok(meta) = file.metadata() {
                                let flen = meta.len() as usize;
                                let min_len = (df.offset as usize)
                                    .saturating_add((df.stride as usize).saturating_mul(df.height as usize));
                                if flen >= min_len && flen <= i32::MAX as usize {
                                    use std::os::fd::AsFd;
                                    let pool = self.shm.wl_shm().create_pool(file.as_fd(), flen as i32, qh, ());
                                    let buf = pool.create_buffer(
                                        df.offset as i32,
                                        df.width as i32,
                                        df.height as i32,
                                        df.stride as i32,
                                        wl_shm::Format::Xrgb8888,
                                        qh,
                                        (),
                                    );
                                    if let Some((old_pool, old_buf, _, _, _, _)) = self.shm_surfaces.insert(
                                        df.surface_id,
                                        (pool, buf, df.width, df.height, df.stride, df.offset),
                                    ) {
                                        old_buf.destroy();
                                        old_pool.destroy();
                                    }
                                    if self.shm_surfaces.len() > 8 {
                                        let keep = df.surface_id;
                                        self.shm_surfaces.retain(|&k, (p, b, _, _, _, _)| {
                                            if k == keep {
                                                true
                                            } else {
                                                b.destroy();
                                                p.destroy();
                                                false
                                            }
                                        });
                                    }
                                    if !self.zero_copy_logged {
                                        let scale = self.buffer_scale.max(1);
                                        let lw = (self.width / scale).max(1);
                                        let lh = (self.height / scale).max(1);
                                        eprintln!(
                                            "xnu-wayland-display: zero-copy IOSurface + wp_viewporter active (surf={} {}x{} -> {}x{} logical)",
                                            df.surface_id, df.width, df.height, lw, lh
                                        );
                                        self.zero_copy_logged = true;
                                    }
                                } else {
                                    eprintln!(
                                        "xnu-wayland-display: zero-copy shm size mismatch for {}: flen={} min_len={}",
                                        df.path, flen, min_len
                                    );
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!("xnu-wayland-display: zero-copy open {} failed: {}", df.path, e);
                        }
                    }
                }
                if let (Some(viewport), Some((_, buf, w, h, _, _))) =
                    (&self.viewport, self.shm_surfaces.get(&df.surface_id))
                {
                    let scale = self.buffer_scale.max(1);
                    let logical_w = (self.width / scale).max(1);
                    let logical_h = (self.height / scale).max(1);
                    self.src_width = *w;
                    self.src_height = *h;
                    surface.set_buffer_scale(1);
                    viewport.set_destination(logical_w as i32, logical_h as i32);
                    surface.attach(Some(buf), 0, 0);
                    surface.damage_buffer(0, 0, *w as i32, *h as i32);
                    self.active_shm_surface = Some(df.surface_id);
                    self.direct_presented = true;
                    surface.frame(qh, surface.clone());
                    surface.commit();
                    self.frame_pending = true;
                    return;
                }
            } else if self.active_shm_surface.is_some() {
                if let Some(viewport) = &self.viewport {
                    let scale = self.buffer_scale.max(1);
                    let logical_w = (self.width / scale).max(1);
                    let logical_h = (self.height / scale).max(1);
                    viewport.set_destination(logical_w as i32, logical_h as i32);
                }
                surface.frame(qh, surface.clone());
                surface.commit();
                self.frame_pending = true;
                return;
            }
        }
        if let (Some(direct_buf), Some(viewport)) = (&self.direct_buf, &self.viewport) {
            let scale = self.buffer_scale.max(1);
            let logical_w = (self.width / scale).max(1);
            let logical_h = (self.height / scale).max(1);
            viewport.set_destination(logical_w as i32, logical_h as i32);
            let updated = self.source.poll_dirty() || !self.direct_presented;
            if updated {
                surface.attach(Some(direct_buf), 0, 0);
                surface.damage_buffer(0, 0, self.direct_size.0 as i32, self.direct_size.1 as i32);
                self.direct_presented = true;
            }
            surface.frame(qh, surface.clone());
            surface.commit();
            self.frame_pending = true;
            return;
        }

        let stride = self.width * 4;
        let needed = (stride * self.height) as usize;
        if self.pool.len() < needed * 2 {
            let _ = self.pool.resize(needed * 2);
        }

        let (buffer, canvas) = match self.pool.create_buffer(
            self.width as i32,
            self.height as i32,
            stride as i32,
            wl_shm::Format::Xrgb8888,
        ) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("xnu-wayland-display: create_buffer failed: {e}");
                return;
            }
        };

        let updated = self.source.fill_frame(self.width, self.height, stride, canvas);
        surface.set_buffer_scale(self.buffer_scale as i32);
        if updated || !self.direct_presented {
            if !updated {
                canvas.fill(0);
            }
            surface.damage_buffer(0, 0, self.width as i32, self.height as i32);
            let _ = buffer.attach_to(surface);
            self.direct_presented = true;
        }
        surface.frame(qh, surface.clone());
        surface.commit();
        self.frame_pending = true;
    }

    fn emit_input(&self, mut ev: InputEvent) {
        match ev.kind {
            InputKind::TouchDown
            | InputKind::TouchMotion
            | InputKind::TouchUp
            | InputKind::PointerMove
            | InputKind::PointerButton => {
                let s = self.buffer_scale.max(1) as i32;
                let bx = ev.x * s;
                let by = ev.y * s;
                let (draw_w, draw_h, off_x, off_y) = fit_rect(self.src_width, self.src_height, self.width, self.height);
                if draw_w > 0 && draw_h > 0 {
                    let rx = (bx - off_x as i32).clamp(0, draw_w as i32 - 1);
                    let ry = (by - off_y as i32).clamp(0, draw_h as i32 - 1);
                    ev.x = ((rx as i64 * self.src_width as i64) / draw_w as i64) as i32;
                    ev.y = ((ry as i64 * self.src_height as i64) / draw_h as i64) as i32;
                }
            }
            _ => {}
        }
        if let Some(sink) = &self.input_sink {
            if let Ok(mut f) = sink.lock() {
                f(ev);
            }
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        self.frame_pending = false;
        self.draw(qh);
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: wl_output::WlOutput) {}
    fn update_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: wl_output::WlOutput) {}
}

impl WindowHandler for App {
    fn request_close(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _window: &Window) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _window: &Window,
        configure: WindowConfigure,
        _serial: u32,
    ) {
        if let (Some(w), Some(h)) = configure.new_size {
            let s = self.buffer_scale.max(1);
            self.width = (w.get() * s).max(64);
            self.height = (h.get() * s).max(64);
        }
        let first = !self.configured;
        self.configured = true;
        if first || !self.frame_pending {
            self.draw(qh);
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            let _ = self.seat_state.get_keyboard(qh, &seat, None);
        }
        if capability == Capability::Pointer {
            let _ = self.seat_state.get_pointer(qh, &seat);
        }
        if capability == Capability::Touch {
            let _ = self.seat_state.get_touch(qh, &seat);
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        _capability: Capability,
    ) {
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.emit_input(InputEvent {
            kind: InputKind::Key,
            flags: 1,
            id: event.raw_code,
            x: 0,
            y: 0,
            value: 1,
            extra: event.keysym.raw(),
        });
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.emit_input(InputEvent {
            kind: InputKind::Key,
            flags: 0,
            id: event.raw_code,
            x: 0,
            y: 0,
            value: 0,
            extra: event.keysym.raw(),
        });
    }

    fn repeat_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        _event: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        _modifiers: Modifiers,
        _raw_modifiers: RawModifiers,
        _layout: u32,
    ) {
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for ev in events {
            let (px, py) = (ev.position.0 as i32, ev.position.1 as i32);
            self.pointer_pos = (px, py);
            match ev.kind {
                PointerEventKind::Motion { .. } => self.emit_input(InputEvent {
                    kind: InputKind::PointerMove,
                    flags: 0,
                    id: 0,
                    x: px,
                    y: py,
                    value: 0,
                    extra: 0,
                }),
                PointerEventKind::Press { button, .. } => {
                    self.pointer_pressed = Some(button);
                    self.emit_input(InputEvent {
                        kind: InputKind::PointerButton,
                        flags: 1,
                        id: button,
                        x: px,
                        y: py,
                        value: 1,
                        extra: 0,
                    });
                }
                PointerEventKind::Release { button, .. } => {
                    self.pointer_pressed = None;
                    self.emit_input(InputEvent {
                        kind: InputKind::PointerButton,
                        flags: 0,
                        id: button,
                        x: px,
                        y: py,
                        value: 0,
                        extra: 0,
                    });
                }
                PointerEventKind::Leave { .. } => {
                    if let Some(button) = self.pointer_pressed.take() {
                        self.emit_input(InputEvent {
                            kind: InputKind::PointerButton,
                            flags: 0,
                            id: button,
                            x: px,
                            y: py,
                            value: 0,
                            extra: 0,
                        });
                    }
                }
                PointerEventKind::Axis { vertical, horizontal, .. } => {
                    let dy = (vertical.absolute * 10.0) as i32;
                    let dx = (horizontal.absolute * 10.0) as i32;
                    self.emit_input(InputEvent {
                        kind: InputKind::PointerScroll,
                        flags: 0,
                        id: 0,
                        x: dx,
                        y: dy,
                        value: 0,
                        extra: 0,
                    });
                }
                _ => {}
            }
        }
    }
}

impl TouchHandler for App {
    fn down(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _serial: u32,
        _time: u32,
        _surface: wl_surface::WlSurface,
        id: i32,
        position: (f64, f64),
    ) {
        let pos = (position.0 as i32, position.1 as i32);
        self.active_touches.insert(id, pos);
        self.emit_input(InputEvent {
            kind: InputKind::TouchDown,
            flags: 0,
            id: id as u32,
            x: pos.0,
            y: pos.1,
            value: 1,
            extra: 0,
        });
    }

    fn up(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _serial: u32,
        _time: u32,
        id: i32,
    ) {
        let (x, y) = self.active_touches.remove(&id).unwrap_or((0, 0));
        self.emit_input(InputEvent {
            kind: InputKind::TouchUp,
            flags: 0,
            id: id as u32,
            x,
            y,
            value: 0,
            extra: 0,
        });
    }

    fn motion(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _time: u32,
        id: i32,
        position: (f64, f64),
    ) {
        let pos = (position.0 as i32, position.1 as i32);
        self.active_touches.insert(id, pos);
        self.emit_input(InputEvent {
            kind: InputKind::TouchMotion,
            flags: 0,
            id: id as u32,
            x: pos.0,
            y: pos.1,
            value: 0,
            extra: 0,
        });
    }

    fn shape(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _id: i32,
        _major: f64,
        _minor: f64,
    ) {
    }

    fn orientation(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _id: i32,
        _orientation: f64,
    ) {
    }

    fn cancel(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _touch: &wl_touch::WlTouch) {
        let touches: Vec<(i32, (i32, i32))> = self.active_touches.drain().collect();
        for (id, (x, y)) in touches {
            self.emit_input(InputEvent {
                kind: InputKind::TouchUp,
                flags: 0,
                id: id as u32,
                x,
                y,
                value: 0,
                extra: 0,
            });
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_keyboard!(App);
delegate_pointer!(App);
delegate_touch!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);
delegate_registry!(App);
delegate_noop!(App: ignore WpViewporter);
delegate_noop!(App: ignore WpViewport);
delegate_noop!(App: ignore ZwpLinuxDmabufV1);
delegate_noop!(App: ignore ZwpLinuxBufferParamsV1);
delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_buffer::WlBuffer);

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

#[allow(clippy::too_many_arguments)]
pub fn run_wayland_window(
    title: &str,
    width: u32,
    height: u32,
    src_width: u32,
    src_height: u32,
    buffer_scale: u32,
    floating: bool,
    fullscreen: bool,
    source: Box<dyn FrameSource>,
    input_sink: Option<InputSink>,
    max_seconds: Option<u64>,
) -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh)?;
    let xdg_shell = XdgShell::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;
    let pool = SlotPool::new((width * height * 4 * 2) as usize, &shm)?;

    let surface = compositor.create_surface(&qh);
    let window = xdg_shell.create_window(surface, WindowDecorations::RequestServer, &qh);
    window.set_title(title);
    window.set_app_id("org.xnu_userspaces.display");
    let scale = buffer_scale.max(1);
    let logical_w = (width / scale).max(64);
    let logical_h = (height / scale).max(64);

    let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();
    let dmabuf = globals.bind::<ZwpLinuxDmabufV1, _, _>(&qh, 3..=4, ()).ok();
    let (viewport, direct_pool, direct_buf, direct_size) = if let (Some(vp), Some((fd, mem_len, sw, sh, sstride))) =
        (&viewporter, source.direct_shm())
    {
        let v = vp.get_viewport(window.wl_surface(), &qh, ());
        let dp = shm
            .wl_shm()
            .create_pool(unsafe { BorrowedFd::borrow_raw(fd) }, mem_len as i32, &qh, ());
        let db = dp.create_buffer(0, sw as i32, sh as i32, sstride as i32, wl_shm::Format::Xrgb8888, &qh, ());
        eprintln!(
            "xnu-wayland-display: zero-copy shm + wp_viewporter active ({sw}x{sh} -> {logical_w}x{logical_h} logical)"
        );
        (Some(v), Some(dp), Some(db), (sw, sh))
    } else {
        (None, None, None, (0, 0))
    };

    window.set_min_size(Some((logical_w, logical_h)));
    if floating || scale > 1 {
        window.set_max_size(Some((logical_w, logical_h)));
    }
    if fullscreen {
        window.set_fullscreen(None);
    }
    window.commit();

    let mut app = App {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        pool,
        viewporter,
        viewport,
        dmabuf,
        _direct_pool: direct_pool,
        direct_buf,
        direct_size,
        direct_presented: false,
        shm_surfaces: HashMap::new(),
        dmabuf_surfaces: HashMap::new(),
        active_shm_surface: None,
        zero_copy_logged: false,
        dmabuf_logged: false,
        window,
        width,
        height,
        src_width,
        src_height,
        buffer_scale: scale,
        configured: false,
        exit: false,
        frame_pending: false,
        source,
        input_sink,
        pointer_pos: (0, 0),
        pointer_pressed: None,
        active_touches: HashMap::new(),
    };

    let start = std::time::Instant::now();
    while !app.exit {
        event_queue.blocking_dispatch(&mut app)?;
        if let Some(limit) = max_seconds {
            if start.elapsed().as_secs() >= limit {
                break;
            }
        }
    }
    Ok(())
}
