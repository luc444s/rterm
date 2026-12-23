//! Minimal CPU-only Wayland backend using `wl_shm` and xdg-shell.
//!
//! The surface is painted from a software ARGB8888 buffer backed by a
//! `memfd`. Keyboard input is translated with `xkbcommon` and mouse input is
//! mapped to terminal cells; both are emitted as [`InputEvent`]s for the host
//! to encode with `rterm::input` / `rterm::mouse`.

use crate::cli::FormatChoice;
use crate::grid::{Cell, Grid};
pub use crate::input::InputEvent;
use crate::render::Renderer;
use crate::wayland_input::{Geometry, InputState};
use crate::window_layout::{CSD_TITLEBAR_H, app_id, grid_for_surface, surface_size, title};
use std::env;
use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::ptr;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BufferFormat {
    Argb8888,
    Rgb565,
}

impl BufferFormat {
    const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Argb8888 => 4,
            Self::Rgb565 => 2,
        }
    }

    const fn wayland(self) -> wl_shm::Format {
        match self {
            Self::Argb8888 => wl_shm::Format::Argb8888,
            Self::Rgb565 => wl_shm::Format::Rgb565,
        }
    }
}

struct ShmBuffer {
    buffer: wl_buffer::WlBuffer,
    ptr: *mut libc::c_void,
    len: usize,
    width: usize,
    height: usize,
    id: usize,
    format: BufferFormat,
    busy: bool,
    _fd: OwnedFd,
}

impl ShmBuffer {
    fn new(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<State>,
        id: usize,
        width: usize,
        height: usize,
        format: BufferFormat,
    ) -> Result<Self, String> {
        let stride = width * format.bytes_per_pixel();
        let len = stride
            .checked_mul(height)
            .ok_or_else(|| "buffer size overflow".to_string())?;
        let name = CString::new("rterm-shm").map_err(|_| "invalid memfd name".to_string())?;
        let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(format!(
                "memfd_create failed: {}",
                io::Error::last_os_error()
            ));
        }
        if unsafe { libc::ftruncate(fd, len as libc::off_t) } < 0 {
            let err = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(format!("ftruncate failed: {err}"));
        }
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            let err = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(format!("mmap failed: {err}"));
        }
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        let pool = shm.create_pool(owned.as_fd(), len as i32, qh, ());
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            format.wayland(),
            qh,
            id,
        );
        pool.destroy();
        Ok(Self {
            buffer,
            ptr,
            len,
            width,
            height,
            id,
            format,
            busy: false,
            _fd: owned,
        })
    }
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            unsafe {
                libc::munmap(self.ptr, self.len);
            }
        }
    }
}

pub(crate) struct State {
    forced_scale: Option<u32>,
    detected_scale: u32,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    activation: Option<xdg_activation_v1::XdgActivationV1>,
    activation_token: Option<String>,
    decoration_manager: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    _toplevel_decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
    requested_size: Option<(i32, i32)>,
    pub(crate) seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    _outputs: Vec<wl_output::WlOutput>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    pub(crate) xdg_toplevel: Option<xdg_toplevel::XdgToplevel>,
    configured: bool,
    redraw: bool,
    pub(crate) should_close: bool,
    pub(crate) maximized: bool,
    buffer: Option<ShmBuffer>,
    next_buffer_id: usize,
    advertised_argb8888: bool,
    advertised_rgb565: bool,
    pub(crate) input: InputState,
}

impl State {
    fn new(forced_scale: Option<u32>) -> Self {
        Self {
            forced_scale,
            detected_scale: 1,
            compositor: None,
            shm: None,
            wm_base: None,
            activation: None,
            activation_token: None,
            decoration_manager: None,
            _toplevel_decoration: None,
            requested_size: None,
            seat: None,
            pointer: None,
            keyboard: None,
            _outputs: Vec::new(),
            surface: None,
            xdg_surface: None,
            xdg_toplevel: None,
            configured: false,
            redraw: true,
            should_close: false,
            maximized: false,
            buffer: None,
            next_buffer_id: 0,
            advertised_argb8888: false,
            advertised_rgb565: false,
            input: InputState::new(),
        }
    }
}

pub struct Backend {
    _connection: Connection,
    queue: EventQueue<State>,
    state: State,
    renderer: Renderer,
    cols: usize,
    rows: usize,
    format: BufferFormat,
    normal_window: bool,
    pending_resize: Option<(u16, u16)>,
    previous_cells: Vec<Cell>,
    previous_cursor: (usize, usize),
    previous_cursor_visible: bool,
    has_previous: bool,
    dirty_rows: Vec<usize>,
    pending_activation: Option<(xdg_activation_v1::XdgActivationV1, String)>,
    activated: bool,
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
        let connection = connect_wayland()?;
        let mut queue = connection.new_event_queue::<State>();
        let qh = queue.handle();
        let display = connection.display();
        let mut state = State::new(forced_scale);
        display.get_registry(&qh, ());
        queue
            .roundtrip(&mut state)
            .map_err(|err| format!("Wayland registry roundtrip failed: {err}"))?;
        queue
            .roundtrip(&mut state)
            .map_err(|err| format!("Wayland initial roundtrip failed: {err}"))?;

        let compositor = state
            .compositor
            .clone()
            .ok_or_else(|| "Wayland compositor does not advertise wl_compositor".to_string())?;
        if state.shm.is_none() {
            return Err("Wayland compositor does not advertise wl_shm".to_string());
        }
        let wm_base = state
            .wm_base
            .clone()
            .ok_or_else(|| "Wayland compositor does not advertise xdg_wm_base".to_string())?;

        let format = match format_choice {
            FormatChoice::Auto => {
                if state.advertised_rgb565 {
                    BufferFormat::Rgb565
                } else if state.advertised_argb8888 {
                    BufferFormat::Argb8888
                } else {
                    return Err("wl_shm does not advertise ARGB8888 or RGB565".to_string());
                }
            }
            FormatChoice::Rgb565 => {
                if !state.advertised_rgb565 {
                    return Err("compositor does not advertise wl_shm RGB565".to_string());
                }
                BufferFormat::Rgb565
            }
            FormatChoice::Argb8888 => {
                if !state.advertised_argb8888 {
                    return Err("compositor does not advertise wl_shm ARGB8888".to_string());
                }
                BufferFormat::Argb8888
            }
        };

        let scale = forced_scale
            .unwrap_or_else(|| state.detected_scale.max(1))
            .max(1);
        let renderer = Renderer::load_with_font_px(font, scale, font_px)?;

        let surface = compositor.create_surface(&qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
        let xdg_toplevel = xdg_surface.get_toplevel(&qh, ());
        xdg_toplevel.set_title(title(normal_window).into());
        xdg_toplevel.set_app_id(app_id(normal_window).into());
        if let Some(manager) = &state.decoration_manager {
            let decoration = manager.get_toplevel_decoration(&xdg_toplevel, &qh, ());
            decoration.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
            state._toplevel_decoration = Some(decoration);
        }

        let (cell_w, cell_h) = renderer.logical_cell_size();
        let titlebar_h = if normal_window { CSD_TITLEBAR_H } else { 0 };
        state.input.geometry = Geometry {
            cols,
            rows,
            cell_w,
            cell_h,
            titlebar_h,
        };
        let (win_w, win_h) = surface_size(cols, rows, cell_w, cell_h, titlebar_h);
        xdg_surface.set_window_geometry(0, 0, win_w as i32, win_h as i32);

        let token_proxy = state.activation.as_ref().map(|activation| {
            let token = activation.get_activation_token(&qh, ());
            token.set_surface(&surface);
            token.set_app_id(app_id(normal_window).to_owned());
            token.commit();
            token
        });

        surface.commit();
        state.surface = Some(surface);
        state.xdg_surface = Some(xdg_surface);
        state.xdg_toplevel = Some(xdg_toplevel);

        queue
            .roundtrip(&mut state)
            .map_err(|err| format!("Wayland configure roundtrip failed: {err}"))?;

        let pending_activation = match (
            state.activation.clone(),
            state.activation_token.take(),
            token_proxy,
        ) {
            (Some(activation), Some(token), Some(_proxy)) => Some((activation, token)),
            _ => None,
        };

        Ok(Self {
            _connection: connection,
            queue,
            state,
            renderer,
            cols,
            rows,
            format,
            normal_window,
            pending_resize: None,
            previous_cells: Vec::new(),
            previous_cursor: (0, 0),
            previous_cursor_visible: false,
            has_previous: false,
            dirty_rows: Vec::with_capacity(rows),
            pending_activation,
            activated: false,
        })
    }

    pub fn poll_fd(&self) -> libc::c_int {
        self.queue.as_fd().as_raw_fd()
    }

    pub fn dispatch_pending(&mut self) -> Result<(), String> {
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|err| format!("Wayland dispatch failed: {err}"))?;
        self.sync_scale();
        self.sync_size();
        Ok(())
    }

    pub fn take_resize(&mut self) -> Option<(u16, u16)> {
        self.pending_resize.take()
    }

    fn sync_size(&mut self) {
        let Some((width, height)) = self.state.requested_size.take() else {
            return;
        };
        let (cell_w, cell_h) = self.renderer.logical_cell_size();
        let titlebar_h = self.titlebar_logical_h();
        let (cols, rows) = grid_for_surface(
            width.max(0) as usize,
            height.max(0) as usize,
            cell_w,
            cell_h,
            titlebar_h,
        );
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.state.input.geometry.cols = cols;
        self.state.input.geometry.rows = rows;
        self.state.input.geometry.titlebar_h = titlebar_h;
        if let Some(surface) = &self.state.xdg_surface {
            let (win_w, win_h) = surface_size(cols, rows, cell_w, cell_h, titlebar_h);
            surface.set_window_geometry(0, 0, win_w as i32, win_h as i32);
        }
        self.pending_resize = Some((cols as u16, rows as u16));
        self.state.redraw = true;
    }

    fn titlebar_logical_h(&self) -> usize {
        if self.normal_window {
            CSD_TITLEBAR_H
        } else {
            0
        }
    }

    fn titlebar_px(&self) -> usize {
        self.titlebar_logical_h() * self.renderer.scale() as usize
    }

    fn total_buffer_size(&self) -> (usize, usize) {
        let (width, height) = self.renderer.buffer_size(self.cols, self.rows);
        (width, height + self.titlebar_px())
    }

    pub fn read_events(&mut self) -> Result<(), String> {
        if let Some(guard) = self.queue.prepare_read() {
            guard
                .read()
                .map_err(|err| format!("Wayland read failed: {err}"))?;
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<(), String> {
        self.queue
            .flush()
            .map_err(|err| format!("Wayland flush failed: {err}"))
    }

    /// Move pending input events into `out` without deallocating either Vec.
    pub fn drain_input_into(&mut self, out: &mut Vec<InputEvent>) {
        out.clear();
        out.append(&mut self.state.input.pending_input);
    }

    pub fn format_name(&self) -> &'static str {
        match self.format {
            BufferFormat::Argb8888 => "argb8888",
            BufferFormat::Rgb565 => "rgb565",
        }
    }

    pub fn is_configured(&self) -> bool {
        self.state.configured
    }

    pub fn should_close(&self) -> bool {
        self.state.should_close
    }

    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.state.redraw)
    }

    pub fn request_redraw(&mut self) {
        self.state.redraw = true;
    }

    fn sync_scale(&mut self) {
        if self.state.forced_scale.is_none() {
            let detected = self.state.detected_scale.max(1);
            if detected != self.renderer.scale() {
                self.renderer.set_scale(detected);
                self.state.redraw = true;
            }
        }
        let (cell_w, cell_h) = self.renderer.logical_cell_size();
        if self.state.input.geometry.cell_w != cell_w || self.state.input.geometry.cell_h != cell_h
        {
            self.state.input.geometry.cell_w = cell_w;
            self.state.input.geometry.cell_h = cell_h;
            self.state.redraw = true;
        }
    }

    fn ensure_buffer(&mut self) -> Result<bool, String> {
        let desired = self.total_buffer_size();
        if let Some(buffer) = &self.state.buffer {
            if buffer.width == desired.0 && buffer.height == desired.1 {
                return Ok(true);
            }
            if buffer.busy {
                return Ok(false);
            }
        }
        self.state.buffer = None;
        let shm = self
            .state
            .shm
            .clone()
            .ok_or_else(|| "wl_shm global unavailable".to_string())?;
        let id = self.state.next_buffer_id;
        self.state.next_buffer_id = id.wrapping_add(1);
        let qh = self.queue.handle();
        let buffer = ShmBuffer::new(&shm, &qh, id, desired.0, desired.1, self.format)?;
        self.state.buffer = Some(buffer);
        self.has_previous = false;
        Ok(true)
    }

    fn compute_dirty_rows(&mut self, grid: &Grid, cursor_visible: bool) {
        self.dirty_rows.clear();
        let previous = self.has_previous.then_some((
            self.previous_cells.as_slice(),
            self.previous_cursor,
            self.previous_cursor_visible,
        ));
        collect_dirty_rows(
            grid.cols(),
            grid.rows(),
            grid.cells(),
            grid.cursor(),
            cursor_visible,
            previous,
            &mut self.dirty_rows,
        );
    }

    /// Render the current grid directly into the single shm buffer if it is
    /// free. Only dirty rows are repainted and damaged; returns `false` when
    /// the caller should retry after `wl_buffer.release`.
    pub fn present(&mut self, grid: &Grid, cursor_visible: bool) -> Result<bool, String> {
        if !self.state.configured {
            return Ok(false);
        }
        if !self.ensure_buffer()? {
            return Ok(false);
        }
        {
            let Some(buffer) = self.state.buffer.as_ref() else {
                return Ok(false);
            };
            if buffer.busy {
                return Ok(false);
            }
        }
        let full_redraw = !self.has_previous;
        self.compute_dirty_rows(grid, cursor_visible);
        if self.dirty_rows.is_empty() {
            return Ok(true);
        }
        let rows = std::mem::take(&mut self.dirty_rows);
        let title_h_px = self.titlebar_px();
        let render_result = {
            let Some(buffer) = self.state.buffer.as_mut() else {
                self.dirty_rows = rows;
                return Ok(false);
            };
            buffer.busy = true;
            let width = buffer.width;
            let height = buffer.height;
            let grid_height = height - title_h_px;
            match buffer.format {
                BufferFormat::Argb8888 => {
                    let len = width * height;
                    // SAFETY: `ptr` is a live MAP_SHARED mapping of at least
                    // `len` u32 pixels; the buffer is exclusively ours while
                    // not released by the compositor.
                    let pixels =
                        unsafe { std::slice::from_raw_parts_mut(buffer.ptr.cast::<u32>(), len) };
                    if title_h_px > 0 && full_redraw {
                        self.renderer.render_titlebar_argb(
                            &mut pixels[..width * title_h_px],
                            width,
                            title_h_px,
                            title(self.normal_window),
                        );
                    }
                    self.renderer.render_pixels_argb_rows(
                        grid,
                        cursor_visible,
                        &mut pixels[width * title_h_px..],
                        width,
                        grid_height,
                        Some(&rows),
                    );
                    Ok(())
                }
                BufferFormat::Rgb565 => {
                    let len = width * height;
                    // SAFETY: same mapping invariant as above, with u16 pixels.
                    let pixels =
                        unsafe { std::slice::from_raw_parts_mut(buffer.ptr.cast::<u16>(), len) };
                    if title_h_px > 0 && full_redraw {
                        self.renderer.render_titlebar_565(
                            &mut pixels[..width * title_h_px],
                            width,
                            title_h_px,
                            title(self.normal_window),
                        );
                    }
                    self.renderer.render_pixels_565(
                        grid,
                        cursor_visible,
                        &mut pixels[width * title_h_px..],
                        width,
                        grid_height,
                        Some(&rows),
                    );
                    Ok(())
                }
            }
        };
        let wl_buffer = match render_result {
            Ok(()) => match self.state.buffer.as_ref() {
                Some(buffer) => buffer.buffer.clone(),
                None => {
                    self.dirty_rows = rows;
                    return Ok(false);
                }
            },
            Err(err) => {
                self.dirty_rows = rows;
                return Err(err);
            }
        };

        let surface = self
            .state
            .surface
            .clone()
            .ok_or_else(|| "Wayland surface not initialized".to_string())?;
        let scale = self.renderer.scale() as i32;
        let (logical_w, logical_h) = self.renderer.logical_cell_size();
        let title_h = self.titlebar_logical_h();
        let damage_w = (self.cols * logical_w) as i32;
        if surface.version() >= 3 {
            surface.set_buffer_scale(scale);
        }
        surface.attach(Some(&wl_buffer), 0, 0);
        if full_redraw && title_h > 0 {
            surface.damage(0, 0, damage_w, title_h as i32);
        }
        let mut index = 0;
        while index < rows.len() {
            let first = rows[index];
            let mut last = first + 1;
            while index + (last - first) < rows.len() && rows[index + (last - first)] == last {
                last += 1;
            }
            surface.damage(
                0,
                (title_h + first * logical_h) as i32,
                damage_w,
                ((last - first) * logical_h) as i32,
            );
            index += last - first;
        }
        surface.commit();
        if !self.activated {
            if let Some((activation, token)) = self.pending_activation.take() {
                activation.activate(token, &surface);
                self.activated = true;
            }
        }

        self.previous_cells.clear();
        self.previous_cells.extend_from_slice(grid.cells());
        self.previous_cursor = grid.cursor();
        self.previous_cursor_visible = cursor_visible;
        self.has_previous = true;
        self.dirty_rows = rows;
        Ok(true)
    }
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

fn connect_wayland() -> Result<Connection, String> {
    match Connection::connect_to_env() {
        Ok(connection) => Ok(connection),
        Err(first_error) => {
            if env::var_os("WAYLAND_DISPLAY").is_none() && env::var_os("WAYLAND_SOCKET").is_none() {
                if let Some(runtime_dir) = env::var_os("XDG_RUNTIME_DIR") {
                    let path = PathBuf::from(runtime_dir).join("wayland-0");
                    if path.exists() {
                        let stream = UnixStream::connect(&path).map_err(|err| {
                            format!("failed to connect to {}: {err}", path.display())
                        })?;
                        return Connection::from_socket(stream).map_err(|err| {
                            format!("failed to initialize Wayland connection: {err}")
                        });
                    }
                }
            }
            Err(format!("failed to connect to Wayland: {first_error}"))
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    let compositor = registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    );
                    state.compositor = Some(compositor);
                }
                "wl_shm" => {
                    let shm = registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ());
                    state.shm = Some(shm);
                }
                "xdg_wm_base" => {
                    let wm_base =
                        registry.bind::<xdg_wm_base::XdgWmBase, _, _>(name, version.min(1), qh, ());
                    state.wm_base = Some(wm_base);
                }
                "xdg_activation_v1" => {
                    let activation = registry.bind::<xdg_activation_v1::XdgActivationV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    );
                    state.activation = Some(activation);
                }
                "zxdg_decoration_manager_v1" => {
                    let manager = registry
                        .bind::<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        );
                    state.decoration_manager = Some(manager);
                }
                "wl_seat" => {
                    let seat = registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(1), qh, ());
                    state.seat = Some(seat);
                }
                "wl_output" => {
                    let output =
                        registry.bind::<wl_output::WlOutput, _, _>(name, version.min(2), qh, ());
                    state._outputs.push(output);
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Scale { factor } = event {
            if state.forced_scale.is_none() && factor > 0 {
                let factor = factor as u32;
                if factor > state.detected_scale {
                    state.detected_scale = factor;
                    state.redraw = true;
                }
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            state.configured = true;
            state.redraw = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for State {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Close => state.should_close = true,
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0 && height > 0 {
                    state.requested_size = Some((width, height));
                }
                state.redraw = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, usize> for State {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        id: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if let Some(buffer) = state.buffer.as_mut() {
                if buffer.id == *id {
                    buffer.busy = false;
                }
            }
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore xdg_activation_v1::XdgActivationV1);
impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.activation_token = Some(token);
        }
    }
}

impl Dispatch<wl_shm::WlShm, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_shm::WlShm,
        event: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_shm::Event::Format {
            format: WEnum::Value(format),
        } = event
        {
            match format {
                wl_shm::Format::Argb8888 => state.advertised_argb8888 = true,
                wl_shm::Format::Rgb565 => state.advertised_rgb565 = true,
                _ => {}
            }
        }
    }
}

delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
delegate_noop!(State: ignore zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1);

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::Attrs;

    #[test]
    fn damage_tracks_initial_full_changed_rows_and_cursor() {
        let mut grid = Grid::new(3, 4);
        let attrs = Attrs::new();
        for row in 0..4 {
            grid.set_cursor(row, 0);
            for ch in "abc".chars() {
                grid.put_char(ch, attrs, false);
            }
        }
        grid.set_cursor(0, 0);
        let mut out = Vec::new();
        collect_dirty_rows(3, 4, grid.cells(), grid.cursor(), false, None, &mut out);
        assert_eq!(out, vec![0, 1, 2, 3]);

        let previous = grid.cells().to_vec();
        collect_dirty_rows(
            3,
            4,
            grid.cells(),
            grid.cursor(),
            false,
            Some((&previous, (0, 0), false)),
            &mut out,
        );
        assert!(out.is_empty());

        let mut changed = grid.clone();
        changed.set_cursor(1, 1);
        changed.put_char('Z', attrs, false);
        changed.set_cursor(0, 0);
        collect_dirty_rows(
            3,
            4,
            changed.cells(),
            changed.cursor(),
            false,
            Some((&previous, (0, 0), false)),
            &mut out,
        );
        assert_eq!(out, vec![1]);

        // Moving the visible cursor marks both old and new rows.
        collect_dirty_rows(
            3,
            4,
            grid.cells(),
            (2, 1),
            true,
            Some((&previous, (0, 0), true)),
            &mut out,
        );
        assert_eq!(out, vec![0, 2]);
        collect_dirty_rows(
            3,
            4,
            grid.cells(),
            (0, 2),
            true,
            Some((&previous, (0, 0), true)),
            &mut out,
        );
        assert_eq!(out, vec![0]);
        // Visibility change alone repaints the cursor row.
        collect_dirty_rows(
            3,
            4,
            grid.cells(),
            (1, 0),
            false,
            Some((&previous, (1, 0), true)),
            &mut out,
        );
        assert_eq!(out, vec![1]);
        // Shape change forces a full redraw.
        collect_dirty_rows(
            3,
            4,
            grid.cells(),
            grid.cursor(),
            false,
            Some((&previous[..3], (0, 0), false)),
            &mut out,
        );
        assert_eq!(out, vec![0, 1, 2, 3]);
    }
}
