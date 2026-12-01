//! Rhai engine for the [`Highlighter`] seam.
//!
//! **Rhai** is a scripting language written in Rust, embedded as a library:
//! jetem owns an `Engine`, compiles the user's script once into an `AST`
//! (a parsed program tree), and then *calls a script function* per line —
//! a plain Rust function call into an interpreter, no process, no pipe.
//!
//! Two things to learn here:
//! 1. **Registering host functions.** A script can only do what the engine
//!    lets it. Rhai has no regex, so we hand it one: `find_all(text, re)`.
//!    This is how an in-process plugin API grows — one registered fn at a time.
//! 2. **Sandboxing.** The script runs on our render thread; an infinite loop
//!    would freeze the terminal. `set_max_operations` makes the interpreter
//!    abort a call after N steps. (Rhai also has no file/network access unless
//!    the host registers it.)

use super::{Highlighter, Span};
use rhai::{Array, Dynamic, Engine, Map, Scope, AST};
use std::collections::HashMap;
use std::path::Path;

/// Abort any single `highlight()` call after this many interpreter steps.
const MAX_OPERATIONS: u64 = 200_000;

pub struct RhaiHighlighter {
    engine: Engine,
    ast: AST,
    /// Report a failing script once, not once per line per frame.
    warned: bool,
}

impl RhaiHighlighter {
    pub fn from_file(path: &Path) -> anyhow::Result<Self> {
        Self::from_source(&std::fs::read_to_string(path)?)
    }

    pub fn from_source(src: &str) -> anyhow::Result<Self> {
        let mut engine = Engine::new();
        engine.set_max_operations(MAX_OPERATIONS);
        engine.register_fn("find_all", find_all);
        let ast = engine.compile(src).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(Self { engine, ast, warned: false })
    }
}

/// `find_all(text, pattern)` → array of `#{start, end}` in **char** columns.
/// The regex crate reports *byte* offsets; the grid is indexed by char, so
/// convert here (Hebrew/emoji are multi-byte). Compiled regexes are cached
/// per pattern in a thread-local, since scripts pass the same few patterns
/// for every line. A bad pattern raises a script error with the reason.
fn find_all(text: &str, pattern: &str) -> Result<Array, Box<rhai::EvalAltResult>> {
    thread_local! {
        static CACHE: std::cell::RefCell<HashMap<String, regex::Regex>> = Default::default();
    }
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if !cache.contains_key(pattern) {
            let re = regex::Regex::new(pattern).map_err(|e| e.to_string())?;
            cache.insert(pattern.to_string(), re);
        }
        let col = |byte: usize| text[..byte].chars().count() as rhai::INT;
        Ok(cache[pattern]
            .find_iter(text)
            .map(|m| {
                let mut map = Map::new();
                map.insert("start".into(), Dynamic::from(col(m.start())));
                map.insert("end".into(), Dynamic::from(col(m.end())));
                Dynamic::from_map(map)
            })
            .collect())
    })
}

/// Read one `#{start, end, color}` map back into a [`Span`]; `None` if the
/// script returned something of the wrong shape.
fn to_span(d: Dynamic) -> Option<Span> {
    let map = d.try_cast::<Map>()?;
    let int = |k: &str| map.get(k)?.as_int().ok().filter(|v| *v >= 0);
    let c = int("color")?;
    Some(Span {
        start: int("start")? as usize,
        end: int("end")? as usize,
        fg: ((c >> 16) as u8, (c >> 8) as u8, c as u8),
    })
}

impl Highlighter for RhaiHighlighter {
    fn highlight(&mut self, line: &str) -> Vec<Span> {
        let result = self
            .engine
            .call_fn::<Array>(&mut Scope::new(), &self.ast, "highlight", (line.to_string(),));
        match result {
            Ok(arr) => arr.into_iter().filter_map(to_span).collect(),
            Err(e) => {
                if !self.warned {
                    eprintln!("jetem: highlight.rhai failed: {e}");
                    self.warned = true;
                }
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_script_passes_conformance() {
        let src = include_str!("../../examples/highlight/errors.rhai");
        let mut h = RhaiHighlighter::from_source(src).unwrap();
        super::super::conformance::check(&mut h);
    }

    #[test]
    fn runaway_script_is_stopped_not_hung() {
        let mut h = RhaiHighlighter::from_source("fn highlight(line) { loop {} }").unwrap();
        assert_eq!(h.highlight("x"), vec![]); // returns, thanks to max_operations
        assert!(h.warned);
    }

    #[test]
    fn wrong_shape_results_are_ignored() {
        let src = r#"fn highlight(line) { [42, #{start: 0}, #{start: 0, end: 2, color: 0x010203}] }"#;
        let mut h = RhaiHighlighter::from_source(src).unwrap();
        assert_eq!(h.highlight("abc"), vec![Span { start: 0, end: 2, fg: (1, 2, 3) }]);
    }

    #[test]
    fn syntax_error_fails_to_load() {
        assert!(RhaiHighlighter::from_source("fn highlight(line) {").is_err());
    }
}
