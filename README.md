# jetem

A **plugin-first, AI-native terminal emulator** in Rust — where almost every feature
(AI, history, rich output, multiplexing) is a plugin over a thin, correct core.

> Built **study-first**: a learning project that is also meant to become a real,
> daily-usable terminal for a coding + SSH/sysadmin workflow. Correctness and
> novelty rank high; performance is deliberately deprioritized for now (it uses a
> CPU framebuffer — GPU is a later optimization).

## The novel angle

Two reinforcing ideas set jetem apart from a normal terminal:

1. **Commands & output as first-class objects.** Each *command block* — command +
   output + exit code + cwd + timestamp — is captured via **OSC 133** semantic-prompt
   sequences (plus a tiny zsh hook). That unlocks searchable **time-travel history**,
   **AI** that sees structured blocks, and **rich/structured output** renderers.
2. **Plugin-first.** The core is an engine + a plugin host (event bus + registries).
   Features are out-of-process plugins speaking JSON-RPC over stdio — **any language,
   no recompile**. The AI assistant is "just a plugin."

The dividing line is **protocol vs. policy**: the core owns what the shell and programs
emit and expect (escape codes, colors, alt-screen, resize) and must behave identically
everywhere; plugins own layout, content, keybindings, and renderers.

## Status

A working classic terminal (vim / tmux / less / ssh all work) plus the novel layer.
Milestones **M1–M11** done: engine, resize, alt-screen, multiplexing, command blocks +
recall, the plugin host, and the first rich-output renderer. See
[`docs/roadmap.md`](docs/roadmap.md).

## Features

- **Classic core** — `vte`-based parser, the grid model, scrollback, window resize
  (SIGWINCH), the alternate screen, truecolor/256-color, mouse selection + clipboard.
- **Command blocks + recall** — OSC 133 capture, persisted to JSONL; `Ctrl-A r` opens a
  searchable history overlay.
- **Plugin host** — out-of-process JSON-RPC (MCP-style); registries for commands,
  keybindings, events, and host actions. Fully specced in
  [`docs/plugin-api.md`](docs/plugin-api.md).
- **Bundled plugins** (in [`examples/plugins/`](examples/plugins)):
  - `mux.py` — multiplexing (splits / focus / close). Multiplexing is itself a plugin.
  - `ai.py` — `Ctrl-A i` explains the last command, `Ctrl-A c` suggests one, via Claude
    (your subscription through the `claude` CLI, or the Anthropic SDK). Keeps a
    persistent, pre-warmed `claude` process so answers come at model speed.
  - `richout.py` — `Ctrl-A t` renders the last command's output (JSON or aligned
    columns) as a table.
  - `oops.py` — toasts when a command fails.

## Build & run

Needs Rust and a display (X11 or Wayland). The default font is DejaVu Sans Mono;
override it in `~/.config/jetem/font.toml` (sample: [`examples/font.toml`](examples/font.toml)).

```bash
cargo build      # compile
cargo test       # unit tests (grid, parser, panel, config, plugin host)
cargo run        # launch the terminal window
```

### Install as a desktop app

```bash
./install.sh
```

Builds `--release` and installs, for your user only (no sudo), the binary to
`~/.local/bin/jetem`, a launcher entry (`jetem.desktop`) and an icon under
`~/.local/share`, so jetem shows up in your app launcher and groups under its own dock
icon. Re-run it to update after pulling or changing code; `./install.sh --uninstall`
removes those three files. Set `PREFIX=/some/dir` to install elsewhere. Your config in
`~/.config/jetem/` (plugins, theme, keys, font) is never touched — plugins keep loading
from wherever `plugins.toml` points.

Plugins are opt-in. Copy [`examples/plugins.toml`](examples/plugins.toml) to
`~/.config/jetem/plugins.toml` and fix the paths, or just **drop an executable into
`~/.config/jetem/plugins/`** and it loads automatically.

The `ai.py` plugin needs the Claude Agent SDK plus a logged-in `claude` CLI (no API
key). Most distributions mark the system Python as externally managed (PEP 668), so
`pip install` is refused and there's no distro package — give the plugin its own venv
(with [uv](https://docs.astral.sh/uv/)):

```bash
uv venv ~/.config/jetem/venv
uv pip install --python ~/.config/jetem/venv/bin/python claude-agent-sdk
```

A venv is tied to the Python version it was built with: after a system Python upgrade
(e.g. 3.12 → 3.14) the plugin reports the SDK as missing — re-run both commands.

then point its `plugins.toml` entry at that interpreter (each plugin names its own):

```toml
[[plugin]]
command = "/home/you/.config/jetem/venv/bin/python /path/to/jetem/examples/plugins/ai.py"
```

**Theming:** colors are configurable — copy [`examples/theme.toml`](examples/theme.toml)
to `~/.config/jetem/theme.toml` and override any subset (hex strings; anything you omit
keeps the default).

## Write a plugin in ~10 lines

A plugin is any program that speaks newline-delimited JSON-RPC over stdio — no rebuild,
any language. With the bundled Python SDK ([`sdk/jetem_plugin.py`](sdk/jetem_plugin.py)):

```python
from jetem_plugin import Plugin

plug = Plugin("hello")

@plug.command("hello.hi", title="Say hi", keys="prefix g")
def hi():
    plug.notify("hi 👋 from a plugin")

plug.run()
```

Drop that in `~/.config/jetem/plugins/`, restart, and press `Ctrl-A g`. The full
protocol — host actions, events, the manifest, the chord grammar — is documented in
[`docs/plugin-api.md`](docs/plugin-api.md).

## Keybindings

The prefix is **`Ctrl-A`** (like tmux's `Ctrl-B`) by default, then a command key. Core
keeps only `r`/`/`/`a`; the rest are registered by whichever plugins you've enabled in
`~/.config/jetem/plugins.toml`. **All of it is remappable** — the prefix, the built-in
actions, and any plugin command — via `~/.config/jetem/keys.toml` (sample: `examples/keys.toml`).

**Prefix chords** (`Ctrl-A` then…):

| Chord | Action | From |
|---|---|---|
| `Ctrl-A r` | searchable command-block recall | core |
| `Ctrl-A /` | search scrollback text (type · `↑`/`↓`/`Enter` cycle · `Esc` close) | core |
| `Ctrl-A a` | send a literal `Ctrl-A` to the shell | core |
| `Ctrl-A \|` / `v`, `-` / `s` | split pane (left-right / top-bottom) | `mux.py` |
| `Ctrl-A h` `j` `k` `l` / arrows | move focus between panes | `mux.py` |
| `Ctrl-A x` | close the focused pane (last one exits) | `mux.py` |
| `Ctrl-A i` | explain the last command (AI) | `ai.py` |
| `Ctrl-A c` | suggest a command (NL → shell) | `ai.py` |
| `Ctrl-A m` | pick the AI model (opus/sonnet/haiku/fable) | `ai.py` |
| `Ctrl-A t` | render last output as a table/tree | `richout.py` |
| `Ctrl-A y` | cycle color theme (default/light/solarized-dark) | `theme.py` |
| `Ctrl-A p` | flip the terminal background | `theme.py` |

**Global keys** (no prefix):

| Key | Action |
|---|---|
| `Ctrl-Shift-C` | copy (panel selection → recall output → mouse selection) |
| `Ctrl-Shift-V` | paste into the focused pane |
| `Shift-PageUp` / `Shift-PageDown` | scroll the focused pane's scrollback |
| `Home` / `End` / `Delete` / `Insert` / `PageUp` / `PageDown` / `F1`–`F12` | sent to the program (application-cursor aware) |
| `Ctrl`/`Alt` + arrows, `Alt` + letter | modified keys — e.g. word motion in the shell |
| mouse wheel | scroll scrollback (3 lines/notch) |
| mouse drag (left) | select text |

**In the recall overlay** (`Ctrl-A r`): type to filter · `↑`/`↓` move · `Enter` insert
the selected command (doesn't run it) · `Ctrl-Shift-C` copy its output · `Esc` close.

**In a panel** (`Ctrl-A t`): `↑`/`↓` or mouse wheel scroll (or move node in a tree) · drag to select · `→`/`←` expand/collapse
· `Enter`/`Space` toggle fold · `PageUp`/`PageDown` page · `Ctrl-Shift-C` copy (table → TSV) ·
`q`/`Esc` close.

## Layout

| Path | What |
|---|---|
| `src/` | the core engine + plugin host (see the code map in [`CLAUDE.md`](CLAUDE.md)) |
| `docs/plugin-api.md` | the plugin protocol spec + hello-world |
| `docs/roadmap.md` | vision, architecture, and milestones |
| `docs/notes.md` | terminal-internals study notes |
| `examples/plugins/` | the bundled plugins |
| `examples/demo.sh` | escape-sequence tour (run inside jetem: `sh examples/demo.sh`) |
| `sdk/jetem_plugin.py` | the Python plugin SDK |

## Roadmap (next)

Themes (extract a `Theme` from the hardcoded palette), an in-process plugin tier
(WASM/Rhai) for custom-draw panels, and more block renderers (foldable JSON, images).
Details in [`docs/roadmap.md`](docs/roadmap.md).
