//! Common interface implemented by window backends (Wayland, X11, ...).

use crate::grid::Grid;
use crate::input::InputEvent;

pub trait WindowBackend {
    fn poll_fd(&self) -> libc::c_int;
    fn dispatch_pending(&mut self) -> Result<(), String>;
    fn read_events(&mut self) -> Result<(), String>;
    fn flush(&self) -> Result<(), String>;
    fn drain_input_into(&mut self, out: &mut Vec<InputEvent>);
    /// Grid size requested by a user resize in normal window mode.
    fn take_resize(&mut self) -> Option<(u16, u16)>;
    fn is_configured(&self) -> bool;
    fn should_close(&self) -> bool;
    fn take_redraw(&mut self) -> bool;
    fn request_redraw(&mut self);
    fn present(&mut self, grid: &Grid, cursor_visible: bool) -> Result<bool, String>;
    fn format_name(&self) -> &'static str;
}
