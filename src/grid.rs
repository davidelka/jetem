//! The grid: a rows×cols matrix of [`Cell`]s plus a cursor and the current
//! "pen" (the fg/bg/attrs applied to newly printed characters). This is the
//! in-memory model of what's on screen — the parser mutates it, the renderer
//! reads it.

use std::collections::VecDeque;

use crate::cell::{Cell, Color};

pub struct Grid {
    pub rows: usize,
    pub cols: usize,
    /// Row-major: index = row * cols + col.
    cells: Vec<Cell>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    /// Deferred-wrap flag: set when the last column was just filled. The cursor
    /// stays put until the *next* printable char, which then wraps. This is how
    /// real terminals avoid scrolling early on a perfectly-full line.
    wrap_pending: bool,
    /// Template cell carrying the active fg/bg/attrs (set by SGR sequences).
    pub pen: Cell,
    /// Whether the cursor should be drawn (toggled by DECTCEM `?25 h/l`).
    cursor_visible: bool,
    /// Saved cursor position + pen for DECSC/DECRC (`ESC 7` / `ESC 8`, `CSI s/u`).
    saved_cursor: Option<(usize, usize, Cell, bool)>,
    /// Vertical scroll region (DECSTBM), inclusive 0-based rows. Line feeds at
    /// `scroll_bottom` scroll only `[scroll_top, scroll_bottom]`. Default = whole
    /// screen, in which case an upward scroll also archives to scrollback.
    scroll_top: usize,
    scroll_bottom: usize,
    /// Per screen row: did this row *soft-wrap* — run out of width and continue
    /// on the next row — rather than end with a real newline? Reflow needs this
    /// to tell one long logical line split across rows from separate lines.
    wrapped: Vec<bool>,
    /// Lines that have scrolled off the top, oldest at the front.
    scrollback: VecDeque<Line>,
    max_scrollback: usize,
    /// How many lines we're scrolled up from the live screen (0 = at bottom).
    view_offset: usize,
}

/// One archived row in scrollback: its cells (at the width it had when it
/// scrolled off) plus its soft-wrap flag, so reflow can re-join it.
#[derive(Clone)]
struct Line {
    cells: Vec<Cell>,
    wrapped: bool,
}

/// Collect a row's chars into a string with trailing blanks trimmed (a terminal
/// row is padded with spaces to full width; searching wants the logical text).
fn row_text(chars: impl Iterator<Item = char>) -> String {
    let s: String = chars.collect();
    s.trim_end().to_string()
}

impl Grid {
    pub fn new(rows: usize, cols: usize) -> Self {
        Grid {
            rows,
            cols,
            cells: vec![Cell::default(); rows * cols],
            cursor_row: 0,
            cursor_col: 0,
            wrap_pending: false,
            pen: Cell::default(),
            cursor_visible: true,
            saved_cursor: None,
            scroll_top: 0,
            scroll_bottom: rows - 1,
            wrapped: vec![false; rows],
            scrollback: VecDeque::new(),
            max_scrollback: 1000,
            view_offset: 0,
        }
    }

    fn index(&self, row: usize, col: usize) -> usize {
        row * self.cols + col
    }

    pub fn cell(&self, row: usize, col: usize) -> &Cell {
        &self.cells[self.index(row, col)]
    }

    /// A blank cell that inherits the pen's background (erasing fills with the
    /// current bg color, matching real terminals).
    fn blank(&self) -> Cell {
        Cell {
            ch: ' ',
            fg: Color::Default,
            bg: self.pen.bg,
            attrs: 0,
        }
    }

    // --- printing & control characters -----------------------------------

    /// Write `ch` at the cursor using the current pen, then advance the cursor
    /// (wrapping to the next line at the right edge).
    pub fn print(&mut self, ch: char) {
        // A pending wrap from the previous char takes effect now.
        if self.wrap_pending {
            // This row ran out of width: remember it continues on the next one.
            self.wrapped[self.cursor_row] = true;
            self.cursor_col = 0;
            self.line_feed();
            self.wrap_pending = false;
        }
        let idx = self.index(self.cursor_row, self.cursor_col);
        self.cells[idx] = Cell { ch, ..self.pen };
        // At the right edge, defer the wrap instead of moving now.
        if self.cursor_col + 1 >= self.cols {
            self.wrap_pending = true;
        } else {
            self.cursor_col += 1;
        }
    }

    /// `\n` — move down one row, scrolling the screen if at the bottom.
    pub fn line_feed(&mut self) {
        self.wrap_pending = false;
        if self.cursor_row == self.scroll_bottom {
            // At the bottom margin: scroll the region up by one.
            if self.full_screen_region() {
                self.scroll_up(); // whole screen -> archive the top row
            } else {
                self.scroll_region_up(self.scroll_top, self.scroll_bottom, 1);
            }
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    /// `\r` — return to column 0.
    pub fn carriage_return(&mut self) {
        self.wrap_pending = false;
        self.cursor_col = 0;
    }

    /// `\t` — advance to the next 8-column tab stop.
    pub fn tab(&mut self) {
        let next = ((self.cursor_col / 8) + 1) * 8;
        self.cursor_col = next.min(self.cols - 1);
    }

    /// Backspace — move the cursor left one column (no erase).
    pub fn backspace(&mut self) {
        self.cursor_col = self.cursor_col.saturating_sub(1);
    }

    // --- cursor movement (CSI A/B/C/D, H) --------------------------------

    pub fn move_up(&mut self, n: usize) {
        self.wrap_pending = false;
        self.cursor_row = self.cursor_row.saturating_sub(n);
    }
    pub fn move_down(&mut self, n: usize) {
        self.wrap_pending = false;
        self.cursor_row = (self.cursor_row + n).min(self.rows - 1);
    }
    pub fn move_left(&mut self, n: usize) {
        self.wrap_pending = false;
        self.cursor_col = self.cursor_col.saturating_sub(n);
    }
    pub fn move_right(&mut self, n: usize) {
        self.wrap_pending = false;
        self.cursor_col = (self.cursor_col + n).min(self.cols - 1);
    }

    /// CUP — absolute move; inputs are 0-based and clamped to the grid.
    pub fn move_to(&mut self, row: usize, col: usize) {
        self.wrap_pending = false;
        self.cursor_row = row.min(self.rows - 1);
        self.cursor_col = col.min(self.cols - 1);
    }

    /// CHA — move to an absolute column (0-based), keeping the row.
    pub fn move_to_col(&mut self, col: usize) {
        self.wrap_pending = false;
        self.cursor_col = col.min(self.cols - 1);
    }
    /// VPA — move to an absolute row (0-based), keeping the column.
    pub fn move_to_row(&mut self, row: usize) {
        self.wrap_pending = false;
        self.cursor_row = row.min(self.rows - 1);
    }
    /// CNL — down `n` lines and to column 0.
    pub fn cursor_next_line(&mut self, n: usize) {
        self.move_down(n);
        self.cursor_col = 0;
    }
    /// CPL — up `n` lines and to column 0.
    pub fn cursor_prev_line(&mut self, n: usize) {
        self.move_up(n);
        self.cursor_col = 0;
    }

    // --- in-line editing (CSI @ / P / X) ---------------------------------
    // Line editors (zsh/readline) lean on these to redraw a command line
    // without repainting the whole row.

    /// ICH — insert `n` blank cells at the cursor, shifting the rest of the line
    /// right; cells pushed past the last column are dropped.
    pub fn insert_chars(&mut self, n: usize) {
        self.wrap_pending = false;
        let (row, col, cols) = (self.cursor_row, self.cursor_col, self.cols);
        let n = n.min(cols - col);
        let blank = self.blank();
        // Walk right-to-left so we don't overwrite cells we still need to move.
        for c in (col..cols).rev() {
            let val = if c >= col + n {
                self.cells[self.index(row, c - n)]
            } else {
                blank
            };
            let dst = self.index(row, c);
            self.cells[dst] = val;
        }
    }
    /// DCH — delete `n` cells at the cursor, shifting the rest of the line left
    /// and backfilling the end with blanks.
    pub fn delete_chars(&mut self, n: usize) {
        self.wrap_pending = false;
        let (row, col, cols) = (self.cursor_row, self.cursor_col, self.cols);
        let n = n.min(cols - col);
        let blank = self.blank();
        for c in col..cols {
            let val = if c + n < cols {
                self.cells[self.index(row, c + n)]
            } else {
                blank
            };
            let dst = self.index(row, c);
            self.cells[dst] = val;
        }
    }
    /// ECH — erase (blank) `n` cells from the cursor, without moving anything.
    pub fn erase_chars(&mut self, n: usize) {
        self.wrap_pending = false;
        let (row, col, cols) = (self.cursor_row, self.cursor_col, self.cols);
        let blank = self.blank();
        for c in col..(col + n).min(cols) {
            let idx = self.index(row, c);
            self.cells[idx] = blank;
        }
    }

    // --- save / restore cursor (DECSC / DECRC) ---------------------------

    /// DECSC — remember the cursor position and pen.
    pub fn save_cursor(&mut self) {
        self.saved_cursor = Some((self.cursor_row, self.cursor_col, self.pen, self.wrap_pending));
    }
    /// DECRC — restore what `save_cursor` remembered (no-op if never saved).
    pub fn restore_cursor(&mut self) {
        if let Some((row, col, pen, wrap)) = self.saved_cursor {
            self.cursor_row = row.min(self.rows - 1);
            self.cursor_col = col.min(self.cols - 1);
            self.pen = pen;
            self.wrap_pending = wrap;
        }
    }

    // --- erasing (CSI J / K) ---------------------------------------------

    /// EL — erase in line. mode 0: cursor→end, 1: start→cursor, 2: whole line.
    pub fn erase_in_line(&mut self, mode: u16) {
        let row = self.cursor_row;
        let (start, end) = match mode {
            1 => (0, self.cursor_col + 1),
            2 => (0, self.cols),
            _ => (self.cursor_col, self.cols),
        };
        let blank = self.blank();
        for col in start..end {
            let idx = self.index(row, col);
            self.cells[idx] = blank;
        }
        // Erasing through the end of the row cuts any soft-wrap continuation.
        if mode != 1 {
            self.wrapped[row] = false;
        }
    }

    /// ED — erase in display. mode 0: cursor→end, 1: start→cursor, 2: all.
    pub fn erase_in_display(&mut self, mode: u16) {
        let blank = self.blank();
        let cursor = self.index(self.cursor_row, self.cursor_col);
        let (start, end) = match mode {
            1 => (0, cursor + 1),
            2 | 3 => (0, self.cells.len()),
            _ => (cursor, self.cells.len()),
        };
        for cell in &mut self.cells[start..end] {
            *cell = blank;
        }
        // Rows whose end was erased no longer continue onto the next row.
        let rows = match mode {
            1 => 0..self.cursor_row,
            2 | 3 => 0..self.rows,
            _ => self.cursor_row..self.rows,
        };
        for r in rows {
            self.wrapped[r] = false;
        }
    }

    /// Archive the top row into scrollback, shift everything up, and blank the
    /// new bottom row.
    fn scroll_up(&mut self) {
        let blank = self.blank();
        let top = Line {
            cells: self.cells[0..self.cols].to_vec(),
            wrapped: self.wrapped.remove(0),
        };
        self.wrapped.push(false);
        self.scrollback.push_back(top);
        while self.scrollback.len() > self.max_scrollback {
            self.scrollback.pop_front();
        }
        // If the user is scrolled up, follow the content so their viewport stays
        // anchored on the same lines as new output pushes in.
        if self.view_offset > 0 {
            self.view_offset = (self.view_offset + 1).min(self.scrollback.len());
        }
        self.cells.drain(0..self.cols);
        self.cells.resize(self.rows * self.cols, blank);
    }

    // --- scroll regions (DECSTBM / SU / SD / IL / DL / RI) ----------------

    fn full_screen_region(&self) -> bool {
        self.scroll_top == 0 && self.scroll_bottom == self.rows - 1
    }

    /// DECSTBM — set the top/bottom margins (0-based, inclusive) and home the
    /// cursor. An invalid range (top >= bottom, or out of bounds) resets to the
    /// full screen, matching xterm.
    pub fn set_scroll_region(&mut self, top: usize, bottom: usize) {
        if top < bottom && bottom < self.rows {
            self.scroll_top = top;
            self.scroll_bottom = bottom;
        } else {
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        }
        self.move_to(0, 0);
    }

    /// Shift rows `[top, bottom]` up by `n`: the top `n` rows are discarded (a
    /// partial region has no scrollback), the bottom `n` are blanked.
    fn scroll_region_up(&mut self, top: usize, bottom: usize, n: usize) {
        let n = n.min(bottom - top + 1);
        let blank = self.blank();
        for row in top..=bottom {
            for col in 0..self.cols {
                let val = if row + n <= bottom {
                    self.cells[self.index(row + n, col)]
                } else {
                    blank
                };
                let dst = self.index(row, col);
                self.cells[dst] = val;
            }
            self.wrapped[row] = row + n <= bottom && self.wrapped[row + n];
        }
    }

    /// Shift rows `[top, bottom]` down by `n`: the top `n` rows are blanked, the
    /// bottom `n` are discarded.
    fn scroll_region_down(&mut self, top: usize, bottom: usize, n: usize) {
        let n = n.min(bottom - top + 1);
        let blank = self.blank();
        for row in (top..=bottom).rev() {
            for col in 0..self.cols {
                let val = if row >= top + n {
                    self.cells[self.index(row - n, col)]
                } else {
                    blank
                };
                let dst = self.index(row, col);
                self.cells[dst] = val;
            }
            self.wrapped[row] = row >= top + n && self.wrapped[row - n];
        }
    }

    /// SU — scroll the region up `n` lines (cursor unchanged).
    pub fn scroll_up_n(&mut self, n: usize) {
        self.scroll_region_up(self.scroll_top, self.scroll_bottom, n);
    }
    /// SD — scroll the region down `n` lines (cursor unchanged).
    pub fn scroll_down_n(&mut self, n: usize) {
        self.scroll_region_down(self.scroll_top, self.scroll_bottom, n);
    }

    /// RI — reverse index: cursor up one line, scrolling the region down if it's
    /// sitting on the top margin.
    pub fn reverse_index(&mut self) {
        self.wrap_pending = false;
        if self.cursor_row == self.scroll_top {
            self.scroll_region_down(self.scroll_top, self.scroll_bottom, 1);
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
        }
    }

    /// IL — insert `n` blank lines at the cursor row, pushing lines below down
    /// within the region (only when the cursor is inside the region).
    pub fn insert_lines(&mut self, n: usize) {
        if self.cursor_row < self.scroll_top || self.cursor_row > self.scroll_bottom {
            return;
        }
        self.wrap_pending = false;
        self.scroll_region_down(self.cursor_row, self.scroll_bottom, n);
        self.cursor_col = 0;
    }

    /// DL — delete `n` lines at the cursor row, pulling lines below up within the
    /// region and blanking the bottom.
    pub fn delete_lines(&mut self, n: usize) {
        if self.cursor_row < self.scroll_top || self.cursor_row > self.scroll_bottom {
            return;
        }
        self.wrap_pending = false;
        self.scroll_region_up(self.cursor_row, self.scroll_bottom, n);
        self.cursor_col = 0;
    }

    // --- scrollback & cursor visibility ----------------------------------

    pub fn set_cursor_visible(&mut self, visible: bool) {
        self.cursor_visible = visible;
    }

    /// How many lines are currently in scrollback.
    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    /// Cap scrollback length; 0 disables it (used for the alternate screen).
    pub fn set_max_scrollback(&mut self, max: usize) {
        self.max_scrollback = max;
        while self.scrollback.len() > self.max_scrollback {
            self.scrollback.pop_front();
        }
    }

    /// Blank every cell and reset the cursor/pen/view to a fresh state (used
    /// when entering the alternate screen).
    pub fn clear(&mut self) {
        self.cells.iter_mut().for_each(|c| *c = Cell::default());
        self.wrapped.iter_mut().for_each(|w| *w = false);
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.wrap_pending = false;
        self.pen = Cell::default();
        self.view_offset = 0;
    }
    pub fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }
    pub fn view_offset(&self) -> usize {
        self.view_offset
    }

    /// Scroll the viewport: positive = up into history, negative = back down.
    pub fn scroll_view(&mut self, delta: isize) {
        let max = self.scrollback.len() as isize;
        let next = (self.view_offset as isize + delta).clamp(0, max);
        self.view_offset = next as usize;
    }

    /// Snap back to the live screen (called on keystrokes).
    pub fn reset_view(&mut self) {
        self.view_offset = 0;
    }

    // --- scrollback search support ---------------------------------------

    /// Total number of addressable lines: scrollback history plus the live rows.
    /// "Absolute line" indices used by search run `0..total_lines()`, oldest first.
    pub fn total_lines(&self) -> usize {
        self.scrollback.len() + self.rows
    }

    /// Every line (scrollback then live rows) as trimmed text, in absolute order.
    /// Used by the scrollback-search overlay to find matches.
    pub fn all_lines_text(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.total_lines());
        for line in &self.scrollback {
            out.push(row_text(line.cells.iter().map(|c| c.ch)));
        }
        for r in 0..self.rows {
            out.push(row_text((0..self.cols).map(|c| self.cells[r * self.cols + c].ch)));
        }
        out
    }

    /// Move the viewport so absolute line `abs` sits roughly centered on screen.
    pub fn scroll_to_line(&mut self, abs: usize) {
        let sb = self.scrollback.len();
        let center = self.rows / 2;
        // Screen row r shows absolute line (sb - view_offset + r); solve for the
        // offset that puts `abs` at `center`, then clamp to the scrollable range.
        self.view_offset = (sb + center).saturating_sub(abs).min(sb);
    }

    /// The cell shown at screen position (row, col), accounting for how far the
    /// viewport is scrolled into scrollback. Returned by value (Cell is Copy) so
    /// out-of-range columns in mixed-width scrollback yield a blank safely.
    pub fn visible_cell(&self, row: usize, col: usize) -> Cell {
        if row < self.view_offset {
            let sb = self.scrollback.len() - self.view_offset + row;
            self.scrollback[sb].cells.get(col).copied().unwrap_or_default()
        } else {
            let live = row - self.view_offset;
            self.cells[live * self.cols + col]
        }
    }

    /// Resize with **reflow** — what Ghostty/kitty/Alacritty do for the normal
    /// screen. Rows are re-joined into *logical lines* (consecutive rows linked
    /// by a soft wrap) across scrollback and screen, then re-wrapped at the new
    /// width. Narrowing spreads a long line over more rows; widening joins it
    /// back, so nothing is lost either way. Shrinking the height pushes the top
    /// rows into scrollback (keeping the cursor's line on screen); growing pulls
    /// them back. The cursor stays on the same character.
    ///
    /// Only for the primary screen: full-screen apps on the alternate screen
    /// (vim, htop) redraw themselves on SIGWINCH, so they use `resize`.
    pub fn reflow_resize(&mut self, new_rows: usize, new_cols: usize) {
        let new_rows = new_rows.max(1);
        let new_cols = new_cols.max(1);
        if new_rows == self.rows && new_cols == self.cols {
            return;
        }
        let cols = self.cols;
        // "Empty" for trimming purposes: a plain space with no styling. A
        // space with a background color is visible, so it's kept.
        let is_empty = |c: &Cell| c.ch == ' ' && c.bg == Color::Default && c.attrs == 0;

        // 1. Gather every row, oldest first: scrollback, then the screen down to
        //    the cursor or the last row with content (rows below both are just
        //    unused space and must not turn into content).
        let used = |r: usize| {
            self.wrapped[r] || !self.cells[r * cols..(r + 1) * cols].iter().all(is_empty)
        };
        let last_used = (0..self.rows).rev().find(|&r| used(r)).unwrap_or(0);
        let keep = last_used.max(self.cursor_row) + 1;
        let cursor_abs = self.scrollback.len() + self.cursor_row;
        let mut rows: Vec<(Vec<Cell>, bool)> =
            self.scrollback.drain(..).map(|l| (l.cells, l.wrapped)).collect();
        for r in 0..keep {
            rows.push((self.cells[r * cols..(r + 1) * cols].to_vec(), self.wrapped[r]));
        }

        // 2. Join soft-wrapped rows into logical lines, and note the cursor as
        //    (logical line, offset into it) — a position that survives re-wrapping.
        let mut logical: Vec<Vec<Cell>> = Vec::new();
        let mut cur: Vec<Cell> = Vec::new();
        let mut cursor = (0, 0);
        let mut dangling = false; // last row soft-wrapped into nothing
        for (i, (mut cells, wrapped)) in rows.into_iter().enumerate() {
            if i == cursor_abs {
                cursor = (logical.len(), cur.len() + self.cursor_col);
            }
            if wrapped {
                cur.extend(cells); // a wrapped row is full by definition: keep all of it
            } else {
                while cells.last().is_some_and(is_empty) {
                    cells.pop();
                }
                cur.extend(cells);
                logical.push(std::mem::take(&mut cur));
            }
            dangling = wrapped;
        }
        if dangling {
            logical.push(cur);
        }

        // 3. Re-wrap each logical line at the new width, mapping the cursor.
        let mut out: Vec<(Vec<Cell>, bool)> = Vec::new();
        let (mut cur_row, mut cur_col, mut wrap_pending) = (0, 0, false);
        for (li, line) in logical.iter().enumerate() {
            let start = out.len();
            let mut n_rows = line.len().div_ceil(new_cols).max(1);
            if li == cursor.0 {
                let mut off = cursor.1;
                // A pending wrap means the cursor logically sits *after* the char
                // under it. Keep it pending only if that char still ends a row.
                if self.wrap_pending {
                    if off % new_cols == new_cols - 1 {
                        wrap_pending = true;
                    } else {
                        off += 1;
                    }
                }
                n_rows = n_rows.max(off / new_cols + 1);
                (cur_row, cur_col) = (start + off / new_cols, off % new_cols);
            }
            for k in 0..n_rows {
                let mut row: Vec<Cell> =
                    line.iter().skip(k * new_cols).take(new_cols).copied().collect();
                row.resize(new_cols, Cell::default());
                out.push((row, k + 1 < n_rows));
            }
        }

        // 4. The last `new_rows` rows are the screen (never scrolling the cursor
        //    off the top); everything above becomes scrollback.
        let top = out.len().saturating_sub(new_rows).min(cur_row);
        let mut it = out.into_iter();
        for (cells, wrapped) in it.by_ref().take(top) {
            self.scrollback.push_back(Line { cells, wrapped });
        }
        while self.scrollback.len() > self.max_scrollback {
            self.scrollback.pop_front();
        }
        self.cells = Vec::with_capacity(new_rows * new_cols);
        self.wrapped = Vec::with_capacity(new_rows);
        for (cells, wrapped) in it.take(new_rows) {
            self.cells.extend(cells);
            self.wrapped.push(wrapped);
        }
        self.cells.resize(new_rows * new_cols, Cell::default());
        self.wrapped.resize(new_rows, false);

        self.rows = new_rows;
        self.cols = new_cols;
        self.cursor_row = cur_row - top;
        self.cursor_col = cur_col;
        self.wrap_pending = wrap_pending;
        if let Some((r, c, _, _)) = self.saved_cursor.as_mut() {
            *r = (*r).min(new_rows - 1);
            *c = (*c).min(new_cols - 1);
        }
        self.view_offset = 0;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
    }

    /// Resize by truncation: keep content anchored top-left, drop whatever falls
    /// outside, clamp the cursor. Used for the alternate screen, whose program
    /// repaints everything on SIGWINCH; the primary screen uses `reflow_resize`.
    pub fn resize(&mut self, new_rows: usize, new_cols: usize) {
        let new_rows = new_rows.max(1);
        let new_cols = new_cols.max(1);
        if new_rows == self.rows && new_cols == self.cols {
            return;
        }

        let blank = self.blank();
        let mut next = vec![blank; new_rows * new_cols];
        let copy_rows = self.rows.min(new_rows);
        let copy_cols = self.cols.min(new_cols);
        for r in 0..copy_rows {
            for c in 0..copy_cols {
                next[r * new_cols + c] = self.cells[r * self.cols + c];
            }
        }

        self.cells = next;
        // Truncation doesn't re-join anything, so the flags just follow rows.
        self.wrapped.resize(new_rows, false);
        self.rows = new_rows;
        self.cols = new_cols;
        self.cursor_row = self.cursor_row.min(new_rows - 1);
        self.cursor_col = self.cursor_col.min(new_cols - 1);
        self.wrap_pending = false;
        self.view_offset = 0;
        // A resized screen resets the scroll region to the whole screen; the
        // program re-establishes DECSTBM on its next redraw if it wants one.
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
    }

    // --- debugging / headless rendering ----------------------------------

    /// The text from `from` to `to` (inclusive of `from`, exclusive of `to`),
    /// reading across rows. Used to capture a typed command between OSC marks.
    pub fn text_between(&self, from: (usize, usize), to: (usize, usize)) -> String {
        let (r0, c0) = from;
        let (r1, c1) = to;
        if r1 < r0 || r0 >= self.rows {
            return String::new();
        }
        let mut s = String::new();
        if r0 == r1 {
            for c in c0..c1.min(self.cols) {
                s.push(self.cell(r0, c).ch);
            }
        } else {
            for c in c0..self.cols {
                s.push(self.cell(r0, c).ch);
            }
            for r in (r0 + 1)..r1.min(self.rows) {
                s.push('\n');
                for c in 0..self.cols {
                    s.push(self.cell(r, c).ch);
                }
            }
            if r1 < self.rows {
                s.push('\n');
                for c in 0..c1.min(self.cols) {
                    s.push(self.cell(r1, c).ch);
                }
            }
        }
        s.trim_end().to_string()
    }

    /// Render the grid as plain text (one line per row), for headless dumps.
    pub fn to_text(&self) -> String {
        let mut s = String::with_capacity(self.rows * (self.cols + 1));
        for row in 0..self.rows {
            for col in 0..self.cols {
                s.push(self.cell(row, col).ch);
            }
            if row + 1 < self.rows {
                s.push('\n');
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_advances_and_wraps() {
        let mut g = Grid::new(3, 4);
        for ch in "abcde".chars() {
            g.print(ch);
        }
        // "abcd" fills row 0, "e" wraps to row 1 col 0.
        assert_eq!(g.cell(0, 0).ch, 'a');
        assert_eq!(g.cell(0, 3).ch, 'd');
        assert_eq!(g.cell(1, 0).ch, 'e');
        assert_eq!((g.cursor_row, g.cursor_col), (1, 1));
    }

    #[test]
    fn carriage_return_and_line_feed() {
        let mut g = Grid::new(3, 8);
        for ch in "hi".chars() {
            g.print(ch);
        }
        g.carriage_return();
        g.line_feed();
        assert_eq!((g.cursor_row, g.cursor_col), (1, 0));
    }

    /// Type a string into row 0 starting at col 0.
    fn line(cols: usize, s: &str) -> Grid {
        let mut g = Grid::new(1, cols);
        for ch in s.chars() {
            g.print(ch);
        }
        g
    }
    fn row0(g: &Grid) -> String {
        (0..g.cols).map(|c| g.cell(0, c).ch).collect()
    }

    #[test]
    fn delete_chars_shifts_left_and_backfills() {
        let mut g = line(6, "abcdef");
        g.move_to_col(1); // cursor on 'b'
        g.delete_chars(2); // remove "bc"
        assert_eq!(row0(&g), "adef  ");
    }

    #[test]
    fn insert_chars_shifts_right_and_drops_overflow() {
        let mut g = line(6, "abcdef");
        g.move_to_col(1);
        g.insert_chars(2); // two blanks at col 1; "ef" fall off the end
        assert_eq!(row0(&g), "a  bcd");
    }

    #[test]
    fn erase_chars_blanks_in_place() {
        let mut g = line(6, "abcdef");
        g.move_to_col(2);
        g.erase_chars(3); // blank "cde", cursor unmoved
        assert_eq!(row0(&g), "ab   f");
        assert_eq!(g.cursor_col, 2);
    }

    #[test]
    fn column_and_line_moves() {
        let mut g = Grid::new(4, 8);
        g.move_to(2, 5);
        g.move_to_col(1); // CHA keeps row
        assert_eq!((g.cursor_row, g.cursor_col), (2, 1));
        g.move_to_row(0); // VPA keeps col
        assert_eq!((g.cursor_row, g.cursor_col), (0, 1));
        g.cursor_next_line(2); // down 2, col 0
        assert_eq!((g.cursor_row, g.cursor_col), (2, 0));
    }

    #[test]
    fn save_and_restore_cursor() {
        let mut g = Grid::new(4, 8);
        g.move_to(1, 3);
        g.save_cursor();
        g.move_to(3, 7);
        g.restore_cursor();
        assert_eq!((g.cursor_row, g.cursor_col), (1, 3));
    }

    /// Fill each row of a fresh grid with a distinct letter ("a", "b", …).
    fn lettered(rows: usize, cols: usize) -> Grid {
        let mut g = Grid::new(rows, cols);
        for r in 0..rows {
            g.move_to(r, 0);
            let ch = (b'a' + r as u8) as char;
            for _ in 0..cols {
                g.print(ch);
            }
        }
        g
    }
    fn rows_as_strings(g: &Grid) -> Vec<String> {
        (0..g.rows)
            .map(|r| (0..g.cols).map(|c| g.cell(r, c).ch).collect())
            .collect()
    }

    #[test]
    fn line_feed_scrolls_only_the_region() {
        let mut g = lettered(4, 2); // rows: aa bb cc dd
        g.set_scroll_region(1, 2); // region = rows 1..=2 (homes cursor to 0,0)
        g.move_to(2, 0); // sit on the bottom margin
        g.line_feed(); // region scrolls up: bb<-cc, cc blanked; aa/dd untouched
        assert_eq!(rows_as_strings(&g), ["aa", "cc", "  ", "dd"]);
        assert!(g.scrollback_len() == 0); // a partial region never archives
    }

    #[test]
    fn reverse_index_at_top_margin_scrolls_down() {
        let mut g = lettered(4, 2);
        g.set_scroll_region(1, 2);
        g.move_to(1, 0); // top margin
        g.reverse_index(); // region scrolls down: cc<-bb, bb blanked
        assert_eq!(rows_as_strings(&g), ["aa", "  ", "bb", "dd"]);
    }

    #[test]
    fn insert_and_delete_lines() {
        let mut g = lettered(4, 2); // aa bb cc dd, region = whole screen
        g.move_to(1, 0);
        g.insert_lines(1); // blank line at row 1; cc,dd pushed down, dd falls off
        assert_eq!(rows_as_strings(&g), ["aa", "  ", "bb", "cc"]);
        let mut g = lettered(4, 2);
        g.move_to(1, 0);
        g.delete_lines(1); // remove row 1; cc,dd pull up, bottom blanked
        assert_eq!(rows_as_strings(&g), ["aa", "cc", "dd", "  "]);
    }

    #[test]
    fn scroll_up_down_n() {
        let mut g = lettered(3, 2);
        g.scroll_up_n(1); // whole screen up: bb cc __
        assert_eq!(rows_as_strings(&g), ["bb", "cc", "  "]);
        let mut g = lettered(3, 2);
        g.scroll_down_n(1); // __ aa bb
        assert_eq!(rows_as_strings(&g), ["  ", "aa", "bb"]);
    }

    #[test]
    fn all_lines_text_and_scroll_to_line() {
        let mut g = Grid::new(2, 3);
        for s in ["aaa", "bbb", "ccc"] {
            for ch in s.chars() {
                g.print(ch);
            }
            g.carriage_return();
            g.line_feed();
        }
        // "aaa","bbb" archived to scrollback; live shows "ccc" then a blank row.
        let lines = g.all_lines_text();
        assert_eq!(lines, ["aaa", "bbb", "ccc", ""]);
        assert_eq!(g.total_lines(), g.scrollback_len() + g.rows);
        // Jump to the oldest line: the viewport scrolls up so it's visible.
        g.scroll_to_line(0);
        assert!(g.view_offset() > 0);
        assert_eq!(g.visible_cell(0, 0).ch, 'a');
    }

    #[test]
    fn move_to_clamps() {
        let mut g = Grid::new(3, 4);
        g.move_to(99, 99);
        assert_eq!((g.cursor_row, g.cursor_col), (2, 3));
    }

    #[test]
    fn erase_line_to_end() {
        let mut g = Grid::new(1, 5);
        for ch in "hello".chars() {
            g.print(ch);
        }
        g.move_to(0, 2);
        g.erase_in_line(0); // erase from col 2 to end
        assert_eq!(g.to_text(), "he   ");
    }

    #[test]
    fn scroll_on_overflow() {
        let mut g = Grid::new(2, 3);
        // Fill both rows, then one more line feed scrolls row 0 away.
        for ch in "abcdef".chars() {
            g.print(ch);
        }
        g.carriage_return();
        g.line_feed(); // at bottom -> scroll
        assert_eq!(g.cell(0, 0).ch, 'd'); // old row 1 became row 0
    }

    /// Push three rows through a 2-row grid; the first row lands in scrollback,
    /// and scrolling the view up reveals it on screen row 0.
    #[test]
    fn scrollback_archives_and_views() {
        let mut g = Grid::new(2, 3);
        for line in ["aaa", "bbb", "ccc"] {
            for ch in line.chars() {
                g.print(ch);
            }
            g.carriage_return();
            g.line_feed();
        }
        // "aaa" and "bbb" scrolled into scrollback; live screen shows "ccc".
        assert_eq!(g.view_offset(), 0);
        let live0: String = (0..3).map(|c| g.visible_cell(0, c).ch).collect();
        assert_eq!(live0, "ccc");

        // Up one line: the most-recent archived line "bbb" appears on top,
        // pushing "ccc" down to row 1.
        g.scroll_view(1);
        assert_eq!(g.view_offset(), 1);
        let row0: String = (0..3).map(|c| g.visible_cell(0, c).ch).collect();
        let row1: String = (0..3).map(|c| g.visible_cell(1, c).ch).collect();
        assert_eq!((row0.as_str(), row1.as_str()), ("bbb", "ccc"));

        // Up another line reveals the oldest line "aaa" at the top.
        g.scroll_view(1);
        assert_eq!(g.view_offset(), 2);
        let row0: String = (0..3).map(|c| g.visible_cell(0, c).ch).collect();
        assert_eq!(row0, "aaa");
    }

    #[test]
    fn scroll_view_clamps() {
        let mut g = Grid::new(2, 3);
        g.scroll_view(10); // nothing in scrollback yet
        assert_eq!(g.view_offset(), 0);
        g.scroll_view(-10);
        assert_eq!(g.view_offset(), 0);
    }

    #[test]
    fn cursor_visibility_toggles() {
        let mut g = Grid::new(2, 2);
        assert!(g.cursor_visible());
        g.set_cursor_visible(false);
        assert!(!g.cursor_visible());
    }

    #[test]
    fn resize_grow_preserves_content() {
        let mut g = Grid::new(2, 3);
        for ch in "abc".chars() {
            g.print(ch);
        }
        g.resize(4, 5); // grow both dimensions
        assert_eq!(g.rows, 4);
        assert_eq!(g.cols, 5);
        let row0: String = (0..3).map(|c| g.cell(0, c).ch).collect();
        assert_eq!(row0, "abc"); // top-left content kept
    }

    #[test]
    fn resize_shrink_clamps_cursor() {
        let mut g = Grid::new(5, 5);
        g.move_to(4, 4);
        g.resize(2, 2);
        assert_eq!((g.cursor_row, g.cursor_col), (1, 1)); // clamped into bounds
    }

    #[test]
    fn visible_cell_safe_after_width_change() {
        // Archive a wide line, then shrink width; reading the old line must not panic.
        let mut g = Grid::new(2, 6);
        for ch in "wwwwww".chars() {
            g.print(ch);
        }
        g.carriage_return();
        g.line_feed();
        for ch in "xxxxxx".chars() {
            g.print(ch);
        }
        g.carriage_return();
        g.line_feed(); // "wwwwww" -> scrollback (width 6)
        g.resize(2, 3); // now narrower than the archived line
        g.scroll_view(1);
        // Reading columns 0..3 of the archived wide line is safe and correct.
        let row0: String = (0..3).map(|c| g.visible_cell(0, c).ch).collect();
        assert_eq!(row0, "www");
    }

    // --- reflow (re-wrapping on resize) -----------------------------------

    fn type_str(g: &mut Grid, s: &str) {
        for ch in s.chars() {
            g.print(ch);
        }
    }
    fn newline(g: &mut Grid) {
        g.carriage_return();
        g.line_feed();
    }
    /// Scrollback + screen as trimmed lines, with trailing empty lines dropped.
    fn lines(g: &Grid) -> Vec<String> {
        let mut v = g.all_lines_text();
        while v.last().is_some_and(|l| l.is_empty()) {
            v.pop();
        }
        v
    }

    #[test]
    fn reflow_shrink_then_grow_restores_content() {
        // The reported bug: narrowing the window destroyed everything right of
        // the new edge, so widening it again showed a column of first letters.
        let mut g = Grid::new(4, 10);
        type_str(&mut g, "Applications");
        newline(&mut g);
        type_str(&mut g, "Desktop");
        newline(&mut g);
        g.reflow_resize(4, 1);
        g.reflow_resize(4, 10);
        assert_eq!(lines(&g), vec!["Applicatio", "ns", "Desktop"]);
    }

    #[test]
    fn reflow_narrow_rewraps_long_line() {
        let mut g = Grid::new(4, 8);
        type_str(&mut g, "abcdefgh");
        newline(&mut g);
        g.reflow_resize(4, 4);
        assert_eq!(lines(&g), vec!["abcd", "efgh"]);
    }

    #[test]
    fn reflow_widen_joins_soft_wrapped_rows() {
        let mut g = Grid::new(4, 4);
        type_str(&mut g, "abcdefg"); // soft-wraps into "abcd" / "efg"
        g.reflow_resize(4, 8);
        assert_eq!(lines(&g), vec!["abcdefg"]);
        assert_eq!((g.cursor_row, g.cursor_col), (0, 7)); // right after the 'g'
    }

    #[test]
    fn reflow_keeps_hard_line_breaks() {
        let mut g = Grid::new(4, 4);
        type_str(&mut g, "ab");
        newline(&mut g);
        type_str(&mut g, "cd");
        g.reflow_resize(4, 8);
        assert_eq!(lines(&g), vec!["ab", "cd"]); // a real newline is never joined
    }

    #[test]
    fn reflow_cursor_follows_its_character() {
        let mut g = Grid::new(3, 10);
        type_str(&mut g, "abcdef"); // cursor at (0, 6)
        g.reflow_resize(3, 4);
        assert_eq!((g.cursor_row, g.cursor_col), (1, 2)); // "abcd" / "ef|"
    }

    #[test]
    fn reflow_height_shrink_archives_top_and_grow_restores_it() {
        let mut g = Grid::new(4, 5);
        for (i, l) in ["l0", "l1", "l2", "l3"].iter().enumerate() {
            type_str(&mut g, l);
            if i < 3 {
                newline(&mut g);
            }
        }
        g.reflow_resize(2, 5);
        // The cursor's line stays on screen; the top rows go to scrollback.
        assert_eq!(g.scrollback_len(), 2);
        assert_eq!((g.cursor_row, g.cursor_col), (1, 2));
        assert_eq!(lines(&g), vec!["l0", "l1", "l2", "l3"]);
        g.reflow_resize(4, 5);
        // Growing pulls history back onto the screen.
        assert_eq!(g.scrollback_len(), 0);
        assert_eq!((g.cursor_row, g.cursor_col), (3, 2));
    }

    #[test]
    fn reflow_rewraps_scrollback_too() {
        let mut g = Grid::new(2, 4);
        type_str(&mut g, "abcdef"); // "abcd" / "ef"
        newline(&mut g); // scrolls "abcd" into scrollback
        type_str(&mut g, "x");
        g.reflow_resize(2, 8);
        assert_eq!(lines(&g), vec!["abcdef", "x"]);
    }

    #[test]
    fn reflow_preserves_pending_wrap_semantics() {
        // "abcdefgh" exactly fills 8 cols: the cursor sits on 'h', wrap pending.
        let mut g = Grid::new(3, 8);
        type_str(&mut g, "abcdefgh");
        // Narrowed to 4, 'h' still ends a row, so the wrap stays pending and
        // the next char starts a new row — not a blank row in between.
        g.reflow_resize(3, 4);
        g.print('i');
        assert_eq!(lines(&g), vec!["abcd", "efgh", "i"]);
        // Widened to 16, 'h' is mid-row: the cursor moves just past it instead.
        g.reflow_resize(3, 16);
        assert_eq!(lines(&g), vec!["abcdefghi"]);
        assert_eq!((g.cursor_row, g.cursor_col), (0, 9));
    }

    #[test]
    fn reflow_fresh_screen_keeps_cursor_at_top() {
        // A new shell with a prompt on row 0 must not get pushed down by a resize.
        let mut g = Grid::new(10, 20);
        type_str(&mut g, "$ ");
        g.reflow_resize(20, 30);
        assert_eq!((g.cursor_row, g.cursor_col), (0, 2));
        assert_eq!(g.scrollback_len(), 0);
    }
}
