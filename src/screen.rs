//! A terminal's two screen buffers. The **primary** buffer is the normal
//! scrolling screen (with scrollback) — your shell. The **alternate** buffer is
//! a separate, scrollback-less canvas that full-screen apps (vim, less, htop)
//! switch to via `\x1b[?1049h` and switch back from via `\x1b[?1049l`, leaving
//! the primary buffer (and your scrollback) untouched so it restores on exit.
//!
//! This is core VT protocol, per terminal. It lives *inside* one terminal; the
//! pane/plugin/compositor layer sits above it (see CLAUDE.md, protocol-vs-policy).

use crate::grid::Grid;

/// How much mouse activity a program has asked to be reported (DEC private modes
/// `?1000/1002/1003`). Each level is a superset of the one before: `Normal` sends
/// button press+release; `ButtonEvent` adds motion *while a button is held* (drag);
/// `AnyEvent` adds motion even with no button down. A program picks one; the last
/// `?...h` wins, and any matching `?...l` returns to `Off`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MouseTracking {
    #[default]
    Off,
    Normal,
    ButtonEvent,
    AnyEvent,
}

/// Per-terminal input modes toggled by the running program via DEC private
/// sequences. These live here (not in `Grid`) because they're terminal-wide —
/// one set shared by the primary and alternate buffers — and because the input
/// side (the window/event loop) reads them while the parser (reader thread) sets
/// them, both through the `Screen`'s existing lock.
#[derive(Clone, Copy, Debug, Default)]
pub struct Modes {
    /// Application cursor keys — DECCKM (`?1`). When set, the cursor keys and
    /// Home/End send the **SS3** form (`ESC O A`) instead of the normal **CSI**
    /// form (`ESC [ A`). This is not cosmetic: `TERM=xterm-256color`'s terminfo
    /// describes the *application* forms (`kcuu1=\EOA`, `khome=\EOH`), and zsh's
    /// line editor turns the mode on at every prompt (`smkx=\E[?1h\E=`), as do
    /// vim/less. Emit the wrong form and those keys match nothing and do nothing.
    pub app_cursor: bool,
    /// Mouse tracking level (`?1000/1002/1003`).
    pub mouse: MouseTracking,
    /// SGR mouse encoding (`?1006`): coordinates as decimal text rather than the
    /// legacy single-byte form, so they aren't capped at 223.
    pub mouse_sgr: bool,
    /// Bracketed paste (`?2004`): wrap pasted text in `ESC[200~ … ESC[201~` so the
    /// program can tell a paste from typing (and not run it line-by-line).
    pub bracketed_paste: bool,
}

pub struct Screen {
    primary: Grid,
    alt: Grid,
    alt_active: bool,
    modes: Modes,
}

impl Screen {
    pub fn new(rows: usize, cols: usize) -> Self {
        let primary = Grid::new(rows, cols);
        let mut alt = Grid::new(rows, cols);
        alt.set_max_scrollback(0); // the alternate screen has no scrollback
        Self {
            primary,
            alt,
            alt_active: false,
            modes: Modes::default(),
        }
    }

    /// The current input modes — read by the event loop to decide whether a mouse
    /// event or a paste goes to the program (encoded) or is handled locally.
    pub fn modes(&self) -> Modes {
        self.modes
    }
    /// Mutable access for the parser to flip modes on `?...h/l`.
    pub fn modes_mut(&mut self) -> &mut Modes {
        &mut self.modes
    }

    /// The buffer currently shown / written to.
    pub fn active(&self) -> &Grid {
        if self.alt_active {
            &self.alt
        } else {
            &self.primary
        }
    }

    pub fn active_mut(&mut self) -> &mut Grid {
        if self.alt_active {
            &mut self.alt
        } else {
            &mut self.primary
        }
    }

    /// Switch to a fresh alternate screen (the primary is left intact).
    pub fn enter_alt(&mut self) {
        if !self.alt_active {
            self.alt.clear();
            self.alt_active = true;
        }
    }

    /// Switch back to the primary screen, which restores automatically since it
    /// was never modified while alt was active.
    pub fn leave_alt(&mut self) {
        self.alt_active = false;
    }

    /// Resize both buffers so a window resize is consistent regardless of which
    /// is active (e.g. SIGWINCH while inside vim). The primary screen *reflows*
    /// (re-wraps lines, nothing lost); the alt screen just truncates, since its
    /// full-screen program repaints everything on SIGWINCH.
    pub fn resize(&mut self, rows: usize, cols: usize) {
        self.primary.reflow_resize(rows, cols);
        self.alt.resize(rows, cols);
    }

    pub fn rows(&self) -> usize {
        self.active().rows
    }
    pub fn cols(&self) -> usize {
        self.active().cols
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_line(g: &mut Grid, s: &str) {
        for ch in s.chars() {
            g.print(ch);
        }
    }

    #[test]
    fn alt_preserves_primary() {
        let mut screen = Screen::new(2, 5);
        type_line(screen.active_mut(), "shell");

        screen.enter_alt();
        // Alt starts blank; drawing here doesn't touch the primary.
        type_line(screen.active_mut(), "vimUI");
        let alt0: String = (0..5).map(|c| screen.active().cell(0, c).ch).collect();
        assert_eq!(alt0, "vimUI");

        screen.leave_alt();
        let prim0: String = (0..5).map(|c| screen.active().cell(0, c).ch).collect();
        assert_eq!(prim0, "shell"); // primary restored intact
    }

    #[test]
    fn alt_has_no_scrollback() {
        let mut screen = Screen::new(2, 3);
        screen.enter_alt();
        // Scroll the alt buffer past its height.
        for line in ["aaa", "bbb", "ccc", "ddd"] {
            type_line(screen.active_mut(), line);
            screen.active_mut().carriage_return();
            screen.active_mut().line_feed();
        }
        // No history accumulated: scrolling up is a no-op.
        screen.active_mut().scroll_view(5);
        assert_eq!(screen.active().view_offset(), 0);
    }

    #[test]
    fn resize_affects_both_buffers() {
        let mut screen = Screen::new(2, 3);
        screen.resize(4, 6);
        assert_eq!((screen.rows(), screen.cols()), (4, 6));
        screen.enter_alt();
        assert_eq!((screen.rows(), screen.cols()), (4, 6)); // alt resized too
    }

    #[test]
    fn resize_reflows_primary_but_not_alt() {
        let mut screen = Screen::new(3, 6);
        type_line(screen.active_mut(), "abcdef");
        screen.resize(3, 2);
        screen.resize(3, 6);
        // Primary: narrowing and widening back loses nothing.
        assert_eq!(screen.active().all_lines_text()[0], "abcdef");

        screen.enter_alt();
        type_line(screen.active_mut(), "uvwxyz");
        screen.resize(3, 2);
        screen.resize(3, 6);
        // Alt: truncated — the full-screen app repaints on SIGWINCH anyway.
        assert_eq!(screen.active().all_lines_text()[0], "uv");
    }
}
