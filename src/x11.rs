//! Minimal CPU-only X11 backend using `x11rb` + MIT-SHM (with PutImage
//! fallback). Renders ARGB8888 pixels directly into a shared segment when the
//! X server supports it, centers a borderless override-redirect window and
//! maps core X11 keyboard/pointer events to `rterm`'s normalized input.

use crate::cli::FormatChoice;
use crate::grid::{Cell, Grid};
use crate::input::{InputEvent, Key, Modifiers};
use crate::mouse::{MouseButton, MouseEventKind};
use crate::render::Renderer;
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr;
use x11rb::CURRENT_TIME;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event;
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux,
    EventMask, ImageFormat, InputFocus, KeyButMask, PropMode, StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// Ask the X server to stop synthesizing release/press pairs for repeating
/// keys. `rterm` repeats keys in the host so both backends share timing and
/// `--key-repeat 0` can disable repeat without changing global X settings.
fn enable_detectable_auto_repeat(conn: &RustConnection) {
    let Ok(use_ext) = conn.xkb_use_extension(1, 0) else {
        return;
    };
    if use_ext.reply().is_err() {
        return;
    }
    let flag = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
    let none = xkb::BoolCtrl::from(0u32);
    if let Ok(cookie) =
        conn.xkb_per_client_flags(xkb::ID::USE_CORE_KBD.into(), flag, flag, none, none, none)
    {
        let _ = cookie.reply();
    }
}

struct KeyMap {
    min_keycode: u8,
    per_keycode: usize,
    keysyms: Vec<u32>,
}

impl KeyMap {
    fn load(conn: &RustConnection) -> Result<Self, String> {
        let (min_keycode, max_keycode) = {
            let setup = conn.setup();
            (setup.min_keycode, setup.max_keycode)
        };
        let count = max_keycode.saturating_sub(min_keycode).saturating_add(1);
        let reply = conn
            .get_keyboard_mapping(min_keycode, count)
            .map_err(|err| format!("X11 keyboard mapping request failed: {err}"))?
            .reply()
            .map_err(|err| format!("X11 keyboard mapping reply failed: {err}"))?;
        Ok(Self {
            min_keycode,
            per_keycode: reply.keysyms_per_keycode as usize,
            keysyms: reply.keysyms,
        })
    }

    fn lookup(&self, keycode: u8, state: KeyButMask) -> Option<(Key, Modifiers)> {
        if keycode < self.min_keycode || self.per_keycode == 0 {
            return None;
        }
        let index = keycode as usize - self.min_keycode as usize;
        let base = index.checked_mul(self.per_keycode)?;
        if base + self.per_keycode > self.keysyms.len() {
            return None;
        }
        let shift = state.contains(KeyButMask::SHIFT);
        let altgr = state.contains(KeyButMask::MOD5);
        let level = if altgr && self.per_keycode >= 4 {
            2 + usize::from(shift)
        } else if shift && self.per_keycode >= 2 {
            1
        } else {
            0
        };
        let keysym = self.keysyms[base + level];
        let mods = Modifiers::new(
            state.contains(KeyButMask::CONTROL),
            state.contains(KeyButMask::MOD1),
            shift,
        );
        keysym_to_key(keysym, mods).map(|key| (key, mods))
    }
}

fn keysym_to_key(keysym: u32, mods: Modifiers) -> Option<Key> {
    let key = match keysym {
        0xff0d | 0xff8d => Key::Enter,
        0xff1b => Key::Escape,
        0xff08 => Key::Backspace,
        0xff09 => {
            if mods.shift {
                Key::BackTab
            } else {
                Key::Tab
            }
        }
        0xfe20 => Key::BackTab,
        0xff51 => Key::Left,
        0xff52 => Key::Up,
        0xff53 => Key::Right,
        0xff54 => Key::Down,
        0xff50 => Key::Home,
        0xff57 => Key::End,
        0xff63 => Key::Insert,
        0xffff => Key::Delete,
        0xff55 => Key::PageUp,
        0xff56 => Key::PageDown,
        0xffbe..=0xffc9 => Key::F((keysym - 0xffbe + 1) as u8),
        _ => {
            let cp = if (0x20..=0x7e).contains(&keysym) || (0xa0..=0xff).contains(&keysym) {
                keysym
            } else if (0x0100_0000..=0x0110_ffff).contains(&keysym) {
                keysym - 0x0100_0000
            } else {
                return None;
            };
            Key::Char(char::from_u32(cp)?)
        }
    };
    Some(key)
}

enum PixelBuffer {
    Shm {
        ptr: *mut u32,
        len: usize,
        shmid: libc::c_int,
        seg: shm::Seg,
    },
    Local(Vec<u32>),
}

impl PixelBuffer {
    fn destroy(&self, conn: &RustConnection) {
        if let Self::Shm {
            ptr,
            len,
            shmid,
            seg,
        } = self
        {
            let _ = conn.shm_detach(*seg);
            let _ = conn.flush();
            // SAFETY: the mapping was created by shmat and is no longer used.
            unsafe {
                libc::shmdt(ptr.cast());
                libc::shmctl(*shmid, libc::IPC_RMID, ptr::null_mut());
            }
            let _ = len;
        }
    }

    fn as_mut_slice(&mut self) -> &mut [u32] {
        match self {
            Self::Shm { ptr, len, .. } => {
                // SAFETY: the mapping is live for the lifetime of the backend
                // and exclusively used by the renderer between attach/put_image.
                unsafe { std::slice::from_raw_parts_mut(*ptr, *len) }
            }
            Self::Local(pixels) => pixels.as_mut_slice(),
        }
    }

    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Shm { ptr, len, .. } => {
                // SAFETY: valid live mapping of `len` u32 pixels.
                unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len * 4) }
            }
            Self::Local(pixels) => {
                // SAFETY: u32 slice viewed as bytes; length is exact.
                unsafe {
                    std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), pixels.len() * 4)
                }
            }
        }
    }
}

pub struct Backend {
    conn: RustConnection,
    window: xproto::Window,
    gc: xproto::Gcontext,
    root: xproto::Window,
    depth: u8,
    width: usize,
    height: usize,
    renderer: Renderer,
    cols: usize,
    rows: usize,
    normal_window: bool,
    pending_resize: Option<(u16, u16)>,
    buffer: PixelBuffer,
    keymap: KeyMap,
    pressed_keys: HashMap<u8, Key>,
    pending_input: Vec<InputEvent>,
    previous_cells: Vec<Cell>,
    previous_cursor: (usize, usize),
    previous_cursor_visible: bool,
    has_previous: bool,
    redraw: bool,
    should_close: bool,
    configured: bool,
}

impl Backend {
    pub fn connect(
        font: Option<&Path>,
        font_px: Option<f32>,
        forced_scale: Option<u32>,
        cols: usize,
        rows: usize,
        format_choice: FormatChoice,
        normal_window: bool,
    ) -> Result<Self, String> {
        if format_choice == FormatChoice::Rgb565 {
            return Err("RGB565 format is only supported by the Wayland backend".to_string());
        }
        let (conn, screen_num) =
            x11rb::connect(None).map_err(|err| format!("failed to connect to X11: {err}"))?;
        enable_detectable_auto_repeat(&conn);

        let (root, depth, screen_width, screen_height, min_keycode) = {
            let setup = conn.setup();
            let screen = &setup.roots[screen_num];
            (
                screen.root,
                screen.root_depth,
                screen.width_in_pixels,
                screen.height_in_pixels,
                setup.min_keycode,
            )
        };
        let _ = min_keycode;
        if depth != 24 && depth != 32 {
            return Err(format!(
                "unsupported X11 root depth {depth} (expected 24 or 32)"
            ));
        }

        let scale = forced_scale.unwrap_or(1).max(1);
        let renderer = Renderer::load_with_font_px(font, scale, font_px)?;
        let (width, height) = renderer.buffer_size(cols, rows);
        let (cell_w, cell_h) = renderer.cell_size();
        if width > u16::MAX as usize || height > u16::MAX as usize {
            return Err("X11 window exceeds 65535 pixels".to_string());
        }
        let keymap = KeyMap::load(&conn)?;

        let window = conn
            .generate_id()
            .map_err(|err| format!("X11 window id failed: {err}"))?;
        let gc = conn
            .generate_id()
            .map_err(|err| format!("X11 gc id failed: {err}"))?;
        let x = ((screen_width as i32 - width as i32) / 2).max(0) as i16;
        let y = ((screen_height as i32 - height as i32) / 2).max(0) as i16;
        let event_mask = EventMask::EXPOSURE
            | EventMask::STRUCTURE_NOTIFY
            | EventMask::KEY_PRESS
            | EventMask::KEY_RELEASE
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::FOCUS_CHANGE
            | EventMask::ENTER_WINDOW
            | EventMask::LEAVE_WINDOW;
        let aux = CreateWindowAux::new()
            .background_pixel(0)
            .event_mask(event_mask)
            .override_redirect(u32::from(!normal_window));
        conn.create_window(
            depth,
            window,
            root,
            x,
            y,
            width as u16,
            height as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &aux,
        )
        .map_err(|err| format!("X11 create_window failed: {err}"))?;
        conn.create_gc(
            gc,
            window,
            &CreateGCAux::new().foreground(0x00ff_ffff).background(0),
        )
        .map_err(|err| format!("X11 create_gc failed: {err}"))?;

        set_window_properties(&conn, window)?;
        if normal_window {
            set_cell_size_hints(&conn, window, cell_w, cell_h)?;
        }
        conn.map_window(window)
            .map_err(|err| format!("X11 map_window failed: {err}"))?;
        if !normal_window {
            conn.configure_window(
                window,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )
            .map_err(|err| format!("X11 configure_window failed: {err}"))?;
        }
        conn.set_input_focus(InputFocus::PARENT, window, CURRENT_TIME)
            .map_err(|err| format!("X11 set_input_focus failed: {err}"))?;
        conn.flush()
            .map_err(|err| format!("X11 flush failed: {err}"))?;

        let buffer = create_pixel_buffer(&conn, width, height)?;

        Ok(Self {
            conn,
            window,
            gc,
            root,
            depth,
            width,
            height,
            renderer,
            cols,
            rows,
            normal_window,
            pending_resize: None,
            buffer,
            keymap,
            pressed_keys: HashMap::new(),
            pending_input: Vec::with_capacity(16),
            previous_cells: Vec::new(),
            previous_cursor: (0, 0),
            previous_cursor_visible: false,
            has_previous: false,
            redraw: true,
            should_close: false,
            configured: true,
        })
    }

    pub fn poll_fd(&self) -> libc::c_int {
        self.conn.stream().as_raw_fd()
    }

    pub fn dispatch_pending(&mut self) -> Result<(), String> {
        while let Some(event) = self
            .conn
            .poll_for_event()
            .map_err(|err| format!("X11 event read failed: {err}"))?
        {
            self.handle_event(event);
        }
        Ok(())
    }

    pub fn read_events(&mut self) -> Result<(), String> {
        Ok(())
    }

    pub fn flush(&self) -> Result<(), String> {
        self.conn
            .flush()
            .map_err(|err| format!("X11 flush failed: {err}"))
    }

    pub fn drain_input_into(&mut self, out: &mut Vec<InputEvent>) {
        out.clear();
        out.append(&mut self.pending_input);
    }

    pub fn take_resize(&mut self) -> Option<(u16, u16)> {
        self.pending_resize.take()
    }

    pub fn is_configured(&self) -> bool {
        self.configured
    }

    pub fn should_close(&self) -> bool {
        self.should_close
    }

    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.redraw)
    }

    pub fn request_redraw(&mut self) {
        self.redraw = true;
    }

    pub fn format_name(&self) -> &'static str {
        "argb8888"
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Expose(event) => {
                if event.count == 0 {
                    self.redraw = true;
                }
            }
            Event::ConfigureNotify(event) => {
                if !self.normal_window
                    || event.event != self.window
                    || event.width == 0
                    || event.height == 0
                {
                    return;
                }
                let (cell_w, cell_h) = self.renderer.cell_size();
                let cols = (event.width as usize / cell_w.max(1)).clamp(1, u16::MAX as usize);
                let rows = (event.height as usize / cell_h.max(1)).clamp(1, u16::MAX as usize);
                if cols != self.cols || rows != self.rows {
                    self.cols = cols;
                    self.rows = rows;
                    self.pending_resize = Some((cols as u16, rows as u16));
                    self.redraw = true;
                }
            }
            Event::KeyPress(event) => {
                if event.event == self.window {
                    if let Some((key, mods)) = self.keymap.lookup(event.detail, event.state) {
                        self.pressed_keys.insert(event.detail, key);
                        self.pending_input.push(InputEvent::Key { key, mods });
                    }
                }
            }
            Event::KeyRelease(event) => {
                if event.event == self.window {
                    if let Some(key) = self.pressed_keys.remove(&event.detail) {
                        self.pending_input.push(InputEvent::KeyRelease { key });
                    }
                }
            }
            Event::FocusOut(_) => {
                for (_, key) in self.pressed_keys.drain() {
                    self.pending_input.push(InputEvent::KeyRelease { key });
                }
            }
            Event::FocusIn(_) => {}
            Event::ButtonPress(event) => {
                if event.event != self.window {
                    return;
                }
                let (x, y) = self.cell_at(event.event_x, event.event_y);
                match event.detail {
                    1 => self.pending_input.push(InputEvent::Mouse {
                        kind: MouseEventKind::Press,
                        button: MouseButton::Left,
                        x,
                        y,
                    }),
                    2 => self.pending_input.push(InputEvent::Mouse {
                        kind: MouseEventKind::Press,
                        button: MouseButton::Middle,
                        x,
                        y,
                    }),
                    3 => self.pending_input.push(InputEvent::Mouse {
                        kind: MouseEventKind::Press,
                        button: MouseButton::Right,
                        x,
                        y,
                    }),
                    4 => self.pending_input.push(InputEvent::Mouse {
                        kind: MouseEventKind::WheelUp,
                        button: MouseButton::None,
                        x,
                        y,
                    }),
                    5 => self.pending_input.push(InputEvent::Mouse {
                        kind: MouseEventKind::WheelDown,
                        button: MouseButton::None,
                        x,
                        y,
                    }),
                    _ => {}
                }
            }
            Event::ButtonRelease(event) => {
                if event.event != self.window {
                    return;
                }
                let button = match event.detail {
                    1 => MouseButton::Left,
                    2 => MouseButton::Middle,
                    3 => MouseButton::Right,
                    _ => return,
                };
                let (x, y) = self.cell_at(event.event_x, event.event_y);
                self.pending_input.push(InputEvent::Mouse {
                    kind: MouseEventKind::Release,
                    button,
                    x,
                    y,
                });
            }
            Event::MotionNotify(event) => {
                if event.event != self.window {
                    return;
                }
                let button = if event.state.contains(KeyButMask::BUTTON1) {
                    MouseButton::Left
                } else if event.state.contains(KeyButMask::BUTTON2) {
                    MouseButton::Middle
                } else if event.state.contains(KeyButMask::BUTTON3) {
                    MouseButton::Right
                } else {
                    MouseButton::None
                };
                let (x, y) = self.cell_at(event.event_x, event.event_y);
                self.pending_input.push(InputEvent::Mouse {
                    kind: MouseEventKind::Move,
                    button,
                    x,
                    y,
                });
            }
            Event::DestroyNotify(_) | Event::ClientMessage(_) => {
                self.should_close = true;
            }
            _ => {}
        }
    }

    fn cell_at(&self, x: i16, y: i16) -> (u16, u16) {
        let (cell_w, cell_h) = self.renderer.cell_size();
        let col = (x.max(0) as usize / cell_w).min(self.cols.saturating_sub(1));
        let row = (y.max(0) as usize / cell_h).min(self.rows.saturating_sub(1));
        (col as u16 + 1, row as u16 + 1)
    }

    pub fn present(&mut self, grid: &Grid, cursor_visible: bool) -> Result<bool, String> {
        self.redraw = false;
        let desired = self.renderer.buffer_size(self.cols, self.rows);
        if desired != (self.width, self.height) {
            let new_buffer = create_pixel_buffer(&self.conn, desired.0, desired.1)?;
            self.buffer.destroy(&self.conn);
            self.buffer = new_buffer;
            self.width = desired.0;
            self.height = desired.1;
            self.has_previous = false;
        }
        let previous = self.has_previous.then_some((
            self.previous_cells.as_slice(),
            self.previous_cursor,
            self.previous_cursor_visible,
        ));
        let mut rows = Vec::new();
        collect_dirty_rows(
            grid.cols(),
            grid.rows(),
            grid.cells(),
            grid.cursor(),
            cursor_visible,
            previous,
            &mut rows,
        );
        if rows.is_empty() {
            return Ok(true);
        }
        self.renderer.render_pixels_argb_rows(
            grid,
            cursor_visible,
            self.buffer.as_mut_slice(),
            self.width,
            self.height,
            Some(&rows),
        );
        match &self.buffer {
            PixelBuffer::Shm { seg, .. } => {
                let seg = *seg;
                let mut index = 0;
                while index < rows.len() {
                    let first = rows[index];
                    let mut end_index = index + 1;
                    let mut last = first + 1;
                    while end_index < rows.len() && rows[end_index] == last {
                        last += 1;
                        end_index += 1;
                    }
                    let (cell_w, cell_h) = self.renderer.cell_size();
                    let _ = cell_w;
                    let y = (first * cell_h) as u16;
                    let region_h = ((last - first) * cell_h) as u16;
                    self.conn
                        .shm_put_image(
                            self.window,
                            self.gc,
                            self.width as u16,
                            self.height as u16,
                            0,
                            y,
                            self.width as u16,
                            region_h,
                            0,
                            y as i16,
                            self.depth,
                            u8::from(ImageFormat::Z_PIXMAP),
                            false,
                            seg,
                            0,
                        )
                        .map_err(|err| format!("X11 shm_put_image failed: {err}"))?;
                    index = end_index;
                }
            }
            PixelBuffer::Local(_) => {
                conn_put_image(
                    &self.conn,
                    self.window,
                    self.gc,
                    self.width,
                    self.height,
                    self.depth,
                    self.buffer.as_bytes(),
                )?;
            }
        }
        self.conn
            .flush()
            .map_err(|err| format!("X11 flush failed: {err}"))?;

        self.previous_cells.clear();
        self.previous_cells.extend_from_slice(grid.cells());
        self.previous_cursor = grid.cursor();
        self.previous_cursor_visible = cursor_visible;
        self.has_previous = true;
        Ok(true)
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.buffer.destroy(&self.conn);
        let _ = self.conn.destroy_window(self.window);
        let _ = self.conn.free_gc(self.gc);
        let _ = self.conn.flush();
        let _ = self.root;
    }
}

fn set_window_properties(conn: &RustConnection, window: xproto::Window) -> Result<(), String> {
    conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        b"Roxi",
    )
    .map_err(|err| format!("X11 WM_NAME failed: {err}"))?;
    conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"roxi\0roxi\0",
    )
    .map_err(|err| format!("X11 WM_CLASS failed: {err}"))?;
    let net_wm_name = conn
        .intern_atom(false, b"_NET_WM_NAME")
        .map_err(|err| format!("X11 intern_atom failed: {err}"))?
        .reply()
        .map_err(|err| format!("X11 intern_atom reply failed: {err}"))?
        .atom;
    let utf8_string = conn
        .intern_atom(false, b"UTF8_STRING")
        .map_err(|err| format!("X11 intern_atom failed: {err}"))?
        .reply()
        .map_err(|err| format!("X11 intern_atom reply failed: {err}"))?
        .atom;
    conn.change_property8(PropMode::REPLACE, window, net_wm_name, utf8_string, b"Roxi")
        .map_err(|err| format!("X11 _NET_WM_NAME failed: {err}"))?;
    let wm_protocols = conn
        .intern_atom(false, b"WM_PROTOCOLS")
        .map_err(|err| format!("X11 intern_atom failed: {err}"))?
        .reply()
        .map_err(|err| format!("X11 intern_atom reply failed: {err}"))?
        .atom;
    let wm_delete_window = conn
        .intern_atom(false, b"WM_DELETE_WINDOW")
        .map_err(|err| format!("X11 intern_atom failed: {err}"))?
        .reply()
        .map_err(|err| format!("X11 intern_atom reply failed: {err}"))?
        .atom;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        wm_protocols,
        AtomEnum::ATOM,
        &[wm_delete_window],
    )
    .map_err(|err| format!("X11 WM_PROTOCOLS failed: {err}"))?;
    Ok(())
}

fn set_cell_size_hints(
    conn: &RustConnection,
    window: xproto::Window,
    cell_w: usize,
    cell_h: usize,
) -> Result<(), String> {
    let cell = (cell_w.max(1) as i32, cell_h.max(1) as i32);
    let hints = WmSizeHints {
        min_size: Some(cell),
        size_increment: Some(cell),
        base_size: Some((0, 0)),
        ..WmSizeHints::default()
    };
    hints
        .set_normal_hints(conn, window)
        .map_err(|err| format!("X11 WM_NORMAL_HINTS failed: {err}"))?;
    Ok(())
}

fn conn_put_image(
    conn: &RustConnection,
    window: xproto::Window,
    gc: xproto::Gcontext,
    width: usize,
    height: usize,
    depth: u8,
    bytes: &[u8],
) -> Result<(), String> {
    xproto::put_image(
        conn,
        ImageFormat::Z_PIXMAP,
        window,
        gc,
        width as u16,
        height as u16,
        0,
        0,
        0,
        depth,
        bytes,
    )
    .map_err(|err| format!("X11 put_image failed: {err}"))?;
    Ok(())
}

fn create_pixel_buffer(
    conn: &RustConnection,
    width: usize,
    height: usize,
) -> Result<PixelBuffer, String> {
    let pixels = width
        .checked_mul(height)
        .ok_or_else(|| "X11 buffer size overflow".to_string())?;
    let bytes = pixels
        .checked_mul(4)
        .ok_or_else(|| "X11 buffer byte size overflow".to_string())?;
    let has_shm = conn
        .extension_information(shm::X11_EXTENSION_NAME)
        .ok()
        .flatten()
        .is_some();
    if has_shm {
        if let Some(buffer) = try_shm_buffer(conn, pixels, bytes) {
            return Ok(buffer);
        }
    }
    Ok(PixelBuffer::Local(vec![0u32; pixels]))
}

fn try_shm_buffer(conn: &RustConnection, pixels: usize, bytes: usize) -> Option<PixelBuffer> {
    // SAFETY: SysV shared memory calls with a private key and checked size.
    let shmid = unsafe { libc::shmget(libc::IPC_PRIVATE, bytes, libc::IPC_CREAT | 0o600) };
    if shmid < 0 {
        return None;
    }
    // SAFETY: attaching the newly created private segment.
    let ptr = unsafe { libc::shmat(shmid, ptr::null(), 0) };
    if ptr == (-1isize as *mut libc::c_void) {
        // SAFETY: remove the segment we just created.
        unsafe { libc::shmctl(shmid, libc::IPC_RMID, ptr::null_mut()) };
        return None;
    }
    let seg = match conn.generate_id() {
        Ok(seg) => seg,
        Err(_) => {
            // SAFETY: undo our mapping/segment on failure.
            unsafe {
                libc::shmdt(ptr);
                libc::shmctl(shmid, libc::IPC_RMID, ptr::null_mut());
            }
            return None;
        }
    };
    if conn.shm_attach(seg, shmid as u32, false).is_err() {
        // SAFETY: undo our mapping/segment on failure.
        unsafe {
            libc::shmdt(ptr);
            libc::shmctl(shmid, libc::IPC_RMID, ptr::null_mut());
        }
        return None;
    }
    Some(PixelBuffer::Shm {
        ptr: ptr.cast::<u32>(),
        len: pixels,
        shmid,
        seg,
    })
}

#[allow(clippy::too_many_arguments)]
fn collect_dirty_rows(
    cols: usize,
    rows: usize,
    cells: &[Cell],
    cursor: (usize, usize),
    cursor_visible: bool,
    previous: Option<(&[Cell], (usize, usize), bool)>,
    out: &mut Vec<usize>,
) {
    out.clear();
    let Some((previous_cells, previous_cursor, previous_cursor_visible)) = previous else {
        out.extend(0..rows);
        return;
    };
    if previous_cells.len() != cols.saturating_mul(rows) || cells.len() != cols.saturating_mul(rows)
    {
        out.extend(0..rows);
        return;
    }
    let cursor_changed = cursor != previous_cursor || cursor_visible != previous_cursor_visible;
    for row in 0..rows {
        let start = row * cols;
        let end = start + cols;
        let cells_differ = cells[start..end] != previous_cells[start..end];
        let cursor_affects = cursor_changed
            && ((cursor_visible && cursor.0 == row)
                || (previous_cursor_visible && previous_cursor.0 == row));
        if cells_differ || cursor_affects {
            out.push(row);
        }
    }
}

impl crate::window::WindowBackend for Backend {
    fn poll_fd(&self) -> libc::c_int {
        Backend::poll_fd(self)
    }

    fn dispatch_pending(&mut self) -> Result<(), String> {
        Backend::dispatch_pending(self)
    }

    fn read_events(&mut self) -> Result<(), String> {
        Backend::read_events(self)
    }

    fn flush(&self) -> Result<(), String> {
        Backend::flush(self)
    }

    fn drain_input_into(&mut self, out: &mut Vec<InputEvent>) {
        Backend::drain_input_into(self, out)
    }

    fn take_resize(&mut self) -> Option<(u16, u16)> {
        Backend::take_resize(self)
    }

    fn is_configured(&self) -> bool {
        Backend::is_configured(self)
    }

    fn should_close(&self) -> bool {
        Backend::should_close(self)
    }

    fn take_redraw(&mut self) -> bool {
        Backend::take_redraw(self)
    }

    fn request_redraw(&mut self) {
        Backend::request_redraw(self);
    }

    fn present(&mut self, grid: &Grid, cursor_visible: bool) -> Result<bool, String> {
        Backend::present(self, grid, cursor_visible)
    }

    fn format_name(&self) -> &'static str {
        Backend::format_name(self)
    }
}
