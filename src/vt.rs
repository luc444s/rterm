//! Incremental VT/ANSI parser feeding a [`Terminal`].
//!
//! Uses `vte::Parser` for byte-level state handling and applies the subset of
//! VT sequences needed by a simple terminal host.

use crate::grid::{Attrs, Color, Grid};
use crate::scrollback::Scrollback;
use vte::{Params, Perform};

/// Mouse reporting mode enabled by DEC private modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseMode {
    #[default]
    Off,
    /// `?1000` — press/release only.
    Click,
    /// `?1002` — press/release plus drag.
    Drag,
    /// `?1003` — any movement.
    Motion,
}

/// Mutable terminal state driven by the `vte` parser callbacks.
struct State {
    main: Grid,
    alt: Grid,
    alternate: bool,
    attrs: Attrs,
    cursor_visible: bool,
    app_cursor_keys: bool,
    autowrap: bool,
    mouse_mode: MouseMode,
    mouse_sgr: bool,
}

impl State {
    fn new(cols: usize, rows: usize) -> Self {
        Self {
            main: Grid::new(cols, rows),
            alt: Grid::new(cols, rows),
            alternate: false,
            attrs: Attrs::new(),
            cursor_visible: true,
            app_cursor_keys: false,
            autowrap: true,
            mouse_mode: MouseMode::Off,
            mouse_sgr: false,
        }
    }

    fn grid(&self) -> &Grid {
        if self.alternate {
            &self.alt
        } else {
            &self.main
        }
    }

    fn grid_mut(&mut self) -> &mut Grid {
        if self.alternate {
            &mut self.alt
        } else {
            &mut self.main
        }
    }

    fn apply_sgr(&mut self, params: &Params) {
        let groups: Vec<&[u16]> = params.iter().collect();
        let mut i = 0;
        while i < groups.len() {
            let code = groups[i][0];
            match code {
                0 => self.attrs = Attrs::new(),
                1 => self.attrs.set_bold(true),
                2 => self.attrs.set_dim(true),
                4 => self.attrs.set_underline(true),
                7 => self.attrs.set_reverse(true),
                22 => {
                    self.attrs.set_bold(false);
                    self.attrs.set_dim(false);
                }
                24 => self.attrs.set_underline(false),
                27 => self.attrs.set_reverse(false),
                30..=37 => self.attrs.set_fg(Color::Indexed((code - 30) as u8)),
                39 => self.attrs.set_fg(Color::Default),
                40..=47 => self.attrs.set_bg(Color::Indexed((code - 40) as u8)),
                49 => self.attrs.set_bg(Color::Default),
                90..=97 => self.attrs.set_fg(Color::Indexed((code - 90 + 8) as u8)),
                100..=107 => self.attrs.set_bg(Color::Indexed((code - 100 + 8) as u8)),
                38 | 48 => {
                    let is_fg = code == 38;
                    if let Some(kind) = groups.get(i + 1).map(|g| g[0]) {
                        match kind {
                            5 => {
                                if let Some(&[n]) = groups.get(i + 2).copied() {
                                    let color = Color::Indexed(n as u8);
                                    if is_fg {
                                        self.attrs.set_fg(color);
                                    } else {
                                        self.attrs.set_bg(color);
                                    }
                                    i += 2;
                                }
                            }
                            2 => {
                                if let (Some(&[r]), Some(&[g]), Some(&[b])) = (
                                    groups.get(i + 2).copied(),
                                    groups.get(i + 3).copied(),
                                    groups.get(i + 4).copied(),
                                ) {
                                    let color = Color::Rgb(r as u8, g as u8, b as u8);
                                    if is_fg {
                                        self.attrs.set_fg(color);
                                    } else {
                                        self.attrs.set_bg(color);
                                    }
                                    i += 4;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// Incremental terminal emulator: feed bytes with [`Terminal::feed`] and inspect
/// the active grid and terminal modes.
pub struct Terminal {
    parser: vte::Parser,
    state: State,
    pub(crate) scrollback: Scrollback,
}

impl Terminal {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            parser: vte::Parser::new(),
            state: State::new(cols, rows),
            scrollback: Scrollback::new(),
        }
    }

    /// Feed raw bytes from the PTY into the incremental parser.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.state, bytes);
        let scrolled = self.state.main.take_scrolled_rows();
        let _ = self.state.alt.take_scrolled_rows();
        self.scrollback.record(scrolled);
    }

    /// Active grid (main or alternate screen).
    pub fn grid(&self) -> &Grid {
        self.state.grid()
    }

    /// Main screen grid even when the alternate screen is active.
    pub fn main_grid(&self) -> &Grid {
        &self.state.main
    }

    /// Alternate screen grid.
    pub fn alt_grid(&self) -> &Grid {
        &self.state.alt
    }

    pub fn alternate(&self) -> bool {
        self.state.alternate
    }

    pub fn attrs(&self) -> Attrs {
        self.state.attrs
    }

    pub fn cursor(&self) -> (usize, usize) {
        self.state.grid().cursor()
    }

    pub fn cursor_visible(&self) -> bool {
        self.state.cursor_visible
    }

    pub fn app_cursor_keys(&self) -> bool {
        self.state.app_cursor_keys
    }

    pub fn autowrap(&self) -> bool {
        self.state.autowrap
    }

    pub fn mouse_mode(&self) -> MouseMode {
        self.state.mouse_mode
    }

    pub fn mouse_sgr(&self) -> bool {
        self.state.mouse_sgr
    }

    /// Resize both screens preserving the top-left region.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let changed = self.state.main.cols() != cols || self.state.main.rows() != rows;
        self.state.main.resize(cols, rows);
        self.state.alt.resize(cols, rows);
        if changed {
            self.scrollback.clear();
        }
    }
}

impl Perform for State {
    fn print(&mut self, c: char) {
        let autowrap = self.autowrap;
        let attrs = self.attrs;
        self.grid_mut().put_char(c, attrs, autowrap);
    }

    fn execute(&mut self, byte: u8) {
        let attrs = self.attrs;
        let grid = self.grid_mut();
        match byte {
            0x08 => grid.backspace(),
            0x09 => grid.tab(),
            0x0a..=0x0c => grid.linefeed(attrs),
            0x0d => grid.carriage_return(),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, action: char) {
        if intermediates == b"?" {
            self.dec_private(params, action);
            return;
        }
        if !intermediates.is_empty() {
            return;
        }
        let param = |index: usize, default: usize| -> usize {
            params
                .iter()
                .nth(index)
                .map(|group| group[0] as usize)
                .filter(|&value| value != 0)
                .unwrap_or(default)
        };
        let attrs = self.attrs;
        match action {
            'A' => self.grid_mut().move_up(param(0, 1)),
            'B' => self.grid_mut().move_down(param(0, 1)),
            'C' => self.grid_mut().move_right(param(0, 1)),
            'D' => self.grid_mut().move_left(param(0, 1)),
            'E' => {
                let n = param(0, 1);
                let row = self.grid().cursor().0;
                self.grid_mut().set_cursor(row + n, 0);
            }
            'F' => {
                let n = param(0, 1);
                let row = self.grid().cursor().0;
                self.grid_mut().set_cursor(row.saturating_sub(n), 0);
            }
            'G' | '`' => {
                let col = param(0, 1);
                let row = self.grid().cursor().0;
                self.grid_mut().set_cursor(row, col - 1);
            }
            'H' | 'f' => {
                let row = param(0, 1);
                let col = param(1, 1);
                self.grid_mut().set_cursor(row - 1, col - 1);
            }
            'J' => {
                let mode = params.iter().next().map(|group| group[0]).unwrap_or(0);
                self.grid_mut().erase_display(mode, attrs);
            }
            'K' => {
                let mode = params.iter().next().map(|group| group[0]).unwrap_or(0);
                self.grid_mut().erase_line(mode, attrs);
            }
            'm' => self.apply_sgr(params),
            's' => self.grid_mut().save_cursor(),
            'u' => self.grid_mut().restore_cursor(),
            '@' => {
                let n = param(0, 1);
                self.grid_mut().insert_chars(n, attrs);
            }
            'P' => {
                let n = param(0, 1);
                self.grid_mut().delete_chars(n, attrs);
            }
            'X' => {
                let n = param(0, 1);
                self.grid_mut().erase_chars(n, attrs);
            }
            'L' => {
                let n = param(0, 1);
                self.grid_mut().insert_lines(n, attrs);
            }
            'M' => {
                let n = param(0, 1);
                self.grid_mut().delete_lines(n, attrs);
            }
            'S' => {
                let n = param(0, 1);
                self.grid_mut().scroll_up(n, attrs);
            }
            'T' => {
                let n = param(0, 1);
                self.grid_mut().scroll_down(n, attrs);
            }
            'd' => {
                let row = param(0, 1);
                let col = self.grid().cursor().1;
                self.grid_mut().set_cursor(row - 1, col);
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, byte: u8) {
        let attrs = self.attrs;
        match byte {
            b'D' => self.grid_mut().linefeed(attrs),
            b'E' => {
                self.grid_mut().linefeed(attrs);
                self.grid_mut().carriage_return();
            }
            b'M' => self.grid_mut().reverse_index(attrs),
            b'7' => self.grid_mut().save_cursor(),
            b'8' => self.grid_mut().restore_cursor(),
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, _params: &[&[u8]], _bell_terminated: bool) {
        // OSC sequences (window title, hyperlinks, palette) are ignored.
    }

    fn hook(&mut self, _params: &Params, _intermediates: &[u8], _ignore: bool, _action: char) {}

    fn put(&mut self, _byte: u8) {}

    fn unhook(&mut self) {}
}

impl State {
    fn dec_private(&mut self, params: &Params, action: char) {
        let enable = match action {
            'h' => true,
            'l' => false,
            _ => return,
        };
        for group in params.iter() {
            let mode = group[0];
            match mode {
                1 => self.app_cursor_keys = enable,
                7 => self.autowrap = enable,
                25 => self.cursor_visible = enable,
                1000 => {
                    self.mouse_mode = if enable {
                        MouseMode::Click
                    } else {
                        MouseMode::Off
                    }
                }
                1002 => {
                    self.mouse_mode = if enable {
                        MouseMode::Drag
                    } else {
                        MouseMode::Off
                    }
                }
                1003 => {
                    self.mouse_mode = if enable {
                        MouseMode::Motion
                    } else {
                        MouseMode::Off
                    }
                }
                1006 => self.mouse_sgr = enable,
                1049 => self.switch_alternate(enable),
                _ => {}
            }
        }
    }

    fn switch_alternate(&mut self, enable: bool) {
        if enable {
            if !self.alternate {
                self.main.save_cursor();
                let attrs = self.attrs;
                self.alt.clear_with(attrs);
                self.alternate = true;
            }
        } else if self.alternate {
            self.alternate = false;
            self.main.restore_cursor();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(cols: usize, rows: usize) -> Terminal {
        Terminal::new(cols, rows)
    }

    #[test]
    fn prints_text_and_handles_c0_controls() {
        let mut t = term(8, 3);
        t.feed(b"abc\r\ndef");
        assert_eq!(t.grid().row_text(0), "abc     ");
        assert_eq!(t.grid().row_text(1), "def     ");
        assert_eq!(t.cursor(), (1, 3));

        t.feed(b"\x08X");
        assert_eq!(t.grid().row_text(1), "deX     ");
        t.feed(b"\tY");
        t.feed(b"\nZ");
        assert_eq!(t.grid().row_text(2), "       Z");
    }

    #[test]
    fn incremental_feed_across_sequence_boundaries() {
        let mut t = term(5, 2);
        t.feed(b"\x1b[31");
        t.feed(b"mAB");
        assert_eq!(t.grid().row_text(0), "AB   ");
        assert_eq!(t.grid().cell(0, 0).unwrap().attrs().fg(), Color::Indexed(1));
    }

    #[test]
    fn cursor_movement_and_position() {
        let mut t = term(10, 5);
        t.feed(b"\x1b[3;4HX");
        assert_eq!(t.grid().cell(2, 3).unwrap().ch(), 'X');
        assert_eq!(t.cursor(), (2, 4));
        t.feed(b"\x1b[2A\x1b[2DY");
        assert_eq!(t.grid().cell(0, 2).unwrap().ch(), 'Y');
        t.feed(b"\x1b[2B\x1b[1CZ");
        assert_eq!(t.grid().cell(2, 4).unwrap().ch(), 'Z');
        t.feed(b"\x1b[2;1fQ");
        assert_eq!(t.grid().cell(1, 0).unwrap().ch(), 'Q');
        t.feed(b"\x1b[5d\x1b[3GR");
        assert_eq!(t.grid().cell(4, 2).unwrap().ch(), 'R');
        t.feed(b"\x1b[2E\x1b[2FS");
        assert_eq!(t.grid().cell(2, 0).unwrap().ch(), 'S');
    }

    #[test]
    fn sgr_colors_and_attributes() {
        let mut t = term(20, 2);
        t.feed(b"\x1b[1;2;4;7;31;42mA");
        let a = t.grid().cell(0, 0).unwrap().attrs();
        assert!(a.bold() && a.dim() && a.underline() && a.reverse());
        assert_eq!(a.fg(), Color::Indexed(1));
        assert_eq!(a.bg(), Color::Indexed(2));

        t.feed(b"\x1b[0m\x1b[91;104mB");
        let b = t.grid().cell(0, 1).unwrap().attrs();
        assert_eq!(b.fg(), Color::Indexed(9));
        assert_eq!(b.bg(), Color::Indexed(12));
        assert!(!b.bold() && !b.dim() && !b.underline() && !b.reverse());

        t.feed(b"\x1b[39;49m\x1b[38;5;200m\x1b[48;5;17mC");
        let c = t.grid().cell(0, 2).unwrap().attrs();
        assert_eq!(c.fg(), Color::Indexed(200));
        assert_eq!(c.bg(), Color::Indexed(17));

        t.feed(b"\x1b[38;2;10;20;30m\x1b[48;2;40;50;60mD");
        let d = t.grid().cell(0, 3).unwrap().attrs();
        assert_eq!(d.fg(), Color::Rgb(10, 20, 30));
        assert_eq!(d.bg(), Color::Rgb(40, 50, 60));

        t.feed(b"\x1b[39;49mE");
        let e = t.grid().cell(0, 4).unwrap().attrs();
        assert_eq!(e.fg(), Color::Default);
        assert_eq!(e.bg(), Color::Default);
    }

    #[test]
    fn erase_and_edit_sequences() {
        let mut t = term(4, 3);
        t.feed(b"abcdefghijkl");
        assert_eq!(t.grid().row_text(0), "abcd");
        assert_eq!(t.grid().row_text(1), "efgh");
        assert_eq!(t.grid().row_text(2), "ijkl");

        t.feed(b"\x1b[2;2H\x1b[1K");
        assert_eq!(t.grid().row_text(1), "  gh");

        t.feed(b"\x1b[1;1H\x1b[2@");
        assert_eq!(t.grid().row_text(0), "  ab");
        t.feed(b"\x1b[1;1H\x1b[2P");
        assert_eq!(t.grid().row_text(0), "ab  ");
        t.feed(b"\x1b[1;1H\x1b[2X");
        assert_eq!(t.grid().row_text(0), "    ");

        t.feed(b"\x1b[1;1HZ\x1b[1L");
        assert_eq!(t.grid().row_text(0), "    ");
        assert_eq!(t.grid().row_text(1), "Z   ");
        t.feed(b"\x1b[1M");
        assert_eq!(t.grid().row_text(0), "Z   ");
        assert_eq!(t.grid().row_text(1), "  gh");

        t.feed(b"\x1b[1;4Ha\x1b[1S");
        assert_eq!(t.grid().row_text(0), "  gh");
        assert_eq!(t.grid().row_text(2), "    ");
        t.feed(b"\x1b[1T");
        assert_eq!(t.grid().row_text(0), "    ");
        assert_eq!(t.grid().row_text(1), "  gh");
    }

    #[test]
    fn alternate_screen_saves_and_restores_cursor() {
        let mut t = term(6, 2);
        t.feed(b"main\x1b[2;3H");
        assert!(!t.alternate());
        t.feed(b"\x1b[?1049h");
        assert!(t.alternate());
        assert_eq!(t.grid().row_text(0), "      ");
        t.feed(b"\x1b[1;1HALT");
        assert_eq!(t.grid().row_text(0), "ALT   ");
        assert_eq!(t.main_grid().row_text(0), "main  ");
        t.feed(b"\x1b[?1049l");
        assert!(!t.alternate());
        assert_eq!(t.grid().row_text(0), "main  ");
        assert_eq!(t.cursor(), (1, 2));
    }

    #[test]
    fn cursor_keyboard_mouse_autowrap_modes_and_osc() {
        let mut t = term(4, 2);
        assert!(t.cursor_visible());
        assert!(!t.app_cursor_keys());
        assert!(t.autowrap());
        assert_eq!(t.mouse_mode(), MouseMode::Off);
        assert!(!t.mouse_sgr());

        t.feed(b"\x1b[?25l\x1b[?1h\x1b[?1000h\x1b[?1006h");
        assert!(!t.cursor_visible());
        assert!(t.app_cursor_keys());
        assert_eq!(t.mouse_mode(), MouseMode::Click);
        assert!(t.mouse_sgr());

        t.feed(b"\x1b[?1002h\x1b[?1003h");
        assert_eq!(t.mouse_mode(), MouseMode::Motion);
        t.feed(b"\x1b[?1000l");
        assert_eq!(t.mouse_mode(), MouseMode::Off);

        // OSC for window title is ignored without disturbing the screen.
        t.feed(b"\x1b]0;title\x07OK");
        assert_eq!(t.grid().row_text(0), "OK  ");

        // Autowrap disabled: writing at the last column overwrites it.
        t.feed(b"\x1b[?7l\x1b[1;4Habc");
        assert_eq!(t.grid().row_text(0), "OK c");
        t.feed(b"\x1b[?7h\x1b[1;4HQRS");
        assert_eq!(t.grid().row_text(0), "OK Q");
        assert_eq!(t.grid().row_text(1), "RS  ");
    }

    #[test]
    fn resize_preserves_top_left_content() {
        let mut t = term(4, 2);
        t.feed(b"abcd");
        t.feed(b"\x1b[2;1Hefgh");
        t.resize(6, 3);
        assert_eq!(t.grid().cols(), 6);
        assert_eq!(t.grid().rows(), 3);
        assert_eq!(t.grid().row_text(0), "abcd  ");
        assert_eq!(t.grid().row_text(1), "efgh  ");
        assert_eq!(t.grid().row_text(2), "      ");
    }
}
