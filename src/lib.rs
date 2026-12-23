//! Minimal CPU-only terminal host engine for Roxi.
//!
//! `rterm` is a small terminal emulator core designed to host Roxi's ANSI/VT100
//! TUI inside a native window (Wayland, X11 or framebuffer) without depending
//! on an external terminal emulator or a GUI framework. It deliberately
//! implements only the VT subset Roxi needs plus common sequences used by
//! simple terminal applications.
//!
//! Current modules:
//!
//! * [`grid`]: cell grid, styles, cursor, erase/scroll operations.
//! * [`vt`]: incremental UTF-8 + ANSI/VT escape parser feeding a [`vt::Terminal`].
//! * [`pty`]: Linux PTY allocation and child spawning without external crates.
//! * [`input`]: keyboard-to-VT sequence encoding.
//! * [`mouse`]: SGR mouse report encoding.
//! * [`render`]: software ARGB8888 rasterizer with `ab_glyph` lazy glyph cache.
//! * [`font`]: font discovery paths and loading.
//! * [`wayland`]: minimal CPU-only `wl_shm` Wayland window backend.
//! * [`host`]: event loop multiplexing the PTY, Wayland and signals.
//! * [`cli`]: command line parsing for the `rterm` binary.

mod buffer_format;
mod child_env;
pub mod cli;
mod csd;
mod damage;
pub mod font;
mod forward;
pub mod grid;
pub mod host;
pub mod input;
pub mod lock;
pub mod mouse;
mod padding;
pub mod palette;
pub mod pty;
pub mod render;
pub mod repeat;
mod scrollback;
pub mod vt;
pub mod wayland;
mod wayland_connect;
mod wayland_input;
pub mod window;
pub mod window_layout;
pub mod x11;
