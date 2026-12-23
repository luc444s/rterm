use rterm::grid::{Attrs, Color, Grid};
use rterm::render::{
    Canvas, DEFAULT_BG, DEFAULT_FG, Glyph, GlyphCache, Renderer, Rgb, resolve_attrs, resolve_color,
};

#[test]
fn resolves_default_indexed_and_rgb_colors() {
    assert_eq!(resolve_color(Color::Default, DEFAULT_FG), DEFAULT_FG);
    assert_eq!(
        resolve_color(Color::Indexed(1), DEFAULT_FG),
        Rgb::new(205, 0, 0)
    );
    assert_eq!(
        resolve_color(Color::Indexed(16), DEFAULT_FG),
        Rgb::new(0, 0, 0)
    );
    assert_eq!(
        resolve_color(Color::Indexed(231), DEFAULT_FG),
        Rgb::new(255, 255, 255)
    );
    assert_eq!(
        resolve_color(Color::Indexed(196), DEFAULT_FG),
        Rgb::new(255, 0, 0)
    );
    assert_eq!(
        resolve_color(Color::Indexed(232), DEFAULT_FG),
        Rgb::new(8, 8, 8)
    );
    assert_eq!(
        resolve_color(Color::Rgb(1, 2, 3), DEFAULT_FG),
        Rgb::new(1, 2, 3)
    );
}

#[test]
fn resolves_attrs_bold_dim_underline_and_reverse() {
    let mut attrs = Attrs::new();
    attrs.set_fg(Color::Indexed(2));
    attrs.set_bg(Color::Indexed(4));
    let normal = resolve_attrs(attrs);
    assert_eq!(normal.fg, Rgb::new(0, 205, 0));
    assert_eq!(normal.bg, Rgb::new(0, 0, 238));
    assert!(!normal.underline);

    let mut bold = attrs;
    bold.set_bold(true);
    assert_ne!(resolve_attrs(bold).fg, normal.fg);
    assert_eq!(resolve_attrs(bold).bg, normal.bg);

    let mut dim = attrs;
    dim.set_dim(true);
    assert_ne!(resolve_attrs(dim).fg, normal.fg);

    let mut underline = attrs;
    underline.set_underline(true);
    assert!(resolve_attrs(underline).underline);

    let mut reverse = attrs;
    reverse.set_reverse(true);
    let rev = resolve_attrs(reverse);
    assert_eq!(rev.fg, normal.bg);
    assert_eq!(rev.bg, normal.fg);
}

#[test]
fn canvas_fills_and_clips_rectangles() {
    let mut canvas = Canvas::new(4, 3);
    canvas.fill(Rgb::new(10, 20, 30));
    assert!(
        canvas
            .pixels()
            .iter()
            .all(|&p| p == Rgb::new(10, 20, 30).pack())
    );

    canvas.fill_rect(-2, 1, 4, 1, Rgb::new(200, 0, 0));
    assert_eq!(canvas.pixels()[0], Rgb::new(10, 20, 30).pack());
    assert_eq!(canvas.pixels()[4], Rgb::new(200, 0, 0).pack());
    assert_eq!(canvas.pixels()[5], Rgb::new(200, 0, 0).pack());
    assert_eq!(canvas.pixels()[6], Rgb::new(10, 20, 30).pack());

    canvas.fill_rect(1, 1, 2, 1, Rgb::new(0, 255, 0));
    assert_eq!(canvas.pixels()[4], Rgb::new(200, 0, 0).pack());
    assert_eq!(canvas.pixels()[5], Rgb::new(0, 255, 0).pack());
    assert_eq!(canvas.pixels()[6], Rgb::new(0, 255, 0).pack());

    canvas.blend_pixel(0, 0, Rgb::new(255, 255, 255), 255);
    assert_eq!(canvas.pixels()[0], Rgb::new(255, 255, 255).pack());
    canvas.blend_pixel(-1, 0, Rgb::new(255, 255, 255), 255);
    canvas.blend_pixel(10, 10, Rgb::new(255, 255, 255), 255);
}

#[test]
fn glyph_cache_reuses_entries_per_scale() {
    use std::cell::Cell;

    let calls = Cell::new(0);
    let mut cache = GlyphCache::new();
    let make = || {
        calls.set(calls.get() + 1);
        Glyph {
            xmin: 0,
            ymin: 0,
            width: 1,
            height: 1,
            bitmap: vec![255],
        }
    };
    let first = cache.get_or_insert('A', 1, make).clone();
    let second = cache.get_or_insert('A', 1, make).clone();
    assert_eq!(first, second);
    assert_eq!(calls.get(), 1);
    assert_eq!(cache.len(), 1);

    cache.get_or_insert('A', 2, make);
    assert_eq!(calls.get(), 2);
    assert_eq!(cache.len(), 2);

    cache.get_or_insert('B', 1, make);
    assert_eq!(calls.get(), 3);
    assert_eq!(cache.len(), 3);
    cache.clear();
    assert!(cache.is_empty());
}

#[test]
fn pack_uses_argb_byte_order_for_shm() {
    let packed = Rgb::new(0x12, 0x34, 0x56).pack();
    assert_eq!(packed.to_le_bytes(), [0x56, 0x34, 0x12, 0xFF]);
}

#[test]
fn renders_text_background_leftover_and_cursor_block() {
    let Ok(mut renderer) = Renderer::load(None, 1) else {
        return; // no system font available in this environment
    };
    let mut grid = Grid::new(4, 2);
    let mut attrs = Attrs::new();
    attrs.set_fg(Color::Rgb(255, 0, 0));
    attrs.set_bg(Color::Rgb(0, 0, 64));
    grid.put_char('A', attrs, false);
    grid.put_char('中', attrs, false);
    grid.set_cursor(1, 1);

    let mut canvas = Canvas::new(0, 0);
    renderer.render_grid(&grid, true, &mut canvas);
    let (cw, ch) = renderer.cell_size();
    assert_eq!(canvas.width(), cw * 4);
    assert_eq!(canvas.height(), ch * 2);

    let bg = Rgb::new(0, 0, 64).pack();
    let width = canvas.width();
    let text_pixels = (0..ch)
        .flat_map(|y| (0..cw).map(move |x| y * width + x))
        .filter(|&i| canvas.pixels()[i] != bg)
        .count();
    assert!(
        text_pixels > 0,
        "glyph should paint pixels over its cell bg"
    );

    // Untouched cell keeps the canvas default background.
    assert_eq!(canvas.pixels()[canvas.width() * ch], DEFAULT_BG.pack());
    // Cursor block fills its whole blank cell with the foreground colour.
    let cursor_color = resolve_attrs(Attrs::new()).fg.pack();
    for y in ch..ch * 2 {
        for x in cw..cw * 2 {
            assert_eq!(
                canvas.pixels()[y * canvas.width() + x],
                cursor_color,
                "cursor pixel ({x},{y})"
            );
        }
    }
}

#[test]
fn renders_directly_into_borrowed_slice() {
    let Ok(mut renderer) = Renderer::load(None, 1) else {
        return; // no system font available in this environment
    };
    let mut grid = Grid::new(3, 1);
    grid.put_char('A', Attrs::new(), false);
    let (width, height) = renderer.buffer_size(3, 1);
    let mut pixels = vec![0u32; width * height];
    renderer.render_pixels(&grid, false, &mut pixels, width, height);

    let bg = DEFAULT_BG.pack();
    assert!(pixels.iter().any(|&p| p != bg), "glyph should paint pixels");
    let (cw, ch) = renderer.cell_size();
    let blank_x = 2 * cw + cw / 2;
    assert_eq!(pixels[blank_x], bg, "untouched cell keeps background");
    assert_eq!(pixels[(ch - 1) * width + blank_x], bg);
}

#[test]
fn packs_rgb565_and_blends_without_panicking() {
    use rterm::render::{PixelFormat, Rgb565};
    assert_eq!(Rgb::new(255, 0, 0).pack565(), 0xF800);
    assert_eq!(Rgb::new(0, 255, 0).pack565(), 0x07E0);
    assert_eq!(Rgb::new(0, 0, 255).pack565(), 0x001F);
    assert_eq!(Rgb::new(255, 255, 255).pack565(), 0xFFFF);
    let bg = Rgb::new(30, 30, 46).pack565();
    let out = <Rgb565 as PixelFormat>::blend(bg, Rgb::new(205, 214, 244), 128);
    assert_ne!(out, bg);
    assert_eq!(<Rgb565 as PixelFormat>::blend(bg, Rgb::new(1, 2, 3), 0), bg);
}

#[test]
fn renders_565_into_borrowed_slice() {
    let Ok(mut renderer) = Renderer::load(None, 1) else {
        return;
    };
    let mut grid = Grid::new(3, 1);
    let mut attrs = Attrs::new();
    attrs.set_bg(Color::Rgb(10, 20, 30));
    grid.put_char('A', attrs, false);
    let (width, height) = renderer.buffer_size(3, 1);
    let mut pixels = vec![0u16; width * height];
    renderer.render_pixels_565(&grid, false, &mut pixels, width, height, None);
    let bg = Rgb::new(10, 20, 30).pack565();
    let (cw, ch) = renderer.cell_size();
    assert_eq!(pixels[0], bg);
    assert!(pixels[..cw * ch].iter().any(|&p| p != bg));
    assert_eq!(pixels[cw], DEFAULT_BG.pack565());
}

#[test]
fn renders_only_selected_rows_and_leaves_other_rows_untouched() {
    let Ok(mut renderer) = Renderer::load(None, 1) else {
        return;
    };
    let mut grid = Grid::new(3, 2);
    for ch in "abc".chars() {
        grid.put_char(ch, Attrs::new(), false);
    }
    grid.set_cursor(1, 0);
    for ch in "def".chars() {
        grid.put_char(ch, Attrs::new(), false);
    }
    let (width, height) = renderer.buffer_size(3, 2);
    let mut pixels = vec![0xDEAD_BEEFu32; width * height];
    renderer.render_pixels_argb_rows(&grid, false, &mut pixels, width, height, Some(&[0]));
    let (_, ch) = renderer.cell_size();
    let first_row = width * ch;
    assert_ne!(pixels[0], 0xDEAD_BEEF);
    assert!(pixels[first_row..].iter().all(|&p| p == 0xDEAD_BEEF));
}

#[test]
fn font_px_option_scales_cells_independently_of_hi_dpi_scale() {
    let Ok(default) = Renderer::load(None, 1) else {
        return;
    };
    let small = Renderer::load_with_font_px(None, 1, Some(11.0)).expect("load small font");
    let (dw, dh) = default.cell_size();
    let (sw, sh) = small.cell_size();
    assert!(
        sw < dw && sh < dh,
        "11px cell {sw}x{sh} should be smaller than 16px {dw}x{dh}"
    );

    let doubled = Renderer::load_with_font_px(None, 2, Some(11.0)).expect("load scaled font");
    let (dcw, dch) = doubled.cell_size();
    assert_eq!((dcw, dch), (sw * 2, sh * 2));

    assert!(Renderer::load_with_font_px(None, 1, Some(0.0)).is_err());
    assert!(Renderer::load_with_font_px(None, 1, Some(f32::NAN)).is_err());
}

#[test]
fn renders_titlebar_with_text_and_buttons() {
    let Ok(mut renderer) = Renderer::load(None, 1) else {
        return;
    };
    let width = 320;
    let height = 28;
    let mut pixels = vec![0u32; width * height];
    renderer.render_titlebar_argb(&mut pixels, width, height, "Roxi");
    let bg = pixels[0];
    assert!(pixels.iter().any(|&p| p != bg));
    let close = pixels[height / 2 * width + (width - height / 2)];
    assert_ne!(close, bg);
    assert_ne!(close, pixels[height / 2 * width + height]);
}
