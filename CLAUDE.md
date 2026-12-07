# CLAUDE.md — jetem

A terminal emulator in Rust, built **study-first** with David (a learning project that is
also meant to become a real, daily-usable, novel terminal). Read `docs/roadmap.md` for the
full vision/roadmap and `docs/notes.md` for the terminal-internals study notes.

## Goal & vision

Build a **plugin-first** terminal: a thin, fast, safe core where almost every feature (AI,
history, rich output, panels, themes) is a **plugin**. It should be correct enough to be a
daily driver for a **coding + SSH/sysadmin** workflow, and go *beyond* existing terminals.

**The novel angle (two reinforcing ideas):**
1. **Commands & output as first-class objects** — the *command block* (command + output +
   exit code + cwd + timestamp), captured via **OSC 133** semantic-prompt sequences (plus a
   small zsh/bash hook). Unlocks searchable **time-travel history**, **AI** over structured
   blocks, and **rich/structured output**.
2. **Plugin-first** — the core is an engine + a plugin host (event bus + registries). The AI
   assistant is "just a plugin."

**Priorities:** correctness/fidelity, UX/features, and novelty rank high. **Performance is the
lowest priority for now** — we use a CPU framebuffer; GPU is a later optimization. Don't
prematurely optimize.

## How the terminal works (data flow)

A terminal is three pieces: the **emulator** (this app), the **shell** (zsh/bash — we host
it, don't build it), and the **PTY** (kernel glue). We hold the PTY master; the shell runs on
the slave.

```
keystrokes ── encode_key ──► PTY master ──► shell + programs
window  ◄── render(grid) ◄── parser(vte) ◄── PTY master ◄── shell output (text + escape codes)
```

- Output path (reader thread): shell bytes → `vte` parser → mutate the shared `Grid` → wake
  the winit event loop → `render::paint` draws the grid into a softbuffer framebuffer.
- Input path (event loop): winit key event → `encode_key` → bytes → PTY writer → shell.
- No local echo: we send a keypress, the **shell echoes it back**, and the round trip draws it.

## Plugin model (out-of-process tier BUILT at M10; in-process tier started at M22 — Rhai)

**Capability surface** a plugin can use: (1) **panels** — own a window region, run a real
program *or* custom-draw; (2) **commands + keybindings**; (3) **services** (AI, history);
(4) **event hooks** (`command_start/end`, exit codes, block events — e.g. "failed → AI");
(5) **block renderers** (rich output); (6) **theming** (colors/fonts/custom symbols).
Live today: commands+keybindings, event hooks (`command_end`, `panelInput`), and block
renderers via host actions (`host/showPanel`/`showTable`/`showTree`/`notify`/…). The protocol
is published in `docs/plugin-api.md` with a Python SDK (`sdk/jetem_plugin.py`).

**Runtime = tiered.** Out-of-process **MCP-style JSON-RPC over stdio is PRIMARY** (built — AI,
history, services — isolated, language-agnostic, fits David's MCP/Claude world). An **in-process
tier** (WASM or Rhai) is added later for custom-draw panels, glyph/theme providers, and hot-path hooks.
Native dylib plugins are ruled out (unsafe, ABI-fragile). The real design work is the
runtime-independent **event-bus + registries** layer.

### Core vs plugin: the protocol-vs-policy rule

Use this to decide what belongs in core vs. what plugins control:

- **Protocol & correctness** → **CORE** (never a plugin). What the shell/programs emit and
  expect: escape codes, colors, cursor, **alt-screen**, resize/SIGWINCH. Must behave identically
  everywhere and be fast. Plugins may *observe* these via events, but never *reimplement* them
  (a plugin "doing alt-screen its own way" would just break vim).
- **Layout, content & interaction policy** → **PLUGIN-EXTENSIBLE**. Which regions exist, what
  fills them, keybindings, themes, rich renderers.

**Surface layering** (where each concern lives):

```
WINDOW
 └─ Compositor / layout tree            ← plugins control UX HERE (M8 panes, M10 plugin panels)
     ├─ Surface (a region + a content source)
     │     • TerminalSurface = PTY + Screen{ primary ⇄ alt }   ← alt-screen is INSIDE here (core)
     │     • PaneSurface running a program (e.g. htop)         ← M8
     │     • PluginWidgetSurface (plugin draws cells)          ← later
```

Alt-screen is a detail *inside* one terminal surface; plugins operate at the surface/compositor
level *above* it, so the two never conflict. The `Surface`/compositor abstraction is introduced
at **M8** (first time there's >1 region) — not earlier, to avoid a one-implementation abstraction.

## Current code map (`src/`)

| File | Role |
|------|------|
| `main.rs` | Entry: spawn PTY, build shared `Grid`, reader thread (parse → grid → wake loop), run winit app. |
| `pty.rs` | `Pty`: spawn `$SHELL` on a PTY; `reader()`/`writer()`/`resize()`/`try_wait()`. |
| `cell.rs` | `Cell { ch, fg, bg, attrs }`, `Color` (Default/Indexed/Rgb), `attr` bit flags. |
| `grid.rs` | The screen model: cursor, deferred-wrap, erase, scroll, **scrollback + view offset**, cursor visibility, per-row **soft-wrap flags** + `reflow_resize`. |
| `parser.rs` | `vte::Perform` impl: escape codes → grid ops (cursor moves, SGR colors, erase, `?25` cursor show/hide). |
| `font.rs` | fontdue load (primary + **fallback fonts** for glyphs the primary lacks, e.g. Hebrew), cell metrics (`cell_w/cell_h/baseline`), cached glyph rasterization. **`FontConfig`** = `~/.config/jetem/font.toml` (path/size/fallbacks; bad primary → default). |
| `render.rs` | Software painter: 256/truecolor resolve (palette from the `Theme`), alpha `blend`, glyph drawing, `draw_text`/`fill`/`draw_border` UI primitives. |
| `theme.rs` | `Theme` — all paint colors (terminal/ui/panel/recall) in one place; built-in default = the original look, overridable via `~/.config/jetem/theme.toml` (hex strings, partial). |
| `screen.rs` | `Screen{primary, alt}` — the two buffers; alt-screen switching. |
| `pane.rs` | `Rect` + `TerminalPane` (pty + screen + block tracker + reader thread); the Surface seam. |
| `layout.rs` | Binary split tree (`Layout`/`SplitDir`): `compute_rects`/`split`/`remove`. |
| `block.rs` | OSC 133 command blocks + JSONL history (`BlockTracker`); base64 command decode. |
| `recall.rs` | `Ctrl-A r` recall overlay (searchable history). |
| `search.rs` | `Ctrl-A /` scrollback text search: pure `Search` (query/matches/step/hit); highlights painted by `render`, driven by `Grid::all_lines_text`/`scroll_to_line`. |
| `highlight/` | **In-process plugin tier** (M22). `mod.rs`: `Highlighter` trait (`highlight(line) -> Vec<Span>`, char columns), `HighlightCache` (per-line-text cache, clamps spans), `load()` from `~/.config/jetem/highlight.rhai`, shared `conformance` tests. `rhai_host.rs`: Rhai engine — compiles the script once, calls `highlight(line)`, registers a regex `find_all()` host fn (byte→char columns), `set_max_operations` sandbox. Applied in `render::paint` to default-fg cells only; never mutates the grid. |
| `panel.rs` | `TextPanel` — modal scrollable panel: wrapped text (`host/showPanel`), an aligned zebra-striped table (`host/showTable`), **or** a foldable tree (`host/showTree`); mark/copy, TSV copy for tables, arrow-key fold nav for trees. |
| `selection.rs` | Mouse text selection + extraction. |
| `plugin.rs` | **Plugin host**: JSON-RPC transport, `Registry` (chord→command→plugin), `Plugin` process. |
| `config.rs` | Plugin sources: `~/.config/jetem/plugins.toml` (explicit commands) **+** drop-in dir `~/.config/jetem/plugins/` (executable→shebang, else `.py`/`.js`/`.sh`→interpreter). |
| `ansi.rs` | The bytes we **send**: C0 controls, cursor keys in both forms (CSI ⇄ SS3 per DECCKM), tilde keys (Insert/Delete/PageUp/PageDown), F-key tables, paste/mouse prefixes. |
| `keys.rs` | **Configurable keybindings**: `Chord` canonicalization, `CoreAction` enum + defaults, `KeyConfig` loaded from `~/.config/jetem/keys.toml`. Feeds the unified binding table in `plugin::Registry`. |
| `window.rs` | winit `App`: compositor over panes, input/keys, prefix dispatch, host actions, toast, redraw. |

Crates: `portable-pty`, `vte`, `winit` 0.30, `softbuffer` 0.4, `fontdue`, `serde`/`serde_json`, `toml`, `arboard`, `anyhow`, `rhai` + `regex` (highlighter).
Initial **80×24** (resizable); default primary font DejaVu Sans Mono + fallback chain (FreeMono/Noto Hebrew), all overridable via `~/.config/jetem/font.toml`; display target **X11** (Wayland via arboard feature).

**Multiplexing is a plugin** (`examples/plugins/mux.py`) — core no longer hardcodes the split/focus/close keys. Plugins are opt-in via `plugins.toml`; the zsh integration auto-injects (no manual source).

**Writing plugins** (third-party-ready): the out-of-process protocol is fully specced in `docs/plugin-api.md` (handshake, manifest, host-action + event catalogs, chord grammar, hello-world). A Python SDK (`sdk/jetem_plugin.py`) hides the JSON-RPC plumbing — `@plug.command`/`@plug.on_event` + host-action methods. `examples/plugins/richout.py` (rich output) is built on it.

## Keybindings (cheat sheet)

Prefix = **`Ctrl-A`** (tmux-style), then a command key. Core owns only `r`/`a`; the rest are plugin-registered (opt-in via `plugins.toml`). Full table (incl. overlay/panel keys) lives in `README.md`.

- **Prefix chords** — core: `r` recall, `a` literal Ctrl-A. `mux.py`: `|`/`v` `-`/`s` split, `h`/`j`/`k`/`l` (or arrows) focus, `x` close. `ai.py`: `i` explain, `c` suggest, `m` model. `richout.py`: `t` render table/tree. `theme.py`: `y` cycle theme, `p` flip terminal background.
- **Global (no prefix)** — `Ctrl-Shift-C` copy · `Ctrl-Shift-V` paste · `Shift-PageUp/Down` + wheel scroll scrollback · left-drag select.
- **Recall overlay** — type to filter, `↑`/`↓`, `Enter` insert, `Esc` close.
- **Panel** — `↑`/`↓` scroll/move, `→`/`←`/`Enter`/`Space` fold (tree), `Ctrl-Shift-C` copy, `q`/`Esc` close.

## Milestones

Done: **M1–M10** — engine, resize, alt-screen, multiplexing, command blocks + recall, and the plugin host (out-of-process JSON-RPC; multiplexing dogfooded as a plugin). **AI assistant** plugin (`examples/plugins/ai.py`): `Ctrl-A i` explains the last command, `Ctrl-A c` suggests one, `Ctrl-A m` picks the model (opus/sonnet/haiku/fable, or `JETEM_AI_MODEL`), via Claude. Backend = the **Claude Agent SDK** (`pip install claude-agent-sdk`), which drives your logged-in `claude` CLI subscription (no API key). One **persistent node** — a single `ClaudeSDKClient` session on a background asyncio loop (`Node` bridges async SDK ↔ the sync stdin plugin), pre-warmed at load so questions answer at model speed. `explain` feeds the failing **command block** plus the prior few blocks (the plugin keeps a rolling `deque` of `command_end` events — no core change) and a shell/OS line; `suggest` is steered per-message on the same node. Missing SDK → the plugin loads but AI commands print a `pip install` hint. When touching Claude/API code, follow the `claude-api` skill.
**M11 (done): rich/structured output renderers.** Two renderers, both driven by `richout.py` (`Ctrl-A t`, *policy* in the plugin): **tables** (`host/showTable` + the `TextPanel` table mode) and a **foldable JSON tree** (`host/showTree` + a navigable tree panel mode). `richout` routes by shape — list-of-objects → table, flat dict → key/value table, nested → tree.
**M12 (done): themes.** `Theme` extraction — all paint colors in `src/theme.rs`, overridable via `~/.config/jetem/theme.toml` (hex strings, partial). Sample at `examples/theme.toml`.
**M13 (done): plugin-driven theming.** `host/setTheme` lets a plugin change the live theme at runtime (not persisted): a `preset` name swaps the whole theme, a partial JSON `patch` deep-merges onto the current one (via `Theme::patched`, serde round-trip — omitted colors keep their current value, unlike the static TOML default-fill). Built-in presets `default`/`light`/`solarized-dark` (`Theme::preset`, + user files `~/.config/jetem/themes/<name>.toml`). Demoed by `examples/plugins/theme.py` (`Ctrl-A y` cycle, `Ctrl-A p` bg-flip); SDK `set_theme(preset, patch)`.
**M14 (done): mouse reporting + bracketed paste.** Core input-side DEC modes, stored on `Screen` (`Modes`/`MouseTracking`), set by the parser and read by the event loop. Mouse tracking `?1000/1002/1003` + SGR `?1006` (legacy X10 fallback) so vim/tmux/htop/less get clicks/drag/wheel; **Shift** bypasses reporting to keep local text selection. Bracketed paste `?2004` wraps pastes in `ESC[200~…201~` (embedded `201~` stripped). Encoding lives in `window::encode_mouse`/`wrap_paste`; `report_mouse` gates by tracking level.
**M15 (done): parser correctness — cursor/edit CSIs + text attributes.** Added the sequences shell line editors and colored prompts rely on: `G`/`` ` ``/`d` (CHA/HPA/VPA absolute column/row), `E`/`F` (CNL/CPL), `@`/`P`/`X` (ICH/DCH/ECH in-line insert/delete/erase), and save/restore cursor (`ESC 7`/`8` DECSC/DECRC + `CSI s`/`u`) via a new `esc_dispatch`. New `Grid` methods (`move_to_col/row`, `cursor_next/prev_line`, `insert/delete/erase_chars`, `save/restore_cursor`). Plus the rest of the SGR attributes (2 dim, 5 blink, 8 conceal, 9 strike-through + 22/25/28/29 resets; `attr::DIM/BLINK/HIDDEN/STRIKETHROUGH` in `cell.rs`) — render.rs now draws dim/conceal/underline/strike-through (blink parsed only). **Deferred:** scroll regions (DECSTBM/SU/SD/IL/DL/RI — need region-aware Grid scrolling).
**M16 (done): scroll regions.** `DECSTBM` (`CSI top;bottom r`) sets top/bottom margins on `Grid` (`scroll_top`/`scroll_bottom`); line feeds at the bottom margin scroll only the band, `RI` (`ESC M`) scrolls it up at the top margin. `SU`/`SD` (`S`/`T`), `IL`/`DL` (`L`/`M`). New `Grid` methods: `set_scroll_region`, `scroll_region_up/down` (private), `scroll_up_n`/`scroll_down_n`, `reverse_index`, `insert_lines`/`delete_lines`. Full-screen upward scroll still archives to scrollback; a **partial** region discards scrolled-out lines (branch on `full_screen_region()`). `resize` resets the region to full screen.
**M17 (done): `host/getTheme`.** A plugin can now *read* the live theme — the first request/reply host action (others are fire-and-forget). Core replies with the theme JSON via `Plugin::reply_value` (special-cased in the `HostAction` arm). The Python SDK gained `plug.get_theme()` (sends the request, pumps stdin until the matching reply — safe inside a command handler; run loop refactored into `_read_msg`/`_dispatch`). `theme.py`'s `Ctrl-A p` flip now reads the real bg and flips to the exact opposite luminance instead of guessing from the preset name.
**M18 (done): scrollback text search.** `Ctrl-A /` opens an incremental `less`/`vim`-style search over scrollback + live screen (core, like recall — reads in-process grid state). Matches tint in place, current one brighter; the view auto-scrolls to the nearest; ↑/↓/Enter cycle, Esc closes. Pure `Search` (`src/search.rs`: query/matches/`step`/`hit`) driven by `Grid::all_lines_text`/`scroll_to_line`/`total_lines`; `render::paint` maps visible row → absolute line (`scrollback_len - view_offset + row`) to tint; themable via `theme.search` (match/current/prompt colors). Prompt bar drawn in `window::redraw`.
**M19 (done): config-driven keybindings (unified table).** `~/.config/jetem/keys.toml` can remap the prefix, the built-in **core actions** (`recall`/`search`/`literal`/`copy`/`paste`/`scroll_up`/`scroll_down`), **and** plugin commands (by id via `[commands]`). One binding table in `plugin::Registry` maps a canonical chord → `Action` (`Core(CoreAction)` | `Plugin{command,pid}`); precedence is core defaults → plugin manifest chords → user overrides (collisions logged). `keys.rs` owns chord parsing/canonicalization (`ctrl+shift+c`, `prefix r`) and the `KeyConfig` loader; `window.rs` resolves every key (prefix, prefixed, global) through the table via `dispatch_chord`/`dispatch_core_action` (the old hardcoded `is_prefix`/`match s.as_str()`/copy-paste/scroll blocks are gone). **Font fallback (fix):** `font.rs` now falls back through a chain (FreeMono/Noto Hebrew) for glyphs the primary lacks, so Hebrew etc. render (logical/LTR order; full bidi deferred).
**M20 (done): special-key input fidelity.** Two bugs: (a) `encode_key` handled only 11
`NamedKey`s — `Delete`/`Insert`/`PageUp`/`PageDown`/F1–F12 hit `_ => None` and were silently
dropped; (b) Home/End sent `CSI H`/`CSI F` while `TERM=xterm-256color` terminfo advertises the
**SS3** forms (`khome=\EOH`), because we never implemented **DECCKM** (`?1`) — the mode zsh's
line editor enables at every prompt (`smkx`) and vim/less use, so arrow keys were also wrong
inside full-screen apps. Fixes: `Modes::app_cursor` (`screen.rs`) set by a `1 =>` arm in the
parser's DEC-private handler; `encode_key` split so the pure `encode_named(named, mods,
app_cursor)` is unit-testable, with `encode_cursor` (CSI ⇄ SS3 by DECCKM) and `encode_tilde`
(`CSI n~`, mode-independent) helpers; **xterm modifier parameters** (`1 + shift|alt<<1|ctrl<<2`
→ `CSI 1;5C`) so `Ctrl-Left/Right` word motion works — a modifier always forces the CSI form;
**Alt on a character** now ESC-prefixes (readline meta, `Alt-f`/`Alt-b`). Sequences named in
`ansi.rs` (`SS3`/`CSI`, tilde numbers, the F-key tables with the historic 16/22 gaps);
`keys.rs::key_name` learned `delete`/`insert`/`f1`–`f12` so they're bindable too.
**M21 (done): resize reflow.** Bug from dogfooding: shrinking the window destroyed everything past the new edge (`Grid::resize` copied only the overlap), so widening back showed a column of first letters; shrinking the height also dropped the bottom rows (cursor + latest output). Fix: each row carries a **soft-wrap flag** (`Grid::wrapped`, and `Line{cells, wrapped}` in scrollback) set in `print` when a deferred wrap fires and kept in sync by scroll/erase/region ops. `Grid::reflow_resize` joins rows into logical lines across scrollback + screen, re-wraps at the new width, maps the cursor by (logical line, offset) incl. pending-wrap, and splits the result into scrollback + screen (height shrink archives the top, grow pulls it back). `Screen::resize` reflows **primary only**; the alt screen keeps truncating `resize` (its app repaints on SIGWINCH). Known limit: an OSC 133 command-start mark taken before a mid-typing resize can go stale.
**M22 (done): in-process plugin tier — output highlighter (Rhai).** Plugin code that runs *inside* jetem, for hot paths a JSON-RPC round trip can't serve (every visible line, every frame). One trait, `Highlighter`, in `src/highlight/`; render-time only (recolors default-fg cells, program colors win), cached by line text so the engine runs once per distinct line. Engine = **Rhai** (`rhai_host.rs`): user script `~/.config/jetem/highlight.rhai` (example `examples/highlight/errors.rhai`: error/failed red, warning yellow, paths cyan) defines `fn highlight(line)` returning `[#{start,end,color}]`; jetem registers `find_all(text, regex)`; `set_max_operations` stops runaway scripts. Rhai gotchas worth remembering: script fns can't see outer vars (constants via `global::`), args are by value (mutate via method-call `this`). Built twice to compare: the **WASM** version (wasmtime, raw linear-memory ABI, fuel, no imports; guest crate `examples/highlight-wasm/`) lives unmerged on branch `inproc-wasm` — Rhai chosen for main (cheap to write/build; WASM's isolation + any-language plugins matter once plugins are distributed). Both share `highlight::conformance` tests.
Deferred: images (sixel/kitty), inline-in-scrollback rendering, custom-draw panels / glyph providers on the in-process tier (WASM if needed — see `inproc-wasm`), preset-picker UI, RTL/bidi text, font/glyph providers. See `docs/roadmap.md`.

**Repo:** public on GitHub at https://github.com/davidelka/jetem (`main`, ssh remote `origin`). Renamed from "terminal" → "jetem". 131 unit tests passing.

## Working conventions

- **Explain before *any* change.** Before editing — not only at milestone boundaries — walk
  David through **which files will be touched and why**, file by file, and wait for his go
  *before* writing code or running `cargo add`. This is a learning project; the explanation is
  part of the point, so never skip it even for small or "obvious" changes.
- **Study-first.** This is a learning project — favor clear, well-commented code and explain the
  "why," including the real-terminal concept behind each piece.
- **Verify APIs against installed crate source** before coding (the crates' APIs shift between
  versions; grep `~/.cargo/registry/src/...` rather than guessing).
- **Milestone-based commits**, only when asked. End commit messages with the
  `Co-Authored-By: Claude Opus 4.8 (1M context)` trailer. Currently committing to `main`.
- Keep unit tests green (`cargo test`; 131 passing). Add tests for grid/parser/panel/theme/config logic.

## Build / test / run

```bash
cargo build          # compile
cargo test           # unit tests (grid + parser)
python3 -m unittest discover -s examples/plugins   # plugin tests (richout column detection)
cargo run            # launch the terminal window (needs a display; X11 here)
```

The agent's shell is headless-ish: launching the window works (exit 124 under `timeout` =
ran fine), but it can't type into it — interactive testing is David's to do.
