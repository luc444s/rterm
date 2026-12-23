//! CPU-only software renderer for terminal grids.
//!
//! Rasterizes glyphs with `ab_glyph` into ARGB8888 or RGB565 pixel buffers
//! suitable for `wl_shm`. The production path renders selected dirty rows
//! directly into the mapped Wayland buffer (no intermediate copy, no full
//! clear pass). No GPU, EGL, GL or Vulkan is involved.

use crate::font::{MappedFontData, find_font_path, map_font_file};
use crate::grid::{Attrs, Color, Grid, char_width};
use crate::palette::Palette;
use ab_glyph::{Font as _, FontRef, PxScale, ScaleFont as _};
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::path::Path;

pub const DEFAULT_FONT_PX: f32 = 16.0;

pub(crate) const ANSI_16: [Rgb; 16] = [
    Rgb::new(0, 0, 0),
    Rgb::new(205, 0, 0),
    Rgb::new(0, 205, 0),
    Rgb::new(205, 205, 0),
    Rgb::new(0, 0, 238),
    Rgb::new(205, 0, 205),
    Rgb::new(0, 205, 205),
    Rgb::new(229, 229, 229),
    Rgb::new(127, 127, 127),
    Rgb::new(255, 0, 0),
    Rgb::new(0, 255, 0),
    Rgb::new(255, 255, 0),
    Rgb::new(92, 92, 255),
    Rgb::new(255, 0, 255),
    Rgb::new(0, 255, 255),
    Rgb::new(255, 255, 255),
];

/// 24-bit RGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Pack as little-endian ARGB8888 (`B, G, R, A` bytes).
    pub const fn pack(self) -> u32 {
        (0xFF << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    /// Pack as RGB565 (5 bits red, 6 bits green, 5 bits blue).
    pub const fn pack565(self) -> u16 {
        let r = (self.r >> 3) as u16;
        let g = (self.g >> 2) as u16;
        let b = (self.b >> 3) as u16;
        (r << 11) | (g << 5) | b
    }

    const fn unpack565(packed: u16) -> Self {
        let r5 = ((packed >> 11) & 0x1f) as u8;
        let g6 = ((packed >> 5) & 0x3f) as u8;
        let b5 = (packed & 0x1f) as u8;
        Self::new(
            (r5 << 3) | (r5 >> 2),
            (g6 << 2) | (g6 >> 4),
            (b5 << 3) | (b5 >> 2),
        )
    }

    fn mix(self, other: Rgb, other_weight: u32) -> Rgb {
        let w = other_weight.min(255);
        let inv = 255 - w;
        let ch = |a: u8, b: u8| ((a as u32 * inv + b as u32 * w + 127) / 255) as u8;
        Rgb::new(
            ch(self.r, other.r),
            ch(self.g, other.g),
            ch(self.b, other.b),
        )
    }
}

pub const DEFAULT_FG: Rgb = Rgb::new(216, 216, 216);
pub const DEFAULT_BG: Rgb = Rgb::new(18, 18, 18);

/// Resolve a terminal [`Color`] to RGB, using `default` for `Color::Default`.
pub fn resolve_color(color: Color, default: Rgb) -> Rgb {
    match color {
        Color::Default => default,
        Color::Indexed(index) => indexed_color(index),
        Color::Rgb(r, g, b) => Rgb::new(r, g, b),
    }
}

/// xterm-style 256 colour palette.
pub fn indexed_color(index: u8) -> Rgb {
    match index {
        0..=15 => ANSI_16[index as usize],
        16..=231 => {
            let n = index - 16;
            let levels = [0u8, 95, 135, 175, 215, 255];
            Rgb::new(
                levels[(n / 36) as usize],
                levels[((n / 6) % 6) as usize],
                levels[(n % 6) as usize],
            )
        }
        _ => {
            let gray = 8 + 10 * (index - 232);
            Rgb::new(gray, gray, gray)
        }
    }
}

/// Colours after resolving bold, dim, reverse and underline attributes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedAttrs {
    pub fg: Rgb,
    pub bg: Rgb,
    pub underline: bool,
    pub bold: bool,
}

/// Turn cell attributes into concrete paint colours.
pub fn resolve_attrs(attrs: Attrs) -> ResolvedAttrs {
    let mut fg = resolve_color(attrs.fg(), DEFAULT_FG);
    let bg = resolve_color(attrs.bg(), DEFAULT_BG);
    if attrs.bold() {
        // Fonts are loaded in a single weight; approximate bold by brightening.
        fg = fg.mix(Rgb::new(255, 255, 255), 90);
    }
    if attrs.dim() {
        fg = fg.mix(bg, 128);
    }
    let (fg, bg) = if attrs.reverse() { (bg, fg) } else { (fg, bg) };
    ResolvedAttrs {
        fg,
        bg,
        underline: attrs.underline(),
        bold: attrs.bold(),
    }
}

#[inline]
fn blend_channel(src: u8, dst: u8, alpha: u32) -> u8 {
    let inv = 255 - alpha;
    let value = src as u32 * alpha + dst as u32 * inv + 127;
    // Exact integer division by 255 for the 0..=65535 range.
    ((value + 1 + (value >> 8)) >> 8) as u8
}

/// A pixel format supported by the software renderer.
pub trait PixelFormat: 'static {
    type Pixel: Copy + Default;
    const BYTES_PER_PIXEL: usize;
    fn pack(color: Rgb) -> Self::Pixel;
    fn blend(dst: Self::Pixel, src: Rgb, alpha: u8) -> Self::Pixel;
}

/// 32-bit ARGB8888 (little-endian `B, G, R, A`), the required `wl_shm` format.
#[derive(Clone, Copy, Debug, Default)]
pub struct Argb8888;

impl PixelFormat for Argb8888 {
    type Pixel = u32;
    const BYTES_PER_PIXEL: usize = 4;

    #[inline]
    fn pack(color: Rgb) -> u32 {
        color.pack()
    }

    #[inline]
    fn blend(dst: u32, src: Rgb, alpha: u8) -> u32 {
        if alpha == 255 {
            return src.pack();
        }
        let a = alpha as u32;
        let r = blend_channel(src.r, ((dst >> 16) & 0xff) as u8, a);
        let g = blend_channel(src.g, ((dst >> 8) & 0xff) as u8, a);
        let b = blend_channel(src.b, (dst & 0xff) as u8, a);
        (0xFF << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
    }
}

/// 16-bit RGB565, used when the compositor advertises it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rgb565;

impl PixelFormat for Rgb565 {
    type Pixel = u16;
    const BYTES_PER_PIXEL: usize = 2;

    #[inline]
    fn pack(color: Rgb) -> u16 {
        color.pack565()
    }

    #[inline]
    fn blend(dst: u16, src: Rgb, alpha: u8) -> u16 {
        if alpha == 255 {
            return src.pack565();
        }
        let bg = Rgb::unpack565(dst);
        let a = alpha as u32;
        Rgb::new(
            blend_channel(src.r, bg.r, a),
            blend_channel(src.g, bg.g, a),
            blend_channel(src.b, bg.b, a),
        )
        .pack565()
    }
}

struct Frame<'a, F: PixelFormat> {
    pixels: &'a mut [F::Pixel],
    width: usize,
    height: usize,
}

impl<F: PixelFormat> Frame<'_, F> {
    fn fill_rect(&mut self, x: i32, y: i32, w: usize, h: usize, color: Rgb) {
        if w == 0 || h == 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w as i32).min(self.width as i32);
        let y1 = y.saturating_add(h as i32).min(self.height as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let packed = F::pack(color);
        for py in y0..y1 {
            let start = py as usize * self.width + x0 as usize;
            let end = py as usize * self.width + x1 as usize;
            self.pixels[start..end].fill(packed);
        }
    }

    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgb, alpha: u8) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return;
        }
        if alpha == 0 {
            return;
        }
        let index = y as usize * self.width + x as usize;
        if alpha == 255 {
            self.pixels[index] = F::pack(color);
            return;
        }
        self.pixels[index] = F::blend(self.pixels[index], color, alpha);
    }

    fn draw_glyph(
        &mut self,
        glyph: &Glyph,
        origin_x: i32,
        baseline: i32,
        color: Rgb,
        clip: (i32, i32, i32, i32),
    ) {
        let gx = origin_x + glyph.xmin;
        let gy = baseline + glyph.ymin;
        for row in 0..glyph.height {
            let ty = gy + row as i32;
            if ty < clip.1 || ty >= clip.3 {
                continue;
            }
            for col in 0..glyph.width {
                let tx = gx + col as i32;
                if tx < clip.0 || tx >= clip.2 {
                    continue;
                }
                let coverage = glyph.bitmap[row * glyph.width + col];
                if coverage != 0 {
                    self.blend_pixel(tx, ty, color, coverage);
                }
            }
        }
    }
}

/// ARGB8888 pixel canvas (used by tests and compatibility helpers).
#[derive(Clone, Debug)]
pub struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u32>,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![DEFAULT_BG.pack(); width * height],
        }
    }

    pub const fn width(&self) -> usize {
        self.width
    }

    pub const fn height(&self) -> usize {
        self.height
    }

    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    pub fn fill(&mut self, color: Rgb) {
        self.pixels.fill(color.pack());
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: usize, h: usize, color: Rgb) {
        Frame::<Argb8888> {
            pixels: &mut self.pixels,
            width: self.width,
            height: self.height,
        }
        .fill_rect(x, y, w, h, color);
    }

    pub fn blend_pixel(&mut self, x: i32, y: i32, color: Rgb, alpha: u8) {
        Frame::<Argb8888> {
            pixels: &mut self.pixels,
            width: self.width,
            height: self.height,
        }
        .blend_pixel(x, y, color, alpha);
    }
}

/// A cached rasterized glyph with its placement metrics.
///
/// `xmin`/`ymin` are the top-left pixel offsets relative to the glyph origin
/// (baseline-left), in the same y-down coordinate space as ab_glyph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub xmin: i32,
    pub ymin: i32,
    pub width: usize,
    pub height: usize,
    pub bitmap: Vec<u8>,
}

/// Per-character glyph cache keyed by `(char, scale)`.
#[derive(Default, Debug)]
pub struct GlyphCache {
    entries: HashMap<(char, u32), Glyph>,
}

impl GlyphCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Return the cached glyph for `(ch, scale)`, building it once on miss.
    pub fn get_or_insert<F>(&mut self, ch: char, scale: u32, build: F) -> &Glyph
    where
        F: FnOnce() -> Glyph,
    {
        self.entries.entry((ch, scale)).or_insert_with(build)
    }
}

enum FontOwner {
    Mapped(MappedFontData),
    Owned(Box<[u8]>),
}

impl FontOwner {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Mapped(data) => data.as_slice(),
            Self::Owned(bytes) => bytes,
        }
    }
}

/// Font bytes plus the parsed `FontRef` borrowing them.
///
/// Safety invariant: `font` is dropped before `owner` is unmapped/freed and
/// the owner's backing address never changes while self exists.
struct LoadedFont {
    owner: FontOwner,
    font: ManuallyDrop<FontRef<'static>>,
}

impl LoadedFont {
    fn load(path: Option<&Path>) -> Result<Self, String> {
        let found = find_font_path(path)?;
        let mapped = map_font_file(&found)?;
        Self::from_owner(FontOwner::Mapped(mapped))
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self, String> {
        Self::from_owner(FontOwner::Owned(bytes.into_boxed_slice()))
    }

    fn from_owner(owner: FontOwner) -> Result<Self, String> {
        let parsed = FontRef::try_from_slice(owner.as_slice())
            .map_err(|err| format!("failed to parse font: {err}"))?;
        // SAFETY: the slice points into `owner`, which is moved into this
        // struct without changing its heap/mmap address; `Drop` drops the
        // font before the owner.
        let font: FontRef<'static> = unsafe { std::mem::transmute(parsed) };
        Ok(Self {
            owner,
            font: ManuallyDrop::new(font),
        })
    }

    fn font(&self) -> &FontRef<'static> {
        &self.font
    }
}

impl Drop for LoadedFont {
    fn drop(&mut self) {
        // SAFETY: `font` is initialized once and dropped once; doing it before
        // `owner` is unmapped/freed preserves the borrowing invariant.
        unsafe {
            ManuallyDrop::drop(&mut self.font);
        }
    }
}

/// Software renderer holding the loaded font, metrics and glyph cache.
pub struct Renderer {
    font: LoadedFont,
    scale: u32,
    base_font_px: f32,
    font_px: f32,
    px_scale: PxScale,
    cell_w: usize,
    cell_h: usize,
    baseline_offset: i32,
    base_cell_w: usize,
    base_cell_h: usize,
    cache: GlyphCache,
    palette: Palette,
}

impl Renderer {
    pub fn load(font_path: Option<&Path>, scale: u32) -> Result<Self, String> {
        Self::load_with_font_px(font_path, scale, None)
    }

    pub fn load_with_font_px(
        font_path: Option<&Path>,
        scale: u32,
        font_px: Option<f32>,
    ) -> Result<Self, String> {
        Self::with_font(LoadedFont::load(font_path)?, scale, font_px)
    }

    pub fn from_bytes(bytes: Vec<u8>, scale: u32) -> Result<Self, String> {
        Self::with_font(LoadedFont::from_bytes(bytes)?, scale, None)
    }

    fn with_font(font: LoadedFont, scale: u32, font_px: Option<f32>) -> Result<Self, String> {
        let scale = scale.max(1);
        let base_font_px = font_px.unwrap_or(DEFAULT_FONT_PX);
        if !base_font_px.is_finite() || base_font_px <= 0.0 {
            return Err("font size must be a positive finite number".into());
        }
        let base = base_metrics(font.font(), base_font_px);
        let font_px = base_font_px * scale as f32;
        let px_scale = em_to_px_scale(font.font(), font_px);
        let mut renderer = Self {
            font,
            scale,
            base_font_px,
            font_px,
            px_scale,
            cell_w: base.0 * scale as usize,
            cell_h: base.1 * scale as usize,
            baseline_offset: base.2,
            base_cell_w: base.0,
            base_cell_h: base.1,
            cache: GlyphCache::new(),
            palette: Palette::default(),
        };
        renderer.recompute_metrics();
        Ok(renderer)
    }

    /// Number of bytes in the mapped font backing.
    pub fn font_data_len(&self) -> usize {
        self.font.owner.as_slice().len()
    }

    pub fn set_palette(&mut self, palette: Palette) {
        self.palette = palette;
    }

    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    pub const fn scale(&self) -> u32 {
        self.scale
    }

    pub fn set_scale(&mut self, scale: u32) {
        let scale = scale.max(1);
        if scale == self.scale {
            return;
        }
        self.scale = scale;
        self.font_px = self.base_font_px * scale as f32;
        self.px_scale = em_to_px_scale(self.font.font(), self.font_px);
        self.recompute_metrics();
    }

    fn recompute_metrics(&mut self) {
        let scaled = self.font.font().as_scaled(self.px_scale);
        self.cell_w = self.base_cell_w * self.scale as usize;
        self.cell_h = self.base_cell_h * self.scale as usize;
        self.baseline_offset = scaled.ascent().round() as i32;
    }

    /// Cell size in physical pixels (buffer coordinates).
    pub const fn cell_size(&self) -> (usize, usize) {
        (self.cell_w, self.cell_h)
    }

    /// Cell size in logical surface coordinates, used for pointer mapping.
    pub const fn logical_cell_size(&self) -> (usize, usize) {
        (self.base_cell_w, self.base_cell_h)
    }

    pub const fn buffer_size(&self, cols: usize, rows: usize) -> (usize, usize) {
        (cols * self.cell_w, rows * self.cell_h)
    }

    /// Render `grid` fully into `canvas`, including cursor if visible.
    pub fn render_grid(&mut self, grid: &Grid, cursor_visible: bool, canvas: &mut Canvas) {
        let (width, height) = self.buffer_size(grid.cols(), grid.rows());
        if canvas.width() != width || canvas.height() != height {
            *canvas = Canvas::new(width, height);
        }
        let Canvas {
            width: canvas_width,
            height: canvas_height,
            pixels,
        } = canvas;
        self.render_pixels_argb_rows(
            grid,
            cursor_visible,
            pixels,
            *canvas_width,
            *canvas_height,
            None,
        );
    }

    /// Render the whole grid into a borrowed ARGB8888 pixel slice.
    pub fn render_pixels(
        &mut self,
        grid: &Grid,
        cursor_visible: bool,
        pixels: &mut [u32],
        width: usize,
        height: usize,
    ) {
        self.render_pixels_argb_rows(grid, cursor_visible, pixels, width, height, None);
    }

    /// Render selected rows (all when `rows` is `None`) into ARGB8888 pixels.
    pub fn render_pixels_argb_rows(
        &mut self,
        grid: &Grid,
        cursor_visible: bool,
        pixels: &mut [u32],
        width: usize,
        height: usize,
        rows: Option<&[usize]>,
    ) {
        self.render_rows::<Argb8888>(grid, cursor_visible, pixels, width, height, rows);
    }

    /// Render selected rows (all when `rows` is `None`) into RGB565 pixels.
    pub fn render_pixels_565(
        &mut self,
        grid: &Grid,
        cursor_visible: bool,
        pixels: &mut [u16],
        width: usize,
        height: usize,
        rows: Option<&[usize]>,
    ) {
        self.render_rows::<Rgb565>(grid, cursor_visible, pixels, width, height, rows);
    }

    /// Render a minimal client-side title bar into an ARGB8888 buffer.
    pub fn render_titlebar_argb(
        &mut self,
        pixels: &mut [u32],
        width: usize,
        height: usize,
        title: &str,
    ) {
        self.render_titlebar::<Argb8888>(pixels, width, height, title);
    }

    /// Render a minimal client-side title bar into an RGB565 buffer.
    pub fn render_titlebar_565(
        &mut self,
        pixels: &mut [u16],
        width: usize,
        height: usize,
        title: &str,
    ) {
        self.render_titlebar::<Rgb565>(pixels, width, height, title);
    }

    fn render_titlebar<F: PixelFormat>(
        &mut self,
        pixels: &mut [F::Pixel],
        width: usize,
        height: usize,
        title: &str,
    ) {
        let needed = width.saturating_mul(height);
        if needed == 0 || pixels.len() < needed {
            return;
        }
        let Renderer {
            font,
            scale,
            px_scale,
            cache,
            ..
        } = self;
        let scale_key = *scale;
        let scale = scale_key.max(1) as usize;
        let mut frame = Frame::<F> {
            pixels: &mut pixels[..needed],
            width,
            height,
        };
        let bg = Rgb::new(43, 43, 51);
        let fg = Rgb::new(205, 214, 244);
        let close_bg = Rgb::new(180, 64, 78);
        let button_w = height;
        frame.fill_rect(0, 0, width, height, bg);
        frame.fill_rect(
            width.saturating_sub(button_w) as i32,
            0,
            button_w.min(width),
            height,
            close_bg,
        );

        let pad = (8 * scale) as i32;
        let clip_right = width.saturating_sub(2 * button_w).saturating_sub(scale) as i32;
        let scaled = font.font().as_scaled(*px_scale);
        let ascent = scaled.ascent().round() as i32;
        let descent = scaled.descent().round() as i32;
        let baseline = (height as i32 + ascent + descent) / 2;
        let mut x = pad;
        for ch in title.chars() {
            let glyph = cache.get_or_insert(ch, scale_key, || {
                rasterize_glyph(font.font(), ch, *px_scale)
            });
            frame.draw_glyph(glyph, x, baseline, fg, (pad, 0, clip_right, height as i32));
            let advance = scaled.h_advance(font.font().glyph_id(ch)).ceil() as i32;
            x += advance.max(1);
        }

        // Close ("X") icon in the right button.
        let icon = (height / 3).max(2);
        let thickness = scale.max(1);
        let cx = (width - button_w / 2) as i32;
        let cy = (height / 2) as i32;
        for i in 0..=icon as i32 {
            let t = i - icon as i32 / 2;
            frame.fill_rect(
                cx + t - thickness as i32 / 2,
                cy + t,
                thickness,
                thickness,
                fg,
            );
            frame.fill_rect(
                cx - t - thickness as i32 / 2,
                cy + t,
                thickness,
                thickness,
                fg,
            );
        }

        // Maximize icon in the button left of close.
        if width >= 2 * button_w {
            let mx = (width - button_w - button_w / 2) as i32;
            let half = icon as i32 / 2;
            let left = mx - half;
            let top = cy - half;
            let size = icon as i32;
            frame.fill_rect(left, top, size as usize, thickness, fg);
            frame.fill_rect(left, top + size, size as usize, thickness, fg);
            frame.fill_rect(left, top, thickness, size as usize, fg);
            frame.fill_rect(
                left + size - thickness as i32 + 1,
                top,
                thickness,
                size as usize,
                fg,
            );
        }
    }

    fn render_rows<F: PixelFormat>(
        &mut self,
        grid: &Grid,
        cursor_visible: bool,
        pixels: &mut [F::Pixel],
        width: usize,
        height: usize,
        rows: Option<&[usize]>,
    ) {
        let needed = width.saturating_mul(height);
        assert!(
            pixels.len() >= needed,
            "pixel slice too small: {} < {needed}",
            pixels.len()
        );
        let mut frame = Frame::<F> {
            pixels: &mut pixels[..needed],
            width,
            height,
        };
        let Renderer {
            font,
            scale,
            px_scale,
            cell_w,
            cell_h,
            baseline_offset,
            cache,
            palette,
            ..
        } = self;
        let font_ref = font.font();
        let cursor = grid.cursor();
        let mut draw_row = |row: usize| {
            render_row(
                grid,
                row,
                cursor_visible,
                cursor,
                &mut frame,
                font_ref,
                *scale,
                *px_scale,
                *cell_w,
                *cell_h,
                *baseline_offset,
                cache,
                palette,
            );
        };
        match rows {
            Some(rows) => {
                for &row in rows {
                    if row < grid.rows() {
                        draw_row(row);
                    }
                }
            }
            None => {
                for row in 0..grid.rows() {
                    draw_row(row);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_row<F: PixelFormat>(
    grid: &Grid,
    row: usize,
    cursor_visible: bool,
    cursor: (usize, usize),
    frame: &mut Frame<'_, F>,
    font: &FontRef<'_>,
    scale: u32,
    px_scale: PxScale,
    cell_w: usize,
    cell_h: usize,
    baseline_offset: i32,
    cache: &mut GlyphCache,
    palette: &Palette,
) {
    for col in 0..grid.cols() {
        let Some(cell) = grid.cell(row, col) else {
            continue;
        };
        let attrs = cell.attrs();
        let resolved = palette.resolve_attrs(attrs);
        let is_cursor = cursor_visible && cursor == (row, col);
        let (fg, bg) = if is_cursor {
            match (palette.cursor_fg, palette.cursor_bg) {
                (Some(fg), Some(bg)) => (fg, bg),
                _ => (resolved.bg, resolved.fg),
            }
        } else {
            (resolved.fg, resolved.bg)
        };
        let x0 = (col * cell_w) as i32;
        let y0 = (row * cell_h) as i32;
        let ch = cell.ch();
        let width_cells = char_width(ch).max(1);
        let cell_span = (cell_w * width_cells) as i32;

        frame.fill_rect(x0, y0, cell_w, cell_h, bg);
        if cell.is_continuation() {
            continue;
        }

        if ch != ' ' && !ch.is_control() {
            let glyph = cache.get_or_insert(ch, scale, || rasterize_glyph(font, ch, px_scale));
            let clip = (
                x0,
                y0,
                x0.saturating_add(cell_span),
                y0.saturating_add(cell_h as i32),
            );
            frame.draw_glyph(glyph, x0, y0 + baseline_offset, fg, clip);
        }

        if resolved.underline {
            let thickness = scale.max(1) as usize;
            let uy =
                (y0 + baseline_offset + scale as i32).min(y0 + cell_h as i32 - thickness as i32);
            frame.fill_rect(x0, uy, cell_span as usize, thickness, fg);
        }
    }
}

/// Convert an em-size in pixels into ab_glyph's PxScale (text height in
/// pixels), matching fontdue's em-based sizing.
fn em_to_px_scale(font: &FontRef<'_>, font_px: f32) -> PxScale {
    let ratio = match font.units_per_em() {
        Some(upm) if upm > 0.0 => font.height_unscaled() / upm,
        _ => 1.0,
    };
    PxScale::from(font_px * ratio)
}

fn rasterize_glyph(font: &FontRef<'_>, ch: char, scale: PxScale) -> Glyph {
    let glyph = font.glyph_id(ch).with_scale(scale);
    let Some(outlined) = font.outline_glyph(glyph) else {
        return Glyph {
            xmin: 0,
            ymin: 0,
            width: 0,
            height: 0,
            bitmap: Vec::new(),
        };
    };
    let bounds = outlined.px_bounds();
    let width = bounds.width().max(0.0) as usize;
    let height = bounds.height().max(0.0) as usize;
    let mut bitmap = vec![0u8; width * height];
    outlined.draw(|x, y, coverage| {
        let x = x as usize;
        let y = y as usize;
        if x < width && y < height {
            bitmap[y * width + x] = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    });
    Glyph {
        xmin: bounds.min.x as i32,
        ymin: bounds.min.y as i32,
        width,
        height,
        bitmap,
    }
}

fn base_metrics(font: &FontRef<'_>, base_font_px: f32) -> (usize, usize, i32) {
    let px_scale = em_to_px_scale(font, base_font_px);
    let scaled = font.as_scaled(px_scale);
    let advance = scaled
        .h_advance(font.glyph_id('M'))
        .max(scaled.h_advance(font.glyph_id('m')));
    let cell_w = (advance.ceil() as usize).max(1);
    let cell_h = ((scaled.ascent() - scaled.descent() + scaled.line_gap()).ceil() as usize).max(1);
    let baseline = scaled.ascent().round() as i32;
    (cell_w, cell_h, baseline)
}
