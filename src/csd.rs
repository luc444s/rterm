//! Client-side decoration state and tiled-mode close affordance.
//!
//! In normal (`-f`) mode a full title bar is shown while floating. When the
//! compositor/WM tiles or maximizes the window, the bar is hidden so the
//! terminal gets the full surface; only a subtle close `×` remains in the
//! top-right corner.

use crate::render::{Argb8888, PixelFormat, Rgb, Rgb565};
use crate::wayland_input::Geometry;
use crate::window_layout::CSD_TITLEBAR_H;
use wayland_protocols::xdg::shell::client::xdg_toplevel;

/// Logical hit-box size of the tiled close corner.
pub const CORNER_HIT: usize = 22;
const CORNER_ICON: usize = 8;
const CORNER_MARGIN: usize = 6;
const CORNER_COLOR: Rgb = Rgb::new(135, 141, 160);
const CORNER_ALPHA: u8 = 170;

/// Track whether a normal window is currently tiled/floating.
pub struct Csd {
    normal_window: bool,
    protocol_tiled: bool,
    heuristic_tiled: bool,
    floating_size: Option<(usize, usize)>,
}

impl Csd {
    pub fn new(normal_window: bool) -> Self {
        Self {
            normal_window,
            protocol_tiled: false,
            heuristic_tiled: false,
            floating_size: None,
        }
    }

    pub fn is_normal(&self) -> bool {
        self.normal_window
    }

    pub fn is_tiled(&self) -> bool {
        self.protocol_tiled || self.heuristic_tiled
    }

    pub fn titlebar_h(&self) -> usize {
        if self.normal_window && !self.is_tiled() {
            CSD_TITLEBAR_H
        } else {
            0
        }
    }

    pub fn corner_close(&self) -> bool {
        self.normal_window && self.is_tiled()
    }

    /// Update tiling state for a configure. Compositors that expose
    /// `xdg_toplevel` tiled/fullscreen states are authoritative; for WMs like
    /// Forge that only resize the window, a configure size different from our
    /// floating geometry switches to tiled mode (restored when the floating
    /// size returns).
    pub fn on_configure(
        &mut self,
        width: usize,
        height: usize,
        protocol_tiled: bool,
        expected_floating: (usize, usize),
    ) -> bool {
        let before = self.is_tiled();
        if !self.normal_window {
            return false;
        }
        self.protocol_tiled = protocol_tiled;
        if protocol_tiled {
            self.heuristic_tiled = false;
            self.floating_size = None;
        } else if self.heuristic_tiled {
            if (width, height) == self.floating_size.unwrap_or_default() {
                self.heuristic_tiled = false;
                self.floating_size = None;
            }
        } else if (width, height) != expected_floating {
            self.heuristic_tiled = true;
            self.floating_size = Some(expected_floating);
        }
        before != self.is_tiled()
    }
}

/// Decode the `xdg_toplevel.configure` states array for tiled/fullscreen.
pub fn configure_states_tiled(states: &[u8]) -> bool {
    // xdg_toplevel state values: maximized=1, fullscreen=2, resizing=3,
    // activated=4, tiled_left..tiled_bottom=5..8.
    states.chunks_exact(4).any(|chunk| {
        let value = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        matches!(value, 2 | 5 | 6 | 7 | 8)
    })
}

/// Draw the subtle tiled-mode close `×` in the top-right corner.
pub fn draw_corner_close_argb(pixels: &mut [u32], width: usize, height: usize, scale: u32) {
    draw_corner::<Argb8888>(pixels, width, height, scale);
}

/// RGB565 variant of [`draw_corner_close_argb`].
pub fn draw_corner_close_565(pixels: &mut [u16], width: usize, height: usize, scale: u32) {
    draw_corner::<Rgb565>(pixels, width, height, scale);
}

fn draw_corner<F: PixelFormat>(pixels: &mut [F::Pixel], width: usize, height: usize, scale: u32) {
    let scale = scale.max(1) as usize;
    let size = CORNER_ICON * scale;
    let margin = CORNER_MARGIN * scale;
    let thickness = scale;
    if width < margin + size || height < margin + size || pixels.len() < width * height {
        return;
    }
    let x0 = width - margin - size;
    let y0 = margin;
    for i in 0..size {
        for t in 0..thickness {
            let y1 = y0 + i;
            let ya = (y1 + t).min(height - 1);
            put::<F>(pixels, width, x0 + i, ya);
            let x2 = x0 + size - 1 - i;
            let xb = (x2 + t).min(width - 1);
            put::<F>(pixels, width, xb, y1);
        }
    }
}

fn put<F: PixelFormat>(pixels: &mut [F::Pixel], width: usize, x: usize, y: usize) {
    let Some(pixel) = pixels.get_mut(y * width + x) else {
        return;
    };
    *pixel = F::blend(*pixel, CORNER_COLOR, CORNER_ALPHA);
}

pub(crate) fn pointer_in_titlebar(g: &Geometry, _x: f64, y: f64) -> bool {
    g.titlebar_h > 0 && y >= 0.0 && y < g.titlebar_h as f64
}

pub(crate) fn window_size(g: &Geometry) -> (f64, f64) {
    let width = (g.cols * g.cell_w) as f64;
    let height = (g.rows * g.cell_h + g.titlebar_h) as f64;
    (width, height)
}

pub(crate) fn pointer_in_close_corner(g: &Geometry, x: f64, y: f64) -> bool {
    if !g.close_corner || g.titlebar_h > 0 {
        return false;
    }
    let (width, _) = window_size(g);
    let hit = CORNER_HIT as f64;
    x >= width - hit && y >= 0.0 && y < hit
}

pub(crate) fn close_hit(g: &Geometry, x: f64, y: f64) -> bool {
    if pointer_in_titlebar(g, x, y) {
        let (width, _) = window_size(g);
        x >= width - g.titlebar_h as f64
    } else {
        pointer_in_close_corner(g, x, y)
    }
}

pub(crate) fn resize_edge(g: &Geometry, x: f64, y: f64) -> Option<xdg_toplevel::ResizeEdge> {
    if g.titlebar_h == 0 {
        return None;
    }
    let border = 6.0;
    let (width, height) = window_size(g);
    let left = x < border;
    let right = x >= width - border;
    let top = y < border;
    let bottom = y >= height - border;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(xdg_toplevel::ResizeEdge::TopLeft),
        (_, true, true, _) => Some(xdg_toplevel::ResizeEdge::TopRight),
        (true, _, _, true) => Some(xdg_toplevel::ResizeEdge::BottomLeft),
        (_, true, _, true) => Some(xdg_toplevel::ResizeEdge::BottomRight),
        (true, _, _, _) => Some(xdg_toplevel::ResizeEdge::Left),
        (_, true, _, _) => Some(xdg_toplevel::ResizeEdge::Right),
        (_, _, true, _) => Some(xdg_toplevel::ResizeEdge::Top),
        (_, _, _, true) => Some(xdg_toplevel::ResizeEdge::Bottom),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tiled_and_fullscreen_states() {
        let mut active = Vec::new();
        active.extend_from_slice(&4u32.to_ne_bytes());
        assert!(!configure_states_tiled(&active));
        for value in [2u32, 5, 6, 7, 8] {
            assert!(configure_states_tiled(&value.to_ne_bytes()));
        }
    }

    #[test]
    fn cds_toggles_for_managed_resize_and_restores_floating() {
        let mut csd = Csd::new(true);
        assert_eq!(csd.titlebar_h(), CSD_TITLEBAR_H);
        assert!(csd.on_configure(788, 1020, false, (840, 553)));
        assert!(csd.is_tiled());
        assert_eq!(csd.titlebar_h(), 0);
        assert!(csd.corner_close());
        assert!(!csd.on_configure(790, 1020, false, (840, 553)));
        assert!(csd.is_tiled());
        assert!(csd.on_configure(840, 553, false, (840, 553)));
        assert!(!csd.is_tiled());
        assert_eq!(csd.titlebar_h(), CSD_TITLEBAR_H);
    }

    #[test]
    fn protocol_tiled_state_hides_titlebar_and_overlay_never_shows_it() {
        let mut csd = Csd::new(true);
        assert!(csd.on_configure(800, 600, true, (840, 553)));
        assert!(csd.is_tiled() && csd.corner_close());
        assert!(!Csd::new(false).corner_close());
        assert_eq!(Csd::new(false).titlebar_h(), 0);
    }

    #[test]
    fn draws_corner_close_only_in_top_right() {
        let mut pixels = vec![0u32; 200 * 100];
        draw_corner_close_argb(&mut pixels, 200, 100, 1);
        assert!(pixels[..200 * 5].iter().all(|&p| p == 0));
        assert!(pixels[15 * 200..20 * 200].iter().all(|&p| p == 0));
        assert!(pixels[6 * 200..14 * 200].iter().any(|&p| p != 0));
        assert!(pixels[50 * 200..].iter().all(|&p| p == 0));
    }
}
