//! Cell grid and terminal screen state.

/// A terminal colour: the default palette entry, an indexed colour (0–255) or
/// a 24-bit RGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

const COLOR_MASK: u32 = 0x03ff_ffff;
const CHAR_MASK: u32 = 0x001f_ffff;
const FLAG_BOLD: u32 = 1 << 24;
const FLAG_DIM: u32 = 1 << 25;
const FLAG_UNDERLINE: u32 = 1 << 26;
const FLAG_REVERSE: u32 = 1 << 27;
const FLAG_CONTINUATION: u32 = 1 << 31;

const ATTR_BITS: u32 = 26;
const ATTR_COLOR_MASK: u64 = (1 << ATTR_BITS) - 1;
const ATTR_BG_SHIFT: u32 = ATTR_BITS;
const ATTR_FLAG_SHIFT: u32 = ATTR_BITS * 2;
const ATTR_FLAG_MASK: u64 = 0x0f;

const fn encode_color(color: Color) -> u32 {
    match color {
        Color::Default => 0,
        Color::Indexed(index) => 0x0100_0000 | index as u32,
        Color::Rgb(r, g, b) => 0x0200_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32,
    }
}

const fn decode_color(bits: u32) -> Color {
    match (bits >> 24) & 0x03 {
        1 => Color::Indexed(bits as u8),
        2 => Color::Rgb(
            ((bits >> 16) & 0xff) as u8,
            ((bits >> 8) & 0xff) as u8,
            (bits & 0xff) as u8,
        ),
        _ => Color::Default,
    }
}

/// Graphic rendition attributes packed into 8 bytes:
/// 26 bits fg, 26 bits bg and 4 attribute bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Attrs(u64);

impl Attrs {
    pub const fn new() -> Self {
        Self(0)
    }

    const fn from_parts(fg: Color, bg: Color, flags: u64) -> Self {
        Self(
            (encode_color(fg) as u64 & ATTR_COLOR_MASK)
                | ((encode_color(bg) as u64 & ATTR_COLOR_MASK) << ATTR_BG_SHIFT)
                | ((flags & ATTR_FLAG_MASK) << ATTR_FLAG_SHIFT),
        )
    }

    const fn flags_bits(&self) -> u64 {
        (self.0 >> ATTR_FLAG_SHIFT) & ATTR_FLAG_MASK
    }

    pub const fn fg(&self) -> Color {
        decode_color((self.0 & ATTR_COLOR_MASK) as u32)
    }

    pub fn set_fg(&mut self, color: Color) {
        let encoded = (encode_color(color) & COLOR_MASK) as u64;
        self.0 = (self.0 & !ATTR_COLOR_MASK) | encoded;
    }

    pub const fn bg(&self) -> Color {
        decode_color(((self.0 >> ATTR_BG_SHIFT) & ATTR_COLOR_MASK) as u32)
    }

    pub fn set_bg(&mut self, color: Color) {
        let encoded = ((encode_color(color) & COLOR_MASK) as u64) << ATTR_BG_SHIFT;
        let mask = ATTR_COLOR_MASK << ATTR_BG_SHIFT;
        self.0 = (self.0 & !mask) | encoded;
    }

    pub const fn bold(&self) -> bool {
        self.flags_bits() & 1 != 0
    }

    pub fn set_bold(&mut self, value: bool) {
        self.set_flag(1, value);
    }

    pub const fn dim(&self) -> bool {
        self.flags_bits() & 2 != 0
    }

    pub fn set_dim(&mut self, value: bool) {
        self.set_flag(2, value);
    }

    pub const fn underline(&self) -> bool {
        self.flags_bits() & 4 != 0
    }

    pub fn set_underline(&mut self, value: bool) {
        self.set_flag(4, value);
    }

    pub const fn reverse(&self) -> bool {
        self.flags_bits() & 8 != 0
    }

    pub fn set_reverse(&mut self, value: bool) {
        self.set_flag(8, value);
    }

    fn set_flag(&mut self, bit: u64, value: bool) {
        let shifted = bit << ATTR_FLAG_SHIFT;
        if value {
            self.0 |= shifted;
        } else {
            self.0 &= !shifted;
        }
    }
}

/// One display cell packed into 12 bytes: character + flags + packed colours.
/// Wide characters occupy a leading cell plus one continuation cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    ch_flags: u32,
    fg: u32,
    bg: u32,
}

impl Cell {
    pub const fn new(ch: char, attrs: Attrs, continuation: bool) -> Self {
        let mut flags = ch as u32 & CHAR_MASK;
        if continuation {
            flags |= FLAG_CONTINUATION;
        }
        if attrs.bold() {
            flags |= FLAG_BOLD;
        }
        if attrs.dim() {
            flags |= FLAG_DIM;
        }
        if attrs.underline() {
            flags |= FLAG_UNDERLINE;
        }
        if attrs.reverse() {
            flags |= FLAG_REVERSE;
        }
        Self {
            ch_flags: flags,
            fg: encode_color(attrs.fg()),
            bg: encode_color(attrs.bg()),
        }
    }

    pub const fn blank(attrs: Attrs) -> Self {
        Self::new(' ', attrs, false)
    }

    pub fn ch(&self) -> char {
        char::from_u32(self.ch_flags & CHAR_MASK).unwrap_or(' ')
    }

    pub fn is_continuation(&self) -> bool {
        self.ch_flags & FLAG_CONTINUATION != 0
    }

    pub fn attrs(&self) -> Attrs {
        let mut flags = 0u64;
        if self.ch_flags & FLAG_BOLD != 0 {
            flags |= 1;
        }
        if self.ch_flags & FLAG_DIM != 0 {
            flags |= 2;
        }
        if self.ch_flags & FLAG_UNDERLINE != 0 {
            flags |= 4;
        }
        if self.ch_flags & FLAG_REVERSE != 0 {
            flags |= 8;
        }
        Attrs::from_parts(decode_color(self.fg), decode_color(self.bg), flags)
    }
}

/// A fixed-size screen grid with cursor and drawing operations.
#[derive(Clone, Debug)]
pub struct Grid {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
    col: usize,
    row: usize,
    saved_col: usize,
    saved_row: usize,
    wrap_pending: bool,
    pending_scroll: Vec<Vec<Cell>>,
}

impl Grid {
    /// Create a grid filled with default blank cells.
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Self {
            cols,
            rows,
            cells: vec![Cell::blank(Attrs::new()); cols * rows],
            col: 0,
            row: 0,
            saved_col: 0,
            saved_row: 0,
            wrap_pending: false,
            pending_scroll: Vec::new(),
        }
    }

    pub const fn cols(&self) -> usize {
        self.cols
    }

    pub const fn rows(&self) -> usize {
        self.rows
    }

    pub const fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&Cell> {
        if row < self.rows && col < self.cols {
            Some(&self.cells[row * self.cols + col])
        } else {
            None
        }
    }

    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    pub(crate) fn cells_mut(&mut self) -> &mut [Cell] {
        &mut self.cells
    }

    pub(crate) fn take_scrolled_rows(&mut self) -> Vec<Vec<Cell>> {
        std::mem::take(&mut self.pending_scroll)
    }

    /// Text of one row, replacing continuation cells of wide glyphs with
    /// nothing so the result matches what is visually displayed.
    pub fn row_text(&self, row: usize) -> String {
        let Some(start) = row.checked_mul(self.cols) else {
            return String::new();
        };
        let Some(slice) = self.cells.get(start..start + self.cols) else {
            return String::new();
        };
        slice
            .iter()
            .filter(|cell| !cell.is_continuation())
            .map(Cell::ch)
            .collect()
    }

    /// Resize preserving the top-left region. Out-of-bounds cells are blank.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        if cols == self.cols && rows == self.rows {
            return;
        }
        let mut cells = vec![Cell::blank(Attrs::new()); cols * rows];
        let copy_cols = cols.min(self.cols);
        let copy_rows = rows.min(self.rows);
        for row in 0..copy_rows {
            let src = &self.cells[row * self.cols..row * self.cols + copy_cols];
            let dst = &mut cells[row * cols..row * cols + copy_cols];
            dst.copy_from_slice(src);
        }
        self.cols = cols;
        self.rows = rows;
        self.cells = cells;
        self.row = self.row.min(rows - 1);
        self.col = self.col.min(cols - 1);
        self.saved_row = self.saved_row.min(rows - 1);
        self.saved_col = self.saved_col.min(cols - 1);
        self.wrap_pending = false;
    }

    /// Fill every cell with a blank carrying `attrs`, resetting the cursor.
    pub fn clear_with(&mut self, attrs: Attrs) {
        self.cells.fill(Cell::blank(attrs));
        self.row = 0;
        self.col = 0;
        self.wrap_pending = false;
    }

    pub fn move_cursor(&mut self, row: i32, col: i32) {
        self.row = row.clamp(0, self.rows as i32 - 1) as usize;
        self.col = col.clamp(0, self.cols as i32 - 1) as usize;
        self.wrap_pending = false;
    }

    pub fn set_cursor(&mut self, row: usize, col: usize) {
        self.row = row.min(self.rows - 1);
        self.col = col.min(self.cols - 1);
        self.wrap_pending = false;
    }

    pub fn move_up(&mut self, n: usize) {
        self.move_cursor(self.row as i32 - n as i32, self.col as i32);
    }

    pub fn move_down(&mut self, n: usize) {
        self.move_cursor(self.row as i32 + n as i32, self.col as i32);
    }

    pub fn move_left(&mut self, n: usize) {
        self.move_cursor(self.row as i32, self.col as i32 - n as i32);
    }

    pub fn move_right(&mut self, n: usize) {
        self.move_cursor(self.row as i32, self.col as i32 + n as i32);
    }

    pub fn carriage_return(&mut self) {
        self.col = 0;
        self.wrap_pending = false;
    }

    pub fn backspace(&mut self) {
        self.col = self.col.saturating_sub(1);
        self.wrap_pending = false;
    }

    pub fn tab(&mut self) {
        let stop = (self.col / 8 + 1) * 8;
        self.col = stop.min(self.cols - 1);
        self.wrap_pending = false;
    }

    /// Move down one row, scrolling at the bottom if needed.
    pub fn linefeed(&mut self, blank: Attrs) {
        self.wrap_pending = false;
        if self.row + 1 < self.rows {
            self.row += 1;
        } else {
            self.scroll_up(1, blank);
        }
    }

    /// Move up one row, scrolling down at the top if needed.
    pub fn reverse_index(&mut self, blank: Attrs) {
        self.wrap_pending = false;
        if self.row > 0 {
            self.row -= 1;
        } else {
            self.scroll_down(1, blank);
        }
    }

    /// Scroll the whole screen up by `n` rows, filling the bottom with blank.
    pub fn scroll_up(&mut self, n: usize, blank: Attrs) {
        let n = n.min(self.rows);
        if n == 0 {
            return;
        }
        for row in self.cells[..n * self.cols].chunks(self.cols) {
            self.pending_scroll.push(row.to_vec());
        }
        self.cells.copy_within(n * self.cols.., 0);
        let tail = &mut self.cells[(self.rows - n) * self.cols..];
        tail.fill(Cell::blank(blank));
    }

    /// Scroll the whole screen down by `n` rows, filling the top with blank.
    pub fn scroll_down(&mut self, n: usize, blank: Attrs) {
        let n = n.min(self.rows);
        if n == 0 {
            return;
        }
        self.cells
            .copy_within(..(self.rows - n) * self.cols, n * self.cols);
        let head = &mut self.cells[..n * self.cols];
        head.fill(Cell::blank(blank));
    }

    pub fn save_cursor(&mut self) {
        self.saved_row = self.row;
        self.saved_col = self.col;
    }

    pub fn restore_cursor(&mut self) {
        self.row = self.saved_row.min(self.rows - 1);
        self.col = self.saved_col.min(self.cols - 1);
        self.wrap_pending = false;
    }

    /// Write a printable character at the cursor using the terminal's
    /// autowrap setting.
    pub fn put_char(&mut self, ch: char, attrs: Attrs, autowrap: bool) {
        let width = char_width(ch);
        if width == 0 || width > self.cols {
            return;
        }
        if self.wrap_pending && autowrap {
            self.linefeed(attrs);
            self.col = 0;
        }
        if self.col + width > self.cols {
            if autowrap {
                self.linefeed(attrs);
                self.col = 0;
            } else {
                self.col = self.cols - width;
            }
        }
        self.repair_wide_boundary(self.row, self.col);
        let index = self.row * self.cols + self.col;
        self.cells[index] = Cell::new(ch, attrs, false);
        if width == 2 {
            self.repair_wide_boundary(self.row, self.col + 1);
            self.cells[index + 1] = Cell::new(' ', attrs, true);
        }
        self.col += width;
        if self.col >= self.cols {
            self.col = self.cols - 1;
            self.wrap_pending = autowrap;
        } else {
            self.wrap_pending = false;
        }
    }

    /// If `col` is the continuation cell of a wide glyph, blank its partner
    /// before overwriting it so no orphan half remains.
    fn repair_wide_boundary(&mut self, row: usize, col: usize) {
        if col >= self.cols {
            return;
        }
        let index = row * self.cols + col;
        if self.cells[index].is_continuation() && col > 0 {
            let previous = index - 1;
            let attrs = self.cells[previous].attrs();
            self.cells[previous] = Cell::blank(attrs);
        } else if col + 1 < self.cols && self.cells[index + 1].is_continuation() {
            let next = index + 1;
            let attrs = self.cells[next].attrs();
            self.cells[next] = Cell::blank(attrs);
        }
    }

    /// CSI J — erase in display (`mode` 0, 1 or 2/3).
    pub fn erase_display(&mut self, mode: u16, attrs: Attrs) {
        match mode {
            0 => {
                self.erase_line(0, attrs);
                for row in self.row + 1..self.rows {
                    self.fill_row(row, 0, self.cols, attrs);
                }
            }
            1 => {
                for row in 0..self.row {
                    self.fill_row(row, 0, self.cols, attrs);
                }
                self.erase_line(1, attrs);
            }
            _ => {
                for row in 0..self.rows {
                    self.fill_row(row, 0, self.cols, attrs);
                }
            }
        }
    }

    /// CSI K — erase in line (`mode` 0, 1 or 2).
    pub fn erase_line(&mut self, mode: u16, attrs: Attrs) {
        match mode {
            0 => self.fill_row(self.row, self.col, self.cols, attrs),
            1 => self.fill_row(self.row, 0, self.col + 1, attrs),
            _ => self.fill_row(self.row, 0, self.cols, attrs),
        }
    }

    /// CSI X — erase `n` characters starting at the cursor.
    pub fn erase_chars(&mut self, n: usize, attrs: Attrs) {
        let end = (self.col + n).min(self.cols);
        self.fill_row(self.row, self.col, end, attrs);
    }

    /// CSI @ — insert `n` blank characters at the cursor.
    pub fn insert_chars(&mut self, n: usize, attrs: Attrs) {
        let n = n.min(self.cols - self.col);
        if n == 0 {
            return;
        }
        let start = self.row * self.cols + self.col;
        let end = self.row * self.cols + self.cols;
        self.cells.copy_within(start..end - n, start + n);
        self.cells[start..start + n].fill(Cell::blank(attrs));
    }

    /// CSI P — delete `n` characters at the cursor.
    pub fn delete_chars(&mut self, n: usize, attrs: Attrs) {
        let n = n.min(self.cols - self.col);
        if n == 0 {
            return;
        }
        let start = self.row * self.cols + self.col;
        let end = self.row * self.cols + self.cols;
        self.cells.copy_within(start + n..end, start);
        self.cells[end - n..end].fill(Cell::blank(attrs));
    }

    /// CSI L — insert `n` blank lines at the cursor row.
    pub fn insert_lines(&mut self, n: usize, attrs: Attrs) {
        let n = n.min(self.rows - self.row);
        if n == 0 {
            return;
        }
        let start = self.row * self.cols;
        let end = self.cells.len() - n * self.cols;
        self.cells.copy_within(start..end, start + n * self.cols);
        self.cells[start..start + n * self.cols].fill(Cell::blank(attrs));
    }

    /// CSI M — delete `n` lines at the cursor row.
    pub fn delete_lines(&mut self, n: usize, attrs: Attrs) {
        let n = n.min(self.rows - self.row);
        if n == 0 {
            return;
        }
        let start = self.row * self.cols;
        self.cells.copy_within(start + n * self.cols.., start);
        let tail = self.cells.len() - n * self.cols;
        self.cells[tail..].fill(Cell::blank(attrs));
    }

    fn fill_row(&mut self, row: usize, start: usize, end: usize, attrs: Attrs) {
        if row >= self.rows || start >= end {
            return;
        }
        let base = row * self.cols;
        let end = end.min(self.cols);
        self.cells[base + start..base + end].fill(Cell::blank(attrs));
    }
}

/// Minimal East Asian / combining width calculation for terminal cells.
pub fn char_width(ch: char) -> usize {
    if ch.is_control() {
        return 0;
    }
    unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_layout_sizes() {
        assert_eq!(std::mem::size_of::<Attrs>(), 8);
        assert_eq!(std::mem::size_of::<Cell>(), 12);
    }

    #[test]
    fn attrs_roundtrip_all_colors_and_flags() {
        let mut attrs = Attrs::new();
        attrs.set_fg(Color::Rgb(0x12, 0x34, 0x56));
        attrs.set_bg(Color::Indexed(200));
        attrs.set_bold(true);
        attrs.set_dim(true);
        attrs.set_underline(true);
        attrs.set_reverse(true);
        assert_eq!(attrs.fg(), Color::Rgb(0x12, 0x34, 0x56));
        assert_eq!(attrs.bg(), Color::Indexed(200));
        assert!(attrs.bold() && attrs.dim() && attrs.underline() && attrs.reverse());
        attrs.set_bold(false);
        attrs.set_fg(Color::Default);
        attrs.set_bg(Color::Default);
        assert_eq!(attrs.fg(), Color::Default);
        assert_eq!(attrs.bg(), Color::Default);
        assert!(!attrs.bold());
    }

    #[test]
    fn writes_text_and_wraps_to_next_row() {
        let mut grid = Grid::new(4, 2);
        for ch in "abcdef".chars() {
            grid.put_char(ch, Attrs::new(), true);
        }
        assert_eq!(grid.row_text(0), "abcd");
        assert_eq!(grid.row_text(1), "ef  ");
        assert_eq!(grid.cursor(), (1, 2));
    }

    #[test]
    fn exact_width_write_does_not_scroll_until_next_printable() {
        let mut grid = Grid::new(5, 2);
        grid.set_cursor(0, 0);
        for ch in "abcde".chars() {
            grid.put_char(ch, Attrs::new(), true);
        }
        grid.set_cursor(1, 0);
        for ch in "fghij".chars() {
            grid.put_char(ch, Attrs::new(), true);
        }
        assert_eq!(grid.row_text(0), "abcde");
        assert_eq!(grid.row_text(1), "fghij");
    }

    #[test]
    fn wide_char_uses_continuation_cell_and_is_cleaned_on_overwrite() {
        let mut grid = Grid::new(4, 1);
        let attrs = Attrs::new();
        grid.put_char('中', attrs, true);
        grid.put_char('a', attrs, true);
        assert_eq!(grid.cell(0, 0).unwrap().ch(), '中');
        assert!(grid.cell(0, 1).unwrap().is_continuation());
        assert_eq!(grid.cell(0, 2).unwrap().ch(), 'a');
        grid.set_cursor(0, 1);
        grid.put_char('x', attrs, true);
        assert_eq!(grid.cell(0, 0).unwrap().ch(), ' ');
        assert_eq!(grid.cell(0, 1).unwrap().ch(), 'x');
        assert!(!grid.cell(0, 1).unwrap().is_continuation());
    }

    #[test]
    fn erase_and_scroll_operations_work() {
        let mut grid = Grid::new(3, 3);
        let attrs = Attrs::new();
        grid.set_cursor(0, 0);
        for ch in "abcdefghi".chars() {
            grid.put_char(ch, attrs, true);
        }
        assert_eq!(grid.row_text(0), "abc");
        grid.set_cursor(1, 1);
        grid.erase_display(0, attrs);
        assert_eq!(grid.row_text(0), "abc");
        assert_eq!(grid.row_text(1), "d  ");
        assert_eq!(grid.row_text(2), "   ");

        grid.set_cursor(2, 0);
        grid.linefeed(attrs);
        assert_eq!(grid.row_text(0), "d  ");
        assert_eq!(grid.row_text(1), "   ");
        assert_eq!(grid.row_text(2), "   ");
    }
}
