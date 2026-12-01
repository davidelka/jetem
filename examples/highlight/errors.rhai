// jetem output highlighter — a Rhai script run *inside* jetem.
// Install: cp examples/highlight/errors.rhai ~/.config/jetem/highlight.rhai
//
// jetem calls `highlight(line)` for each distinct line on screen and expects
// an array of #{ start, end, color } maps (char columns, end exclusive,
// color = 0xRRGGBB). Only default-colored text is recolored.
//
// `find_all(text, regex)` is not part of Rhai: jetem registers it from Rust
// (see src/highlight/rhai_host.rs) — Rhai has no regex of its own.

// Rhai functions are *pure*: they can't see outer variables. Global
// constants are reachable only through the `global::` namespace.
const RED = 0xff5555;
const YELLOW = 0xf1fa8c;
const CYAN = 0x8be9fd;

// Rhai passes arguments *by value*, so `fn mark(spans, …)` would push onto a
// copy. Called method-style (`spans.mark(…)`), the receiver is `this` and is
// passed *by reference* — the pushes land in the caller's array.
fn mark(text, pattern, color) {
    for m in find_all(text, pattern) {
        this.push(#{ start: m.start, end: m.end, color: color });
    }
}

fn highlight(line) {
    let spans = [];
    spans.mark(line, "(?i)\\b(error|failed|fatal)\\b", global::RED);
    spans.mark(line, "(?i)\\bwarn(ing)?\\b", global::YELLOW);
    spans.mark(line, "/[\\w.-]+(/[\\w.-]+)*", global::CYAN);
    spans
}
