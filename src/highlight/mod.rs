//! Output highlighting: the seam for the **in-process plugin tier**.
//!
//! An out-of-process plugin (JSON over a pipe) is too slow and too far away
//! to be asked about *every line on screen, every frame*. So this hook runs
//! plugin code **inside** jetem, behind one small trait, [`Highlighter`]. The
//! engine that runs the plugin (Rhai script, WASM module, …) is an
//! implementation detail of that trait; the renderer only ever sees spans.
//!
//! Design choices (see CLAUDE.md, protocol-vs-policy):
//! - It runs at **render time** and never mutates the [`Grid`](crate::grid::Grid):
//!   the plugin changes how a line *looks*, never what the program *wrote*.
//! - It recolors only cells still in the **default** foreground; a program's
//!   own colors (`ls --color`, `git diff`) always win.
//! - Render runs every frame, so results are **cached by line text**: the
//!   plugin is called once per distinct line, not 60 times a second.

use std::collections::HashMap;

mod wasm_host;

pub type Rgb = (u8, u8, u8);

/// One colored run within a line, in **cell columns** (= char indices of the
/// line text, since each cell holds one char). `end` is exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub fg: Rgb,
}

/// What every in-process highlighter engine implements. `&mut self` because
/// engines keep state (a WASM instance's memory, a Rhai engine's scope).
/// Engines must not panic on bad plugin output: log and return no spans.
pub trait Highlighter {
    fn highlight(&mut self, line: &str) -> Vec<Span>;
}

/// Past this many distinct lines the cache is simply dropped and refilled —
/// cheap, and it bounds memory under endless output (`yes`, `tail -f`).
const MAX_CACHED: usize = 4096;

/// A [`Highlighter`] plus a per-line result cache. This is what the window
/// holds and passes to `render::paint`.
pub struct HighlightCache {
    engine: Box<dyn Highlighter>,
    cache: HashMap<String, Vec<Span>>,
}

impl HighlightCache {
    pub fn new(engine: Box<dyn Highlighter>) -> Self {
        Self { engine, cache: HashMap::new() }
    }

    /// Spans for `line`, asking the engine only on a cache miss. Spans are
    /// clamped to the line's length so a buggy plugin can't index past it.
    pub fn spans(&mut self, line: &str) -> &[Span] {
        if !self.cache.contains_key(line) {
            if self.cache.len() >= MAX_CACHED {
                self.cache.clear();
            }
            let len = line.chars().count();
            let spans = self
                .engine
                .highlight(line)
                .into_iter()
                .filter_map(|s| {
                    let end = s.end.min(len);
                    (s.start < end).then_some(Span { end, ..s })
                })
                .collect();
            self.cache.insert(line.to_string(), spans);
        }
        &self.cache[line]
    }
}

/// Load the user's highlighter from `~/.config/jetem/`, if any. Each engine
/// branch adds its own file type here; with no engine compiled in (or no
/// file present), there is simply no highlighting.
pub fn load() -> Option<HighlightCache> {
    let path = crate::config::config_dir()?.join("highlight.wasm");
    if !path.exists() {
        return None;
    }
    match wasm_host::WasmHighlighter::from_file(&path) {
        Ok(h) => Some(HighlightCache::new(Box::new(h))),
        Err(e) => {
            eprintln!("jetem: {}: {e:#}", path.display());
            None
        }
    }
}

/// The behavior every engine's example plugin must show, so the Rhai and WASM
/// versions are tested against the *same* expectations.
#[cfg(test)]
pub mod conformance {
    use super::*;

    pub const RED: Rgb = (0xff, 0x55, 0x55);
    pub const YELLOW: Rgb = (0xf1, 0xfa, 0x8c);
    pub const CYAN: Rgb = (0x8b, 0xe9, 0xfd);

    pub fn check(h: &mut dyn Highlighter) {
        let span = |start, end, fg| Span { start, end, fg };
        assert_eq!(h.highlight("error: disk full"), vec![span(0, 5, RED)]);
        assert_eq!(h.highlight("build FAILED"), vec![span(6, 12, RED)]);
        assert_eq!(h.highlight("warning: unused"), vec![span(0, 7, YELLOW)]);
        assert_eq!(h.highlight("see /etc/hosts now"), vec![span(4, 14, CYAN)]);
        // Columns are chars, not bytes: the Hebrew word is 4 chars / 8 bytes.
        assert_eq!(h.highlight("שלום error"), vec![span(5, 10, RED)]);
        assert_eq!(h.highlight("all good"), vec![]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    /// Marks the first 3 columns and counts how often it is asked.
    struct Counting(Rc<Cell<usize>>);
    impl Highlighter for Counting {
        fn highlight(&mut self, _line: &str) -> Vec<Span> {
            self.0.set(self.0.get() + 1);
            vec![Span { start: 0, end: 3, fg: (1, 2, 3) }]
        }
    }

    #[test]
    fn engine_is_asked_once_per_distinct_line() {
        let calls = Rc::new(Cell::new(0));
        let mut hc = HighlightCache::new(Box::new(Counting(calls.clone())));
        hc.spans("hello");
        hc.spans("hello");
        hc.spans("world");
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn spans_are_clamped_to_the_line() {
        let calls = Rc::new(Cell::new(0));
        let mut hc = HighlightCache::new(Box::new(Counting(calls)));
        assert_eq!(hc.spans("ab"), &[Span { start: 0, end: 2, fg: (1, 2, 3) }]);
        assert_eq!(hc.spans(""), &[]);
    }
}
