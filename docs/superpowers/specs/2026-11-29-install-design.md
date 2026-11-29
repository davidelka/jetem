# Install jetem as a desktop app — design (short)

**Intent.** David doesn't use jetem day-to-day yet. Make it installable as a normal app on his
machine (Ubuntu GNOME, Wayland) so he starts using it and finds bugs. Re-running the install
after a code change is the update path.

**Goals.** Binary on `PATH`; launcher entry + icon in GNOME; the window groups under its dock
icon and can be pinned; one command to install/update, one to uninstall; no sudo.
**Non-goals.** `.deb`/distro packaging, auto-update, making jetem the default terminal
(Ghostty stays on Ctrl-Alt-T), moving plugins out of the repo.

**Approaches considered.**
- **A. `install.sh` into `~/.local` (picked)** — user-local, re-run to update, plugins keep
  loading from the repo so plugin edits are live. Fits a dogfooding dev loop.
- B. `.deb` via `cargo-deb` — system-wide, "proper", but sudo + rebuild a package per update,
  and plugin location becomes a question. Worth it once there are other users.
- C. bare `cargo install --path .` — no launcher entry/icon, window won't group in the dock.

**Design.**
1. `src/window.rs`: set the app id via `with_name("jetem", "jetem")` on `WindowAttributes`.
   On Wayland this is the `xdg_toplevel` app_id GNOME matches to `jetem.desktop`; on X11 it's
   `WM_CLASS`. In winit 0.30.13 both extension traits write the same field
   (`platform_specific.name`), so one call covers both backends.
2. `install.sh`: `cargo build --release`; copy to `~/.local/bin/jetem`; install
   `packaging/jetem.desktop` → `~/.local/share/applications/` (with `Exec` rewritten to the
   absolute binary path) and `packaging/jetem.svg` →
   `~/.local/share/icons/hicolor/scalable/apps/`; refresh desktop/icon caches if the tools
   exist. `--uninstall` removes those three files. Never touches `~/.config/jetem`.
3. `packaging/jetem.desktop` (`StartupWMClass=jetem`, `Categories=System;TerminalEmulator;`)
   and `packaging/jetem.svg` (simple `>_` icon, replaceable).
4. README: an "Install" section.

**Left to the builder.** Icon artwork details; cache-refresh commands are best-effort.
