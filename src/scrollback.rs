//! Bounded scrollback history for normal (`-f`) window mode.
//!
//! Lines scrolled off the top of the main grid are kept in a ring-like deque
//! and can be viewed by wheel scrolling when the terminal application has not
//! enabled mouse reporting.

use crate::grid::{Attrs, Cell, Grid};
use std::collections::VecDeque;

/// Maximum number of history rows retained.
pub const MAX_HISTORY: usize = 2000;
/// Rows moved by one wheel notch.
pub const WHEEL_LINES: usize = 3;

#[derive(Debug)]
pub struct Scrollback {
    rows: VecDeque<Vec<Cell>>,
    offset: usize,
    enabled: bool,
}

impl Scrollback {
    pub fn new() -> Self {
        Self {
            rows: VecDeque::new(),
            offset: 0,
            enabled: true,
        }
    }

    pub(crate) fn record(&mut self, scrolled: Vec<Vec<Cell>>) {
        if self.enabled {
            for row in scrolled {
                self.push_row(row);
            }
        }
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.clear();
        }
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.offset = 0;
    }

    pub fn push_row(&mut self, row: Vec<Cell>) {
        if self.rows.len() == MAX_HISTORY {
            self.rows.pop_front();
            self.offset = self.offset.saturating_sub(1);
        }
        self.rows.push_back(row);
    }

    pub fn scroll_up(&mut self, lines: usize) -> bool {
        let next = (self.offset + lines).min(self.rows.len());
        let changed = next != self.offset;
        self.offset = next;
        changed
    }

    pub fn scroll_down(&mut self, lines: usize) -> bool {
        let next = self.offset.saturating_sub(lines);
        let changed = next != self.offset;
        self.offset = next;
        changed
    }

    pub fn reset_view(&mut self) -> bool {
        let changed = self.offset != 0;
        self.offset = 0;
        changed
    }

    /// Build the visible grid when scrolled back, or `None` at the live view.
    pub fn view_grid(&self, live: &Grid) -> Option<Grid> {
        if self.offset == 0 {
            return None;
        }
        let cols = live.cols();
        let rows = live.rows();
        let history = self.rows.len();
        let offset = self.offset.min(history);
        let top = history - offset;
        let live_cells = live.cells();
        let mut cells = Vec::with_capacity(cols * rows);
        for index in 0..rows {
            let global = top + index;
            if global < history {
                let source = &self.rows[global];
                cells.extend_from_slice(&source[..source.len().min(cols)]);
                let missing = cols.saturating_sub(source.len());
                if missing > 0 {
                    cells.extend(std::iter::repeat_n(Cell::blank(Attrs::new()), missing));
                }
            } else {
                let row = global - history;
                let start = row * cols;
                let end = (start + cols).min(live_cells.len());
                if start < end {
                    cells.extend_from_slice(&live_cells[start..end]);
                }
                let missing = cols.saturating_sub(end.saturating_sub(start));
                if missing > 0 {
                    cells.extend(std::iter::repeat_n(Cell::blank(Attrs::new()), missing));
                }
            }
        }
        let mut view = Grid::new(cols, rows);
        let dst = view.cells_mut();
        let len = dst.len().min(cells.len());
        dst[..len].copy_from_slice(&cells[..len]);
        Some(view)
    }
}

impl Default for Scrollback {
    fn default() -> Self {
        Self::new()
    }
}

impl crate::vt::Terminal {
    /// Only normal (`-f`) window mode keeps scrollback history.
    pub fn set_scrollback_enabled(&mut self, enabled: bool) {
        self.scrollback.set_enabled(enabled);
    }

    pub fn scroll_up(&mut self, lines: usize) -> bool {
        if !self.scrollback.enabled
            || self.alternate()
            || self.mouse_mode() != crate::vt::MouseMode::Off
        {
            return false;
        }
        self.scrollback.scroll_up(lines)
    }

    pub fn scroll_down(&mut self, lines: usize) -> bool {
        if !self.scrollback.enabled || self.alternate() {
            return false;
        }
        self.scrollback.scroll_down(lines)
    }

    pub fn reset_scroll(&mut self) -> bool {
        self.scrollback.reset_view()
    }

    pub fn scroll_offset(&self) -> usize {
        self.scrollback.offset()
    }

    pub fn view_grid(&self) -> Option<Grid> {
        self.scrollback.view_grid(self.grid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vt::Terminal;

    #[test]
    fn captures_scrolled_lines_and_builds_history_view() {
        let mut term = Terminal::new(8, 2);
        term.feed(b"l1\r\nl2\r\nl3\r\nl4\r\n");
        assert_eq!(term.scroll_offset(), 0);
        assert!(term.view_grid().is_none());
        assert!(term.scroll_up(WHEEL_LINES));
        assert_eq!(term.scroll_offset(), 3);
        let view = term.view_grid().expect("history view");
        let row0 = view.row_text(0);
        assert!(row0.starts_with("l1"), "row0={row0:?}");
        assert!(term.scroll_down(2));
        assert_eq!(term.scroll_offset(), 1);
        let view = term.view_grid().expect("history view");
        assert!(view.row_text(0).starts_with("l3"));
        assert!(term.scroll_down(10));
        assert_eq!(term.scroll_offset(), 0);
        assert!(term.view_grid().is_none());
    }

    #[test]
    fn scrollback_is_ignored_for_mouse_reporting_and_alternate_screen() {
        let mut term = Terminal::new(10, 2);
        term.feed(b"\x1b[?1002hl1\r\nl2\r\nl3\r\nl4\r\n");
        assert!(!term.scroll_up(3));
        term.feed(b"\x1b[?1002l\x1b[?1049h");
        assert!(!term.scroll_up(3));
        assert!(!term.scroll_down(3));
        term.set_scrollback_enabled(false);
        assert!(!term.scroll_up(3));
    }

    #[test]
    fn history_is_bounded_and_ring_drops_oldest_with_offset() {
        let mut sb = Scrollback::new();
        for _ in 0..(MAX_HISTORY + 5) {
            sb.push_row(vec![Cell::blank(Default::default()); 2]);
        }
        assert_eq!(sb.rows.len(), MAX_HISTORY);
        assert!(!sb.rows.is_empty());
        assert!(sb.scroll_up(10));
        sb.push_row(vec![Cell::blank(Default::default()); 2]);
        assert_eq!(sb.offset(), 9);
    }
}
