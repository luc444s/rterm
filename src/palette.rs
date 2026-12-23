//! Terminal colour palette (foot-style 25 colour values) and CLI parsing.

use crate::grid::{Attrs, Color};
use crate::render::{ANSI_16, DEFAULT_BG, DEFAULT_FG, ResolvedAttrs, Rgb};

/// Complete palette used by the renderer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub ansi: [Rgb; 16],
    pub selection_fg: Rgb,
    pub selection_bg: Rgb,
    pub jump_fg: Rgb,
    pub jump_bg: Rgb,
    pub urls: Rgb,
    pub cursor_fg: Option<Rgb>,
    pub cursor_bg: Option<Rgb>,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            foreground: DEFAULT_FG,
            background: DEFAULT_BG,
            ansi: ANSI_16,
            selection_fg: DEFAULT_BG,
            selection_bg: DEFAULT_FG,
            jump_fg: ANSI_16[0],
            jump_bg: ANSI_16[3],
            urls: ANSI_16[3],
            cursor_fg: None,
            cursor_bg: None,
        }
    }
}

impl Palette {
    /// Apply one `KEY=VALUE` assignment from `--color`.
    pub fn apply_assignment(&mut self, assignment: &str) -> Result<(), String> {
        let (key, value) = assignment
            .split_once('=')
            .ok_or_else(|| format!("invalid --color '{assignment}' (expected KEY=HEX)"))?;
        let key = key.trim();
        let value = value.trim();
        match key {
            "foreground" | "fg" => self.foreground = parse_hex(value)?,
            "background" | "bg" => self.background = parse_hex(value)?,
            "selection-foreground" | "selection-fg" => self.selection_fg = parse_hex(value)?,
            "selection-background" | "selection-bg" => self.selection_bg = parse_hex(value)?,
            "urls" => self.urls = parse_hex(value)?,
            "jump-labels" => {
                let (fg, bg) = parse_pair(value)?;
                self.jump_fg = fg;
                self.jump_bg = bg;
            }
            "cursor" | "cursor-color" => {
                let (fg, bg) = parse_pair(value)?;
                self.cursor_fg = Some(fg);
                self.cursor_bg = Some(bg);
            }
            _ => {
                if let Some(index) = ansi_key(key) {
                    self.ansi[index] = parse_hex(value)?;
                } else {
                    return Err(format!("unknown --color key '{key}'"));
                }
            }
        }
        Ok(())
    }

    pub fn resolve_color(&self, color: Color, default: Rgb) -> Rgb {
        match color {
            Color::Default => default,
            Color::Indexed(index) => self.indexed_color(index),
            Color::Rgb(r, g, b) => Rgb::new(r, g, b),
        }
    }

    pub fn indexed_color(&self, index: u8) -> Rgb {
        match index {
            0..=15 => self.ansi[index as usize],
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

    pub fn resolve_attrs(&self, attrs: Attrs) -> ResolvedAttrs {
        let mut fg = self.resolve_color(attrs.fg(), self.foreground);
        let bg = self.resolve_color(attrs.bg(), self.background);
        if attrs.bold() {
            fg = mix(fg, Rgb::new(255, 255, 255), 90);
        }
        if attrs.dim() {
            fg = mix(fg, bg, 128);
        }
        let (fg, bg) = if attrs.reverse() { (bg, fg) } else { (fg, bg) };
        ResolvedAttrs {
            fg,
            bg,
            underline: attrs.underline(),
            bold: attrs.bold(),
        }
    }
}

fn mix(a: Rgb, b: Rgb, weight: u32) -> Rgb {
    let w = weight.min(255);
    let inv = 255 - w;
    let ch = |x: u8, y: u8| ((x as u32 * inv + y as u32 * w + 127) / 255) as u8;
    Rgb::new(ch(a.r, b.r), ch(a.g, b.g), ch(a.b, b.b))
}

fn ansi_key(key: &str) -> Option<usize> {
    if let Some(rest) = key.strip_prefix("regular") {
        let n: usize = rest.parse().ok()?;
        return (n < 8).then_some(n);
    }
    if let Some(rest) = key.strip_prefix("bright") {
        let n: usize = rest.parse().ok()?;
        return (n < 8).then_some(8 + n);
    }
    for prefix in ["color", "ansi"] {
        if let Some(rest) = key.strip_prefix(prefix) {
            let n: usize = rest.parse().ok()?;
            if n < 16 {
                return Some(n);
            }
        }
    }
    None
}

pub fn parse_hex(input: &str) -> Result<Rgb, String> {
    let hex = input
        .trim()
        .strip_prefix('#')
        .or_else(|| input.trim().strip_prefix("0x"))
        .unwrap_or(input.trim());
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "invalid colour '{input}' (expected RRGGBB or #RRGGBB)"
        ));
    }
    let value = u32::from_str_radix(hex, 16).map_err(|_| format!("invalid colour '{input}'"))?;
    Ok(Rgb::new(
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    ))
}

fn parse_pair(input: &str) -> Result<(Rgb, Rgb), String> {
    let parts: Vec<&str> = input
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect();
    match parts.as_slice() {
        [fg, bg] => Ok((parse_hex(fg)?, parse_hex(bg)?)),
        _ => Err(format!("expected two colours (FG,BG) but got '{input}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_pairs() {
        assert_eq!(parse_hex("#cdd6f4").unwrap(), Rgb::new(0xcd, 0xd6, 0xf4));
        assert_eq!(parse_hex("1e1e2e").unwrap(), Rgb::new(0x1e, 0x1e, 0x2e));
        assert_eq!(
            parse_pair("1e1e2e,f5e0dc").unwrap(),
            (Rgb::new(0x1e, 0x1e, 0x2e), Rgb::new(0xf5, 0xe0, 0xdc))
        );
        assert!(parse_hex("#fff").is_err());
        assert!(parse_pair("111111").is_err());
    }

    #[test]
    fn applies_all_foot_palette_entries() {
        let mut p = Palette::default();
        p.apply_assignment("foreground=cdd6f4").unwrap();
        p.apply_assignment("background=1e1e2e").unwrap();
        for i in 0..8 {
            p.apply_assignment(&format!("regular{i}=11223{i}")).unwrap();
            p.apply_assignment(&format!("bright{i}=44556{i}")).unwrap();
        }
        p.apply_assignment("selection-foreground=aabbcc").unwrap();
        p.apply_assignment("selection-background=112233").unwrap();
        p.apply_assignment("jump-labels=111111,222222").unwrap();
        p.apply_assignment("urls=334455").unwrap();
        p.apply_assignment("cursor=1e1e2e f5e0dc").unwrap();
        assert_eq!(p.foreground, Rgb::new(0xcd, 0xd6, 0xf4));
        assert_eq!(p.ansi[0], Rgb::new(0x11, 0x22, 0x30));
        assert_eq!(p.ansi[15], Rgb::new(0x44, 0x55, 0x67));
        assert_eq!(p.selection_fg, Rgb::new(0xaa, 0xbb, 0xcc));
        assert_eq!(p.jump_bg, Rgb::new(0x22, 0x22, 0x22));
        assert_eq!(p.urls, Rgb::new(0x33, 0x44, 0x55));
        assert_eq!(p.cursor_fg, Some(Rgb::new(0x1e, 0x1e, 0x2e)));
        assert_eq!(p.cursor_bg, Some(Rgb::new(0xf5, 0xe0, 0xdc)));
        assert!(p.apply_assignment("bogus=000000").is_err());
    }

    #[test]
    fn renderer_uses_custom_default_background() {
        let mut renderer = match crate::render::Renderer::load(None, 1) {
            Ok(renderer) => renderer,
            Err(_) => return,
        };
        let mut palette = Palette::default();
        palette.apply_assignment("background=0a0b0c").unwrap();
        renderer.set_palette(palette.clone());
        let mut grid = crate::grid::Grid::new(1, 1);
        grid.put_char(' ', crate::grid::Attrs::new(), false);
        let (w, h) = renderer.buffer_size(1, 1);
        let mut pixels = vec![0u32; w * h];
        renderer.render_pixels(&grid, false, &mut pixels, w, h);
        assert_eq!(pixels[0], palette.background.pack());
    }

    #[test]
    fn resolves_default_and_ansi_colors_from_palette() {
        let mut p = Palette::default();
        p.apply_assignment("foreground=010203").unwrap();
        p.apply_assignment("background=0a0b0c").unwrap();
        p.apply_assignment("regular1=ff0000").unwrap();
        p.apply_assignment("bright1=00ff00").unwrap();
        assert_eq!(p.resolve_color(Color::Default, p.foreground), p.foreground);
        assert_eq!(
            p.resolve_color(Color::Indexed(1), p.foreground),
            Rgb::new(255, 0, 0)
        );
        assert_eq!(
            p.resolve_color(Color::Indexed(9), p.foreground),
            Rgb::new(0, 255, 0)
        );
    }
}
