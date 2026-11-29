//! A small glossary of the control bytes and escape sequences we *send* to the
//! shell, named by the key you press with the standard ANSI name in the comment.
//!
//! Terminals speak in bytes: a few single-byte C0 control codes, plus multi-byte
//! escape sequences that (almost) all start with `ESC [` — the "Control Sequence
//! Introducer" (CSI). Spelling those out as `0x1b` / `b"\x1b[A"` at every call
//! site is what makes terminal code cryptic; these names put the meaning up front.
//!
//! Convention here: **single control bytes are `u8`**, **multi-byte sequences are
//! `&str`** (all ASCII, so `.as_bytes()` gives the wire bytes). This is the
//! *outgoing* side only — incoming bytes are handled by the `vte` parser, which
//! hands us clean callbacks instead of raw escapes.

// --- single-byte C0 control codes -------------------------------------------

/// Ctrl-A (0x01) — SOH. We send this as a literal when the user presses the
/// `Ctrl-A` prefix twice (prefix, then `a`).
pub const CTRL_A: u8 = 0x01;
/// Escape (0x1b) — ESC. Sent for the Escape key, and starts every CSI sequence.
pub const ESC: u8 = 0x1b;
/// Enter (0x0d) — CR. Terminals send carriage-return, not line-feed.
pub const CR: u8 = b'\r';
/// Tab (0x09) — HT.
pub const TAB: u8 = b'\t';
/// Space (0x20).
pub const SPACE: u8 = b' ';
/// Backspace (0x7f) — DEL. What readline expects (not 0x08).
pub const BACKSPACE: u8 = 0x7f;

// --- multi-byte escape sequences (each begins with ESC `[`) ------------------

/// Cursor keys and Home/End come in **two forms**, chosen by DECCKM (`?1`, see
/// `Modes::app_cursor`): the *normal* CSI form below, and the *application* SS3
/// form (`ESC O` instead of `ESC [`). Programs that drive the screen — zsh's line
/// editor, vim, less — turn application mode on, and `xterm-256color`'s terminfo
/// (`kcuu1=\EOA`, `khome=\EOH`) describes that form, so sending the normal one
/// while the program expects SS3 means the key silently does nothing.
/// The final letter is the same in both; only the introducer differs.
pub const CURSOR_UP: &str = "\x1b[A";
pub const CURSOR_DOWN: &str = "\x1b[B";
pub const CURSOR_RIGHT: &str = "\x1b[C";
pub const CURSOR_LEFT: &str = "\x1b[D";
/// Home / End (CSI H / F).
pub const HOME: &str = "\x1b[H";
pub const END: &str = "\x1b[F";

/// The SS3 ("Single Shift 3") introducer — the application-mode counterpart of
/// `CSI`. `SS3` + the same final letter as above gives `ESC O A`, `ESC O H`, …
pub const SS3: &str = "\x1bO";
/// The CSI introducer, for the sequences we build at runtime (modified keys).
pub const CSI: &str = "\x1b[";

// --- the "tilde" keys (CSI <n> ~) -------------------------------------------
//
// The editing/paging keys are numbered rather than lettered, and — unlike the
// cursor keys — have only ONE form: DECCKM does not affect them.

/// Insert (CSI 2~).
pub const INSERT_NUM: u8 = 2;
/// Delete (CSI 3~) — forward delete. Note this is *not* Backspace (0x7f).
pub const DELETE_NUM: u8 = 3;
/// Page Up (CSI 5~).
pub const PAGE_UP_NUM: u8 = 5;
/// Page Down (CSI 6~).
pub const PAGE_DOWN_NUM: u8 = 6;

/// Function keys F5–F12, also tilde-form: `CSI <n> ~`.
///
/// The numbering has two famous gaps — 16 and 22 are skipped — so this is a
/// lookup table rather than arithmetic. (The gaps are a leftover from the DEC
/// VT220 keyboard, where those codes belonged to keys that didn't survive.)
/// F1–F4 are different again: they use the SS3 form with letters P/Q/R/S.
pub const FN_TILDE: [(u8, u8); 8] = [
    (5, 15),  // F5
    (6, 17),  // F6
    (7, 18),  // F7
    (8, 19),  // F8
    (9, 20),  // F9
    (10, 21), // F10
    (11, 23), // F11
    (12, 24), // F12
];
/// F1–F4 final letters, used with `SS3` (`ESC O P` … `ESC O S`).
pub const FN_SS3: [(u8, char); 4] = [(1, 'P'), (2, 'Q'), (3, 'R'), (4, 'S')];

/// Bracketed-paste markers (CSI 200~ / 201~): when a program enables `?2004`, we
/// wrap pasted text in these so it's treated as one inert block, not typing.
pub const PASTE_START: &str = "\x1b[200~";
pub const PASTE_END: &str = "\x1b[201~";

/// Mouse-event prefixes. SGR (`ESC[<`) writes decimal coordinates; the legacy
/// X10 form (`ESC[M`) packs each field into one offset byte. See `encode_mouse`.
pub const MOUSE_SGR: &str = "\x1b[<";
pub const MOUSE_X10: &str = "\x1b[M";
