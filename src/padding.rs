//! Fill the sub-cell padding strips when the buffer matches a tiled/fullscreen
//! surface size that is not an exact multiple of the cell grid.
//!
//! The extra pixels use the terminal background of the adjacent last row/column
//! so no desktop/strip border shows through at the right or bottom edge.

use crate::grid::Grid;
use crate::palette::Palette;
use crate::render::{PixelFormat, Rgb};

#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_padding_argb(
    pixels: &mut [u32],
    width: usize,
    height: usize,
    grid_start_y: usize,
    content_w: usize,
    content_h: usize,
    grid: &Grid,
    cell_w: usize,
    cell_h: usize,
    palette: &Palette,
) {
    fill_padding::<crate::render::Argb8888>(
        pixels,
        width,
        height,
        grid_start_y,
        content_w,
        content_h,
        grid,
        cell_w,
        cell_h,
        palette,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_padding_565(
    pixels: &mut [u16],
    width: usize,
    height: usize,
    grid_start_y: usize,
    content_w: usize,
    content_h: usize,
    grid: &Grid,
    cell_w: usize,
    cell_h: usize,
    palette: &Palette,
) {
    fill_padding::<crate::render::Rgb565>(
        pixels,
        width,
        height,
        grid_start_y,
        content_w,
        content_h,
        grid,
        cell_w,
        cell_h,
        palette,
    );
}

fn cell_bg(grid: &Grid, row: usize, col: usize, palette: &Palette) -> Rgb {
    grid.cell(row, col)
        .map(|cell| palette.resolve_attrs(cell.attrs()).bg)
        .unwrap_or(palette.background)
}

fn fill_rect<F: PixelFormat>(
    pixels: &mut [F::Pixel],
    width: usize,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    color: Rgb,
) {
    let x1 = (x0 + w).min(width);
    let y1 = y0 + h;
    let packed = F::pack(color);
    let len = pixels.len() / width.max(1);
    for y in y0..y1.min(len) {
        if x0 < x1 {
            pixels[y * width + x0..y * width + x1].fill(packed);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_padding<F: PixelFormat>(
    pixels: &mut [F::Pixel],
    width: usize,
    height: usize,
    grid_start_y: usize,
    content_w: usize,
    content_h: usize,
    grid: &Grid,
    cell_w: usize,
    cell_h: usize,
    palette: &Palette,
) {
    if width == 0 || height == 0 || pixels.len() < width * height {
        return;
    }
    let content_w = content_w.min(width);
    let content_h = content_h.min(height);
    let rows = grid.rows();
    let cols = grid.cols();
    for row in 0..rows {
        let y0 = grid_start_y + row * cell_h;
        if y0 >= content_h {
            break;
        }
        let bg = cell_bg(grid, row, cols.saturating_sub(1), palette);
        fill_rect::<F>(
            pixels,
            width,
            content_w,
            y0,
            width - content_w,
            cell_h.min(content_h - y0),
            bg,
        );
    }
    if content_h < height && rows > 0 && cols > 0 {
        let last_row = rows - 1;
        for col in 0..cols {
            let x0 = col * cell_w;
            if x0 >= content_w {
                break;
            }
            let bg = cell_bg(grid, last_row, col, palette);
            fill_rect::<F>(
                pixels,
                width,
                x0,
                content_h,
                cell_w.min(content_w - x0),
                height - content_h,
                bg,
            );
        }
        let bg = cell_bg(grid, last_row, cols - 1, palette);
        fill_rect::<F>(
            pixels,
            width,
            content_w,
            content_h,
            width - content_w,
            height - content_h,
            bg,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::Attrs;

    #[test]
    fn right_and_bottom_padding_use_terminal_background() {
        let mut grid = Grid::new(2, 2);
        let mut attrs = Attrs::new();
        attrs.set_bg(crate::grid::Color::Rgb(1, 2, 3));
        for _ in 0..4 {
            grid.put_char('x', attrs, true);
        }
        let mut pixels = vec![0u32; 20 * 12];
        // 2x2 grid of 6x5 cells => content 12x10 inside 20x12 buffer.
        let mut palette = Palette::default();
        palette.apply_assignment("background=010203").unwrap();
        fill_padding_argb(&mut pixels, 20, 12, 0, 12, 10, &grid, 6, 5, &palette);
        let bg = Rgb::new(1, 2, 3).pack();
        for y in 0..10 {
            assert!((12..20).all(|x| pixels[y * 20 + x] == bg), "row {y}");
        }
        for y in 10..12 {
            assert!(
                pixels[y * 20..y * 20 + 20].iter().all(|&p| p == bg),
                "row {y}"
            );
        }
        assert!(pixels[..10 * 20].contains(&0));
    }
}
