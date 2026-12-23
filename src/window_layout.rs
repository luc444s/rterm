//! Pure geometry helpers for fitting the terminal grid to a window surface.
//!
//! Keeping this math out of the Wayland/X11 backends lets both backends share
//! tiling/resize behavior and makes it unit-testable without a compositor.

/// Logical height of the Wayland client-side title bar.
pub const CSD_TITLEBAR_H: usize = 28;

/// Initial grid used by `-f` normal window mode when the compositor has not
/// supplied a size yet.
pub const NORMAL_COLS: u16 = 120;
pub const NORMAL_ROWS: u16 = 35;

/// Window identity for overlay (launcher) and normal (`-f`) windows.
///
/// Normal windows must not inherit the `roxi` identity: compositor rules
/// (e.g. Forge's float override) and helper extensions keyed on the launcher
/// class/title would otherwise force it floating/always-on-top instead of
/// letting the tiling manager manage it.
pub fn app_id(normal_window: bool) -> &'static str {
    if normal_window { "rterm" } else { "roxi" }
}

pub fn title(normal_window: bool) -> &'static str {
    if normal_window { "rterm" } else { "Roxi" }
}

pub fn wm_class(normal_window: bool) -> &'static [u8] {
    if normal_window {
        b"rterm\0rterm\0"
    } else {
        b"roxi\0roxi\0"
    }
}

/// Grid used at startup. Normal windows ignore `--cols`/`--rows`; the final
/// size is driven by the compositor/WM configure events.
pub fn initial_grid(normal_window: bool, cols: u16, rows: u16) -> (u16, u16) {
    if normal_window {
        (NORMAL_COLS, NORMAL_ROWS)
    } else {
        (cols, rows)
    }
}

/// Full surface size in logical pixels, including any client-side title bar.
pub fn surface_size(
    cols: usize,
    rows: usize,
    cell_w: usize,
    cell_h: usize,
    titlebar_h: usize,
) -> (usize, usize) {
    (cols * cell_w, rows * cell_h + titlebar_h)
}

/// Convert a compositor/WM surface size into a grid, subtracting reserved
/// client-side chrome and flooring so a partial cell never overflows.
pub fn grid_for_surface(
    width: usize,
    height: usize,
    cell_w: usize,
    cell_h: usize,
    titlebar_h: usize,
) -> (usize, usize) {
    let cols = (width / cell_w.max(1)).max(1);
    let rows = (height.saturating_sub(titlebar_h) / cell_h.max(1)).max(1);
    (cols, rows)
}
