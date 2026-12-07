//! Software renderer: paints the [`Grid`] into a flat `u32` framebuffer
//! (`0x00RRGGBB` per pixel, what softbuffer expects). For each cell we fill the
//! background, then blend the glyph's coverage bitmap on top in the fg color.

use crate::cell::{attr, Color};
use crate::font::Font;
use crate::grid::Grid;
use crate::pane::Rect;
use crate::selection::Selection;
use crate::theme::Theme;

type Rgb = (u8, u8, u8);

/// Resolve a logical [`Color`] to concrete RGB, using the theme's palette for the
/// 16 ANSI indices and `default` for `Color::Default`.
fn resolve(c: Color, default: Rgb, palette: &[crate::theme::Col; 16]) -> Rgb {
    match c {
        Color::Default => default,
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(i) if (i as usize) < 16 => palette[i as usize].rgb(),
        Color::Indexed(i) => xterm_256(i),
    }
}

/// xterm's 256-color map for indices 16–255 (6×6×6 cube, then a grey ramp).
fn xterm_256(i: u8) -> Rgb {
    if i < 232 {
        let i = i - 16;
        let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
        (step(i / 36), step((i / 6) % 6), step(i % 6))
    } else {
        let v = 8 + (i - 232) * 10;
        (v, v, v)
    }
}

fn pack((r, g, b): Rgb) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// Blend `fg` over an existing packed pixel by `coverage` (0–255).
fn blend(fg: Rgb, dst: u32, coverage: u8) -> u32 {
    let a = coverage as u32;
    let inv = 255 - a;
    let dr = (dst >> 16) & 0xff;
    let dg = (dst >> 8) & 0xff;
    let db = dst & 0xff;
    let r = (fg.0 as u32 * a + dr * inv) / 255;
    let g = (fg.1 as u32 * a + dg * inv) / 255;
    let b = (fg.2 as u32 * a + db * inv) / 255;
    (r << 16) | (g << 8) | b
}

/// Paint `grid` into the `rect` sub-region of `buf` (a `width * height`
/// framebuffer). The caller clears any gaps between panes. `focused` gates the
/// block cursor so only the active pane shows one.
#[allow(clippy::too_many_arguments)]
pub fn paint(
    buf: &mut [u32],
    width: usize,
    height: usize,
    rect: Rect,
    grid: &Grid,
    font: &mut Font,
    focused: bool,
    sel: Option<&Selection>,
    search: Option<&crate::search::Search>,
    mut highlight: Option<&mut crate::highlight::HighlightCache>,
    theme: &Theme,
) {
    let (cw, ch_, base) = (font.cell_w, font.cell_h, font.baseline);
    let fg_default = theme.terminal.fg.rgb();
    let bg_default = theme.terminal.bg.rgb();
    let palette = &theme.terminal.palette;

    // Clear this pane's background.
    fill_rect(buf, width, height, rect.x, rect.y, rect.w, rect.h, pack(bg_default));

    // The block cursor shows only on the focused pane's live screen (not while
    // scrolled into history) and only when the program hasn't hidden it.
    let show_cursor = focused && grid.view_offset() == 0 && grid.cursor_visible();

    for row in 0..grid.rows {
        // In-process highlighter (see highlight.rs): turn this row's spans
        // into a per-column color override. Only the plugin's *opinion* —
        // applied below to default-colored cells only.
        let mut tint: Vec<Option<Rgb>> = vec![None; grid.cols];
        if let Some(hl) = highlight.as_deref_mut() {
            let text: String = (0..grid.cols).map(|c| grid.visible_cell(row, c).ch).collect();
            for span in hl.spans(text.trim_end()) {
                for t in &mut tint[span.start..span.end] {
                    *t = Some(span.fg);
                }
            }
        }

        for col in 0..grid.cols {
            let cell = grid.visible_cell(row, col);
            let bold = cell.attrs & attr::BOLD != 0;
            let mut fg = match tint[col] {
                Some(rgb) if cell.fg == Color::Default => rgb,
                _ => resolve(cell.fg, fg_default, palette),
            };
            let mut bg = resolve(cell.bg, bg_default, palette);

            // Bold + a base ANSI color (0–7) conventionally renders bright (8–15).
            if bold {
                if let Color::Indexed(i) = cell.fg {
                    if i < 8 {
                        fg = palette[(i + 8) as usize].rgb();
                    }
                }
            }

            // Reverse video and the block cursor both swap fg/bg.
            let is_cursor = show_cursor && row == grid.cursor_row && col == grid.cursor_col;
            if (cell.attrs & attr::REVERSE != 0) ^ is_cursor {
                std::mem::swap(&mut fg, &mut bg);
            }

            // Selection tint overrides the background.
            if sel.is_some_and(|s| s.contains(row, col)) {
                bg = theme.terminal.selection.rgb();
            }

            // Scrollback-search highlight (focused pane only). Map this visible
            // row back to its absolute line: row r shows line (sb - view + r).
            if let Some(search) = search {
                let abs = grid.scrollback_len() - grid.view_offset() + row;
                if let Some(is_current) = search.hit(abs, col) {
                    bg = if is_current {
                        theme.search.current_bg.rgb()
                    } else {
                        theme.search.match_bg.rgb()
                    };
                }
            }

            // Faint (SGR 2): pull the glyph color toward its background.
            if cell.attrs & attr::DIM != 0 {
                let mix = |f: u8, b: u8| ((f as u16 * 11 + b as u16 * 9) / 20) as u8;
                fg = (mix(fg.0, bg.0), mix(fg.1, bg.1), mix(fg.2, bg.2));
            }

            let x0 = rect.x + col * cw;
            let y0 = rect.y + row * ch_;
            fill_rect(buf, width, height, x0, y0, cw, ch_, pack(bg));

            // Concealed (SGR 8) skips the glyph but still draws any lines below.
            let hidden = cell.attrs & attr::HIDDEN != 0;
            if cell.ch != ' ' && !hidden {
                draw_glyph(buf, width, height, font, cell.ch, x0, y0, base, fg);
            }
            // Underline (SGR 4) and strike-through (SGR 9): a 1px rule in fg.
            if cell.attrs & attr::UNDERLINE != 0 {
                let ly = (base + 1).min(ch_ - 1);
                fill_rect(buf, width, height, x0, y0 + ly, cw, 1, pack(fg));
            }
            if cell.attrs & attr::STRIKETHROUGH != 0 {
                fill_rect(buf, width, height, x0, y0 + ch_ / 2, cw, 1, pack(fg));
            }
        }
    }
}

/// Draw a string at pixel (x, y) on `fg` over an optional `bg` fill. Returns the
/// x just past the text. The reusable primitive for custom-drawn UI (overlays,
/// and later plugin widgets).
#[allow(clippy::too_many_arguments)]
pub fn draw_text(
    buf: &mut [u32],
    width: usize,
    height: usize,
    font: &mut Font,
    x: usize,
    y: usize,
    text: &str,
    fg: (u8, u8, u8),
    bg: Option<(u8, u8, u8)>,
) -> usize {
    let (cw, ch_, base) = (font.cell_w, font.cell_h, font.baseline);
    let mut cx = x;
    for ch in text.chars() {
        if let Some(bg) = bg {
            fill_rect(buf, width, height, cx, y, cw, ch_, pack(bg));
        }
        if ch != ' ' {
            draw_glyph(buf, width, height, font, ch, cx, y, base, fg);
        }
        cx += cw;
    }
    cx
}

/// Fill `rect` with a solid color (used for overlay panels).
pub fn fill(buf: &mut [u32], width: usize, height: usize, rect: Rect, color: (u8, u8, u8)) {
    fill_rect(buf, width, height, rect.x, rect.y, rect.w, rect.h, pack(color));
}

/// Draw a `t`-pixel-thick border just inside `rect`.
pub fn draw_border(buf: &mut [u32], width: usize, height: usize, rect: Rect, color: u32, t: usize) {
    if rect.w == 0 || rect.h == 0 {
        return;
    }
    for d in 0..t.min(rect.h) {
        fill_rect(buf, width, height, rect.x, rect.y + d, rect.w, 1, color);
        fill_rect(buf, width, height, rect.x, rect.y + rect.h - 1 - d, rect.w, 1, color);
    }
    for d in 0..t.min(rect.w) {
        fill_rect(buf, width, height, rect.x + d, rect.y, 1, rect.h, color);
        fill_rect(buf, width, height, rect.x + rect.w - 1 - d, rect.y, 1, rect.h, color);
    }
}

fn fill_rect(buf: &mut [u32], width: usize, height: usize, x: usize, y: usize, w: usize, h: usize, color: u32) {
    for py in y..(y + h).min(height) {
        let start = py * width + x;
        let end = (start + w).min(py * width + width);
        buf[start..end].fill(color);
    }
}

/// Rasterize `ch` and blend its coverage into the cell at (x0, y0).
fn draw_glyph(buf: &mut [u32], width: usize, height: usize, font: &mut Font, ch: char, x0: usize, y0: usize, baseline: usize, fg: Rgb) {
    let glyph = font.glyph(ch);
    let m = &glyph.metrics;
    if m.width == 0 || m.height == 0 {
        return;
    }
    // fontdue: xmin is the left bearing; ymin is the bottom edge relative to the
    // baseline (positive = above). Convert to a top-left origin in screen space.
    let gx = x0 as i32 + m.xmin;
    let gy = y0 as i32 + baseline as i32 - m.ymin - m.height as i32;

    for by in 0..m.height {
        for bx in 0..m.width {
            let cov = glyph.coverage[by * m.width + bx];
            if cov == 0 {
                continue;
            }
            let px = gx + bx as i32;
            let py = gy + by as i32;
            if px < 0 || py < 0 || px >= width as i32 || py >= height as i32 {
                continue;
            }
            let idx = py as usize * width + px as usize;
            buf[idx] = blend(fg, buf[idx], cov);
        }
    }
}
