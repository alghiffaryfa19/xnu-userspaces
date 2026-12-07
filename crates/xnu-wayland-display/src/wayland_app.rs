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
use std::sync::{Arc, Mutex};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
    Connection, QueueHandle,
};

pub trait FrameSource: Send {
    /// Fill `dst` (width * height * 4 bytes, XRGB8888 / BGRX8888 little-endian) with the next frame.
    /// Returns `true` if `dst` was updated and should be committed.
    fn fill_frame(&mut self, width: u32, height: u32, stride: u32, dst: &mut [u8]) -> bool;
}

pub type InputSink = Arc<Mutex<Box<dyn FnMut(InputEvent) + Send>>>;

struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    window: Window,
    width: u32,
    height: u32,
    configured: bool,
    exit: bool,
    frame_pending: bool,
    source: Box<dyn FrameSource>,
    input_sink: Option<InputSink>,
    pointer_pos: (i32, i32),
}

impl App {
    fn draw(&mut self, qh: &QueueHandle<Self>) {
        if !self.configured || self.exit {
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
        let surface = self.window.wl_surface();
        if updated {
            surface.damage_buffer(0, 0, self.width as i32, self.height as i32);
        }
        surface.frame(qh, surface.clone());
        let _ = buffer.attach_to(surface);
        surface.commit();
        self.frame_pending = true;
    }

    fn emit_input(&self, ev: InputEvent) {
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
            self.width = w.get().max(64);
            self.height = h.get().max(64);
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
                PointerEventKind::Press { button, .. } => self.emit_input(InputEvent {
                    kind: InputKind::PointerButton,
                    flags: 1,
                    id: button,
                    x: px,
                    y: py,
                    value: 1,
                    extra: 0,
                }),
                PointerEventKind::Release { button, .. } => self.emit_input(InputEvent {
                    kind: InputKind::PointerButton,
                    flags: 0,
                    id: button,
                    x: px,
                    y: py,
                    value: 0,
                    extra: 0,
                }),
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
        self.emit_input(InputEvent {
            kind: InputKind::TouchDown,
            flags: 0,
            id: id as u32,
            x: position.0 as i32,
            y: position.1 as i32,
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
        self.emit_input(InputEvent {
            kind: InputKind::TouchUp,
            flags: 0,
            id: id as u32,
            x: 0,
            y: 0,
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
        self.emit_input(InputEvent {
            kind: InputKind::TouchMotion,
            flags: 0,
            id: id as u32,
            x: position.0 as i32,
            y: position.1 as i32,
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

    fn cancel(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _touch: &wl_touch::WlTouch) {}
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

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

pub fn run_wayland_window(
    title: &str,
    width: u32,
    height: u32,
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
    window.set_min_size(Some((320, 240)));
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
        window,
        width,
        height,
        configured: false,
        exit: false,
        frame_pending: false,
        source,
        input_sink,
        pointer_pos: (0, 0),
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
