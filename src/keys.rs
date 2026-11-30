//! Configurable keybindings. Every key action — the prefix, the built-in core
//! actions, and plugin commands — is addressed by a **canonical chord string**,
//! so `~/.config/jetem/keys.toml` can remap any of them without touching code.
//!
//! Two chord shapes:
//! - **Global** — modifiers + a key, e.g. `ctrl+shift+c`. Matched on a single
//!   keypress (used for the prefix itself, copy/paste, scrollback scroll).
//! - **Prefixed** — `prefix r`: a key pressed *after* the prefix key.
//!
//! Both are normalized to a canonical form (modifiers in a fixed order, lowercased)
//! so a config string and a live `KeyEvent` compare as equal `String`s — the map
//! key type for the whole binding table in `plugin::Registry`.

use std::collections::HashMap;

use serde::Deserialize;
use winit::event::KeyEvent;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

/// A built-in action handled in-process by the window (not a plugin command).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreAction {
    /// Command-block recall overlay.
    Recall,
    /// Scrollback text search.
    Search,
    /// Send a literal prefix byte (Ctrl-A) to the shell.
    LiteralPrefix,
    Copy,
    Paste,
    ScrollUp,
    ScrollDown,
}

impl CoreAction {
    /// The built-in chord for each action (reproduced when no `keys.toml` exists).
    fn default_chord(self) -> &'static str {
        match self {
            CoreAction::Recall => "prefix r",
            CoreAction::Search => "prefix /",
            CoreAction::LiteralPrefix => "prefix a",
            CoreAction::Copy => "ctrl+shift+c",
            CoreAction::Paste => "ctrl+shift+v",
            CoreAction::ScrollUp => "shift+pageup",
            CoreAction::ScrollDown => "shift+pagedown",
        }
    }
    const ALL: [CoreAction; 7] = [
        CoreAction::Recall,
        CoreAction::Search,
        CoreAction::LiteralPrefix,
        CoreAction::Copy,
        CoreAction::Paste,
        CoreAction::ScrollUp,
        CoreAction::ScrollDown,
    ];
}

/// The name of a key as it appears in a chord string: a single lowercased char
/// (`a`, `/`, `|`) or a well-known named key (`pageup`, `enter`, `up`, …).
pub fn key_name(logical: &Key) -> Option<String> {
    Some(match logical {
        Key::Character(s) => s.to_lowercase(),
        Key::Named(NamedKey::PageUp) => "pageup".into(),
        Key::Named(NamedKey::PageDown) => "pagedown".into(),
        Key::Named(NamedKey::Enter) => "enter".into(),
        Key::Named(NamedKey::Space) => "space".into(),
        Key::Named(NamedKey::Tab) => "tab".into(),
        Key::Named(NamedKey::Escape) => "esc".into(),
        Key::Named(NamedKey::Backspace) => "backspace".into(),
        Key::Named(NamedKey::ArrowUp) => "up".into(),
        Key::Named(NamedKey::ArrowDown) => "down".into(),
        Key::Named(NamedKey::ArrowLeft) => "left".into(),
        Key::Named(NamedKey::ArrowRight) => "right".into(),
        Key::Named(NamedKey::Home) => "home".into(),
        Key::Named(NamedKey::End) => "end".into(),
        Key::Named(NamedKey::Delete) => "delete".into(),
        Key::Named(NamedKey::Insert) => "insert".into(),
        Key::Named(NamedKey::F1) => "f1".into(),
        Key::Named(NamedKey::F2) => "f2".into(),
        Key::Named(NamedKey::F3) => "f3".into(),
        Key::Named(NamedKey::F4) => "f4".into(),
        Key::Named(NamedKey::F5) => "f5".into(),
        Key::Named(NamedKey::F6) => "f6".into(),
        Key::Named(NamedKey::F7) => "f7".into(),
        Key::Named(NamedKey::F8) => "f8".into(),
        Key::Named(NamedKey::F9) => "f9".into(),
        Key::Named(NamedKey::F10) => "f10".into(),
        Key::Named(NamedKey::F11) => "f11".into(),
        Key::Named(NamedKey::F12) => "f12".into(),
        _ => return None,
    })
}

/// The character a physical key types on a **US QWERTY** keyboard (unshifted).
/// `KeyCode`s name key *positions* after that layout, whatever layout is active.
pub fn physical_name(code: KeyCode) -> Option<char> {
    use KeyCode::*;
    Some(match code {
        KeyA => 'a', KeyB => 'b', KeyC => 'c', KeyD => 'd', KeyE => 'e', KeyF => 'f',
        KeyG => 'g', KeyH => 'h', KeyI => 'i', KeyJ => 'j', KeyK => 'k', KeyL => 'l',
        KeyM => 'm', KeyN => 'n', KeyO => 'o', KeyP => 'p', KeyQ => 'q', KeyR => 'r',
        KeyS => 's', KeyT => 't', KeyU => 'u', KeyV => 'v', KeyW => 'w', KeyX => 'x',
        KeyY => 'y', KeyZ => 'z',
        Digit0 => '0', Digit1 => '1', Digit2 => '2', Digit3 => '3', Digit4 => '4',
        Digit5 => '5', Digit6 => '6', Digit7 => '7', Digit8 => '8', Digit9 => '9',
        Minus => '-', Equal => '=', BracketLeft => '[', BracketRight => ']',
        Backslash => '\\', Semicolon => ';', Quote => '\'', Backquote => '`',
        Comma => ',', Period => '.', Slash => '/',
        _ => return None,
    })
}

/// The key part of a chord, with a **non-Latin layout fallback**.
///
/// winit reports a key two ways: `logical` — the character the active layout
/// produces (`ש` on Hebrew) — and `physical` — the key's position (`KeyA`).
/// Chords are written in Latin (`ctrl+a`, `prefix t`), so on a Hebrew/Russian/…
/// layout they'd never match. When `fallback` is on and the layout produced a
/// non-ASCII character, use the key's US-QWERTY position instead. ASCII
/// characters keep their layout meaning, so Latin layouts (AZERTY, Dvorak)
/// behave as before — there, `q` on the US `a` position must stay `q`.
pub fn chord_key(logical: &Key, physical: PhysicalKey, fallback: bool) -> Option<String> {
    if let (true, Key::Character(s), PhysicalKey::Code(code)) = (fallback, logical, physical) {
        if !s.is_ascii() {
            if let Some(c) = physical_name(code) {
                return Some(c.to_string());
            }
        }
    }
    key_name(logical)
}

/// Canonical modifier prefix (`ctrl+`, `ctrl+shift+`, …) in a fixed order so the
/// same combination always renders identically.
fn mods_prefix(mods: ModifiersState) -> String {
    let mut s = String::new();
    if mods.control_key() {
        s.push_str("ctrl+");
    }
    if mods.alt_key() {
        s.push_str("alt+");
    }
    if mods.shift_key() {
        s.push_str("shift+");
    }
    if mods.super_key() {
        s.push_str("super+");
    }
    s
}

/// The canonical global chord a live keypress represents, e.g. `ctrl+shift+c`.
///
/// The non-Latin fallback applies only with Ctrl/Alt/Super held: a bare (or
/// Shift-ed) Hebrew letter is just typing and stays itself.
pub fn event_global_chord(event: &KeyEvent, mods: ModifiersState) -> Option<String> {
    let fallback = mods.control_key() || mods.alt_key() || mods.super_key();
    let key = chord_key(&event.logical_key, event.physical_key, fallback)?;
    Some(format!("{}{}", mods_prefix(mods), key))
}

/// The canonical prefixed chord a post-prefix keypress represents, e.g. `prefix r`.
/// The key after the prefix is always a command, so the fallback always applies
/// (`Ctrl-A` then the `t` key works even though Hebrew types `א` there).
pub fn event_prefixed_chord(event: &KeyEvent) -> Option<String> {
    Some(format!("prefix {}", chord_key(&event.logical_key, event.physical_key, true)?))
}

/// Normalize a config-file chord string to canonical form. Accepts either
/// `prefix <key>` or a modifier combo like `Ctrl+Shift+C` in any order/case.
/// Returns `None` for an unparseable spec (unknown modifier / empty key).
pub fn canonical(spec: &str) -> Option<String> {
    let spec = spec.trim();
    if let Some(rest) = spec.strip_prefix("prefix ").or_else(|| spec.strip_prefix("prefix+")) {
        let key = rest.trim().to_lowercase();
        return (!key.is_empty()).then(|| format!("prefix {key}"));
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut sup = false;
    let mut key = None;
    for tok in spec.split('+') {
        match tok.trim().to_lowercase().as_str() {
            "" => return None,
            "ctrl" | "control" => ctrl = true,
            "alt" | "opt" | "option" => alt = true,
            "shift" => shift = true,
            "super" | "cmd" | "meta" | "win" => sup = true,
            k => {
                if key.is_some() {
                    return None; // two non-modifier tokens
                }
                key = Some(k.to_string());
            }
        }
    }
    let key = key?;
    // "prefix" is the sequence keyword, never a bindable key on its own.
    if key == "prefix" {
        return None;
    }
    let mut out = String::new();
    if ctrl {
        out.push_str("ctrl+");
    }
    if alt {
        out.push_str("alt+");
    }
    if shift {
        out.push_str("shift+");
    }
    if sup {
        out.push_str("super+");
    }
    out.push_str(&key);
    Some(out)
}

/// Raw `keys.toml` shape (all optional): a `prefix`, a `[core]` table of
/// action → chord overrides, and a `[commands]` table of plugin-command → chord.
#[derive(Debug, Default, Deserialize)]
struct RawKeys {
    prefix: Option<String>,
    #[serde(default)]
    core: HashMap<CoreAction, String>,
    #[serde(default)]
    commands: HashMap<String, String>,
}

/// The resolved key configuration: a canonical prefix chord, canonical chords for
/// every core action (defaults filled in), and any plugin-command overrides.
#[derive(Debug, Clone)]
pub struct KeyConfig {
    pub prefix: String,
    pub core: HashMap<CoreAction, String>,
    pub commands: HashMap<String, String>,
}

impl Default for KeyConfig {
    fn default() -> Self {
        let core = CoreAction::ALL
            .iter()
            .map(|a| (*a, canonical(a.default_chord()).unwrap()))
            .collect();
        Self { prefix: "ctrl+a".into(), core, commands: HashMap::new() }
    }
}

impl KeyConfig {
    /// Load `~/.config/jetem/keys.toml`, falling back to (and filling gaps from)
    /// the built-in defaults. A malformed file yields the defaults, like the theme.
    pub fn load() -> Self {
        let raw: RawKeys = match keys_path().and_then(|p| std::fs::read_to_string(p).ok()) {
            Some(text) => toml::from_str(&text).unwrap_or_default(),
            None => RawKeys::default(),
        };
        let mut cfg = KeyConfig::default();
        if let Some(p) = raw.prefix.as_deref().and_then(canonical) {
            cfg.prefix = p;
        }
        for (action, spec) in &raw.core {
            if let Some(c) = canonical(spec) {
                cfg.core.insert(*action, c);
            }
        }
        for (cmd, spec) in &raw.commands {
            if let Some(c) = canonical(spec) {
                cfg.commands.insert(cmd.clone(), c);
            }
        }
        cfg
    }
}

fn keys_path() -> Option<std::path::PathBuf> {
    crate::config::config_dir().map(|d| d.join("keys.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::{KeyCode, PhysicalKey};

    fn ch(s: &str) -> Key {
        Key::Character(s.into())
    }

    // Non-Latin layouts: the layout's character is Hebrew, so fall back to
    // where the key sits on a US keyboard.
    #[test]
    fn hebrew_char_falls_back_to_physical_key() {
        let k = chord_key(&ch("ש"), PhysicalKey::Code(KeyCode::KeyA), true);
        assert_eq!(k.as_deref(), Some("a"));
        let k = chord_key(&ch("א"), PhysicalKey::Code(KeyCode::KeyT), true);
        assert_eq!(k.as_deref(), Some("t"));
    }

    #[test]
    fn ascii_chars_keep_their_layout_meaning() {
        // English: unchanged.
        assert_eq!(chord_key(&ch("a"), PhysicalKey::Code(KeyCode::KeyA), true).as_deref(), Some("a"));
        // AZERTY: `q` sits on the US `a` position — it must stay `q`, or Ctrl-Q
        // would turn into the prefix for French users.
        assert_eq!(chord_key(&ch("q"), PhysicalKey::Code(KeyCode::KeyA), true).as_deref(), Some("q"));
    }

    #[test]
    fn fallback_off_keeps_the_layout_char() {
        // Plain typing (no Ctrl/Alt/Super, no prefix): Hebrew stays Hebrew.
        assert_eq!(chord_key(&ch("ש"), PhysicalKey::Code(KeyCode::KeyA), false).as_deref(), Some("ש"));
    }

    #[test]
    fn physical_names_cover_letters_digits_and_punctuation() {
        assert_eq!(physical_name(KeyCode::KeyZ), Some('z'));
        assert_eq!(physical_name(KeyCode::Digit7), Some('7'));
        assert_eq!(physical_name(KeyCode::Slash), Some('/'));
        assert_eq!(physical_name(KeyCode::Backslash), Some('\\'));
        assert_eq!(physical_name(KeyCode::F1), None);
    }

    #[test]
    fn canonicalizes_modifier_order_and_case() {
        assert_eq!(canonical("Shift+Ctrl+C").as_deref(), Some("ctrl+shift+c"));
        assert_eq!(canonical("ctrl+shift+c").as_deref(), Some("ctrl+shift+c"));
        assert_eq!(canonical("CMD+k").as_deref(), Some("super+k"));
        assert_eq!(canonical("prefix R").as_deref(), Some("prefix r"));
        assert_eq!(canonical("shift+pageup").as_deref(), Some("shift+pageup"));
    }

    #[test]
    fn rejects_bad_specs() {
        assert_eq!(canonical("ctrl+a+b"), None); // two keys
        assert_eq!(canonical("ctrl+"), None); // empty key
        assert_eq!(canonical("prefix "), None); // empty prefixed key
    }

    #[test]
    fn defaults_reproduce_current_bindings() {
        let c = KeyConfig::default();
        assert_eq!(c.prefix, "ctrl+a");
        assert_eq!(c.core[&CoreAction::Recall], "prefix r");
        assert_eq!(c.core[&CoreAction::Copy], "ctrl+shift+c");
        assert_eq!(c.core[&CoreAction::ScrollUp], "shift+pageup");
    }
}
