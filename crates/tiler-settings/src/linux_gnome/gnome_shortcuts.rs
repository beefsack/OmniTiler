//! GNOME host shortcut primitives: GVariant `strv` text conversion
//! for foreign schemas, plus conversion between Mutter accelerator
//! spellings and physical chords.
//!
//! Only three operations, for the backend that consumes them:
//! [`parse_strv_value`] / [`format_strv_value`] for one `as` key's
//! entries, [`parse_physical_accelerator`] for conservative
//! spelling-to-physical recognition, and [`format_physical_accelerator`]
//! for authored physical chords. No ledger, no `Apply`, no policy.
//!
//! Modifier equivalence follows Mutter's own parser
//! (`meta_parse_accelerator`, `src/core/meta-accel-parse.c` in Mutter
//! 51.1, copied from GTK): spellings are case-insensitive and
//! `<Ctl>`/`<Ctrl>`/`<Control>`/`<Primary>` all mean Control;
//! `<Alt>` means Mod1; `<Shift>`/`<Shft>` mean Shift. `<Super>`
//! is recognised as Super. `<Meta>`, `<Hyper>` and `<Mod2>`..`<Mod5>`
//! are *distinct* masks (Clutter `CLUTTER_*_MASK`) devirtualised separately
//! against the live keymap (`devirtualize_modifiers`, `src/core/keybindings.c`),
//! so none of them is equated with a physical category here: a
//! spelling carrying one is unrecognised (`None`) and preserved
//! verbatim, never stripped. `<Win>`, `<Cmd>`, `<Command>` are not
//! parsed by Mutter at all and are likewise left alone.
//!
//! Key equivalence is layout-independent only: raw `0xNN` keycodes
//! (evdev+8), lower-case letter keysyms, digit keysyms, and the
//! named navigation keys below map to [`KeyCode`]s - but only with
//! at least one verified modifier, matching how the backend
//! consumes bindings (bare letters/F-keys are ordinary typing or
//! unbound, never stripped). Uppercase-letter keysyms (`<Super>H`)
//! still resolve through the active keymap in Mutter, so they are
//! `None` here.
//!
//! Digit keysyms (`<Super>2`, `<Shift><Super>2`) map to the
//! physical Digit keys deliberately. Mutter resolves a keysym to
//! keycodes through the active keymap
//! (`add_keysym_keycodes_from_layout`, `src/core/keybindings.c`):
//! it takes the first level at which the keysym appears and grabs
//! those keycodes with the chord's mask, which is exactly the
//! keycode our raw `0xNN` chords grab. In layouts where digits are
//! shifted symbols (AZERTY, BE, Bepo), the digit keysym sits at
//! level 1 on its own AE key, so the contested keycode is the same
//! physical digit key. The known limitation is layouts that place
//! a digit keysym elsewhere: Hungarian (`hu`) puts `0` on the TLDE
//! key and has no `0` on AE10, and a few variants (one-handed
//! Dvorak, Colemak-DH wide, Dvorak Programmer, some Lithuanian
//! layouts) relocate digits. There a foreign `<Super>0` grabs a
//! different keycode than physical Digit0, so treating it as a
//! conflict clears a chord that was not blocking the grab. That
//! only ever happens through the displayed, explicitly approved
//! Apply strip and is exactly restored on Restore; no exception
//! table is kept.

use std::fmt;

use tiler_core::shortcuts::{KeyCode, PhysicalChord, PhysicalModifiers};

// ---------------------------------------------------------------------------
// GVariant `as` text
// ---------------------------------------------------------------------------

/// Failure parsing one GVariant `as` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrvParseError(pub String);

impl fmt::Display for StrvParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid GVariant string array: {}", self.0)
    }
}

impl std::error::Error for StrvParseError {}

fn strv_err(message: impl Into<String>) -> StrvParseError {
    StrvParseError(message.into())
}

/// Parse `gsettings get` text for an `as` key: optional `@as`
/// annotation, `[...]` of comma-separated single- or double-quoted
/// strings, arbitrary whitespace, GVariant escapes (`\\`, `\'`,
/// `\"`, `\n`, `\r`, `\t`, `\b`, `\f`, `\v`, `\a`, `\xHH` ≤ 0x7f -
/// GLib rejects larger bytes in string literals - `\uHHHH`,
/// `\UHHHHHHHH`). Numbers, bare words, trailing commas and trailing
/// text are refused so a mistyped value cannot be silently rewritten.
pub(super) fn parse_strv_value(text: &str) -> Result<Vec<String>, StrvParseError> {
    let mut cursor = Cursor::new(text);
    cursor.skip_ws();
    if cursor.peek() == Some('@') {
        cursor.bump();
        for expected in "as".chars() {
            if cursor.bump() != Some(expected) {
                return Err(strv_err(format!("expected '@as' annotation in {text:?}")));
            }
        }
        cursor.skip_ws();
    }
    if cursor.bump() != Some('[') {
        return Err(strv_err(format!("expected '[' in {text:?}")));
    }
    let mut entries = Vec::new();
    cursor.skip_ws();
    if cursor.peek() == Some(']') {
        cursor.bump();
        cursor.skip_ws();
        if cursor.peek().is_some() {
            return Err(strv_err(format!("trailing text after array in {text:?}")));
        }
        return Ok(entries);
    }
    loop {
        cursor.skip_ws();
        entries.push(parse_quoted(&mut cursor, text)?);
        cursor.skip_ws();
        match cursor.bump() {
            Some(',') => {
                cursor.skip_ws();
                if cursor.peek() == Some(']') {
                    return Err(strv_err(format!("trailing comma in {text:?}")));
                }
            }
            Some(']') => break,
            other => {
                return Err(strv_err(format!(
                    "expected ',' or ']' in {text:?}, found {other:?}"
                )));
            }
        }
    }
    cursor.skip_ws();
    if cursor.peek().is_some() {
        return Err(strv_err(format!("trailing text after array in {text:?}")));
    }
    Ok(entries)
}

/// Serialise entries for `gsettings set`: single-quoted, every entry
/// quoted (including `''`, Mutter's disable marker); `[]` when empty.
pub(super) fn format_strv_value(entries: &[String]) -> String {
    let mut out = String::from("[");
    for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push('\'');
        for ch in entry.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '\'' => out.push_str("\\'"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{0008}' => out.push_str("\\b"),
                '\u{000c}' => out.push_str("\\f"),
                _ => out.push(ch),
            }
        }
        out.push('\'');
    }
    out.push(']');
    out
}

struct Cursor<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            chars: text.chars().peekable(),
        }
    }
    fn peek(&mut self) -> Option<char> {
        self.chars.peek().copied()
    }
    fn bump(&mut self) -> Option<char> {
        self.chars.next()
    }
    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(c) if c.is_whitespace()) {
            self.bump();
        }
    }
}

fn parse_quoted(cursor: &mut Cursor<'_>, whole: &str) -> Result<String, StrvParseError> {
    let quote = match cursor.bump() {
        Some(q @ ('\'' | '"')) => q,
        other => {
            return Err(strv_err(format!(
                "expected quoted string in {whole:?}, found {other:?}"
            )));
        }
    };
    let mut out = String::new();
    loop {
        match cursor.bump() {
            None => return Err(strv_err(format!("unterminated string in {whole:?}"))),
            Some(c) if c == quote => return Ok(out),
            Some('\\') => parse_escape(cursor, whole, &mut out)?,
            Some('\n' | '\r') => {
                return Err(strv_err(format!("raw newline in string in {whole:?}")));
            }
            Some(c) => out.push(c),
        }
    }
}

fn parse_escape(
    cursor: &mut Cursor<'_>,
    whole: &str,
    out: &mut String,
) -> Result<(), StrvParseError> {
    let simple = match cursor.bump() {
        None => return Err(strv_err(format!("trailing escape in {whole:?}"))),
        Some('x') => {
            let value = parse_hex(cursor, 2, whole)?;
            if value > 0x7f {
                return Err(strv_err(format!("\\x escape out of range in {whole:?}")));
            }
            char::from_u32(value).ok_or_else(|| strv_err(format!("bad \\x escape in {whole:?}")))?
        }
        Some('u') => {
            let value = parse_hex(cursor, 4, whole)?;
            char::from_u32(value).ok_or_else(|| strv_err(format!("bad \\u escape in {whole:?}")))?
        }
        Some('U') => {
            let value = parse_hex(cursor, 8, whole)?;
            char::from_u32(value).ok_or_else(|| strv_err(format!("bad \\U escape in {whole:?}")))?
        }
        Some(other) => match other {
            '\\' => '\\',
            '\'' => '\'',
            '"' => '"',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'b' => '\u{0008}',
            'f' => '\u{000c}',
            'v' => '\u{000b}',
            'a' => '\u{0007}',
            _ => return Err(strv_err(format!("unknown escape \\{other} in {whole:?}"))),
        },
    };
    out.push(simple);
    Ok(())
}

fn parse_hex(cursor: &mut Cursor<'_>, digits: usize, whole: &str) -> Result<u32, StrvParseError> {
    let mut value = 0u32;
    for _ in 0..digits {
        match cursor.bump() {
            Some(c) => {
                value = value * 16
                    + c.to_digit(16)
                        .ok_or_else(|| strv_err(format!("bad hex digit in {whole:?}")))?;
            }
            None => return Err(strv_err(format!("truncated hex escape in {whole:?}"))),
        }
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// Accelerator spelling <-> physical chord
// ---------------------------------------------------------------------------

/// Failure formatting one physical chord: the TS binder would refuse
/// to register the spelling, so the caller must not write it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthoredChordError {
    /// Non-function key without Super/Control/Alt (bare or shift-only).
    RequiresModifier(KeyCode),
    /// No evidenced Mutter spelling (brackets, F25+ and similar).
    UnmappableKey(KeyCode),
    /// `<Super>l` (screen lock) is never bindable here.
    ProtectedSuperL,
}

impl fmt::Display for AuthoredChordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RequiresModifier(key) => write!(
                f,
                "key '{}' requires Super, Control or Alt for a GNOME accelerator",
                key.as_str()
            ),
            Self::UnmappableKey(key) => write!(
                f,
                "key '{}' has no evidenced Mutter accelerator spelling",
                key.as_str()
            ),
            Self::ProtectedSuperL => f.write_str("<Super>l is reserved for screen lock"),
        }
    }
}

impl std::error::Error for AuthoredChordError {}

/// Format the Mutter accelerator for one physical chord, exactly as
/// the TS projection does. Refuses anything the TS binder's
/// allowlist would refuse registration for: no modifier at all
/// (even bare F-keys - the binder requires at least one), shift-only
/// non-function keys, unmappable keys, and `<Super>l`.
pub(super) fn format_physical_accelerator(
    physical: PhysicalChord,
) -> Result<String, AuthoredChordError> {
    let key = mutter_key(physical.key).ok_or(AuthoredChordError::UnmappableKey(physical.key))?;
    let mods = physical.modifiers;
    if mods.is_empty()
        || (!physical.key.is_function_key() && !mods.super_or_cmd && !mods.ctrl && !mods.alt_or_opt)
    {
        return Err(AuthoredChordError::RequiresModifier(physical.key));
    }
    if mods.super_or_cmd
        && !mods.ctrl
        && !mods.alt_or_opt
        && !mods.shift
        && physical.key == KeyCode::KeyL
    {
        return Err(AuthoredChordError::ProtectedSuperL);
    }
    let mut out = String::new();
    if mods.super_or_cmd {
        out.push_str("<Super>");
    }
    if mods.ctrl {
        out.push_str("<Control>");
    }
    if mods.alt_or_opt {
        out.push_str("<Alt>");
    }
    if mods.shift {
        out.push_str("<Shift>");
    }
    out.push_str(key);
    Ok(out)
}

/// Conservative spelling-to-physical recognition for conflict
/// stripping. `Some` only when every modifier is a verified Mutter
/// alias for a physical category (`Control`/`Ctrl`/`Ctl`/`Primary`,
/// `Alt`/`Mod1`, `Shift`/`Shft`, `Super` - all case-insensitive per
/// Mutter's parser) *and* the key maps layout-independently (raw
/// `0xNN` keycodes, lowercase letters, digit keysyms, named
/// navigation keys, F1-F24; see the module docs for the digit
/// keysym layout caveat).
/// In particular `<Meta>`, `<Hyper>`, `<Mod2>`..`<Mod5>`, `<Win>`,
/// `<Cmd>` spellings, uppercase keysyms, padded or duplicate-
/// modifier text, disable markers (`""`, `"disabled"`) and anything
/// else are `None`: preserve the entry verbatim, never strip it.
pub(super) fn parse_physical_accelerator(text: &str) -> Option<PhysicalChord> {
    if text.is_empty() || text != text.trim() {
        return None;
    }
    let mut modifiers = PhysicalModifiers::NONE;
    let mut seen_modifier = false;
    let mut rest = text;
    while let Some(after_open) = rest.strip_prefix('<') {
        seen_modifier = true;
        let end = after_open.find('>')?;
        let (flag, already) = verified_modifier(&after_open[..end])?;
        if already(&modifiers) {
            return None;
        }
        flag(&mut modifiers);
        rest = &after_open[end + 1..];
    }
    if !seen_modifier || rest.is_empty() || rest.contains(['<', '>', ' ', '+']) {
        return None;
    }
    Some(PhysicalChord {
        modifiers,
        key: physical_key(rest)?,
    })
}

type ModFlag = (fn(&mut PhysicalModifiers), fn(&PhysicalModifiers) -> bool);

fn verified_modifier(name: &str) -> Option<ModFlag> {
    // Mutter matches case-insensitively, and <Primary> means Control
    // in its parser (verified in meta-accel-parse.c, Mutter 51.1).
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "super" => Some((|m| m.super_or_cmd = true, |m| m.super_or_cmd)),
        "control" | "ctrl" | "ctl" | "primary" => Some((|m| m.ctrl = true, |m| m.ctrl)),
        "alt" | "mod1" => Some((|m| m.alt_or_opt = true, |m| m.alt_or_opt)),
        "shift" | "shft" => Some((|m| m.shift = true, |m| m.shift)),
        _ => None,
    }
}

/// Layout-independent key spellings only, plus digit keysyms
/// (mapped to the physical digit row; see module docs for the
/// layout caveat). Uppercase letter keysyms intentionally absent:
/// Mutter resolves them via the active keymap.
fn physical_key(spelling: &str) -> Option<KeyCode> {
    if let Some(code) = spelling.strip_prefix("0x")
        && code.len() == 2
        && code.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return match spelling {
            "0x0a" => Some(KeyCode::Digit1),
            "0x0b" => Some(KeyCode::Digit2),
            "0x0c" => Some(KeyCode::Digit3),
            "0x0d" => Some(KeyCode::Digit4),
            "0x0e" => Some(KeyCode::Digit5),
            "0x0f" => Some(KeyCode::Digit6),
            "0x10" => Some(KeyCode::Digit7),
            "0x11" => Some(KeyCode::Digit8),
            "0x12" => Some(KeyCode::Digit9),
            "0x13" => Some(KeyCode::Digit0),
            _ => None,
        };
    }
    if spelling.len() == 1 {
        let byte = spelling.as_bytes()[0];
        if byte.is_ascii_digit() {
            return Some(match byte {
                b'1' => KeyCode::Digit1,
                b'2' => KeyCode::Digit2,
                b'3' => KeyCode::Digit3,
                b'4' => KeyCode::Digit4,
                b'5' => KeyCode::Digit5,
                b'6' => KeyCode::Digit6,
                b'7' => KeyCode::Digit7,
                b'8' => KeyCode::Digit8,
                b'9' => KeyCode::Digit9,
                b'0' => KeyCode::Digit0,
                _ => return None,
            });
        }
        if byte.is_ascii_lowercase() {
            return Some(match byte {
                b'a' => KeyCode::KeyA,
                b'b' => KeyCode::KeyB,
                b'c' => KeyCode::KeyC,
                b'd' => KeyCode::KeyD,
                b'e' => KeyCode::KeyE,
                b'f' => KeyCode::KeyF,
                b'g' => KeyCode::KeyG,
                b'h' => KeyCode::KeyH,
                b'i' => KeyCode::KeyI,
                b'j' => KeyCode::KeyJ,
                b'k' => KeyCode::KeyK,
                b'l' => KeyCode::KeyL,
                b'm' => KeyCode::KeyM,
                b'n' => KeyCode::KeyN,
                b'o' => KeyCode::KeyO,
                b'p' => KeyCode::KeyP,
                b'q' => KeyCode::KeyQ,
                b'r' => KeyCode::KeyR,
                b's' => KeyCode::KeyS,
                b't' => KeyCode::KeyT,
                b'u' => KeyCode::KeyU,
                b'v' => KeyCode::KeyV,
                b'w' => KeyCode::KeyW,
                b'x' => KeyCode::KeyX,
                b'y' => KeyCode::KeyY,
                b'z' => KeyCode::KeyZ,
                _ => return None,
            });
        }
        return None;
    }
    if let Some(key) = f_key(spelling) {
        return Some(key);
    }
    Some(match spelling {
        "Left" => KeyCode::ArrowLeft,
        "Down" => KeyCode::ArrowDown,
        "Up" => KeyCode::ArrowUp,
        "Right" => KeyCode::ArrowRight,
        "Home" => KeyCode::Home,
        "End" => KeyCode::End,
        "Page_Up" => KeyCode::PageUp,
        "Page_Down" => KeyCode::PageDown,
        "Tab" => KeyCode::Tab,
        "space" => KeyCode::Space,
        "Escape" => KeyCode::Escape,
        "Delete" => KeyCode::Delete,
        "Return" => KeyCode::Return,
        "BackSpace" => KeyCode::Backspace,
        "Insert" => KeyCode::Insert,
        "equal" => KeyCode::Equal,
        "minus" => KeyCode::Minus,
        _ => return None,
    })
}

fn f_key(spelling: &str) -> Option<KeyCode> {
    let number = spelling.strip_prefix('F')?.parse::<u32>().ok()?;
    // Reject non-canonical forms (`F01`, `F+1`) the binder refuses.
    if spelling != format!("F{number}") || !(1..=24).contains(&number) {
        return None;
    }
    Some(match number {
        1 => KeyCode::F1,
        2 => KeyCode::F2,
        3 => KeyCode::F3,
        4 => KeyCode::F4,
        5 => KeyCode::F5,
        6 => KeyCode::F6,
        7 => KeyCode::F7,
        8 => KeyCode::F8,
        9 => KeyCode::F9,
        10 => KeyCode::F10,
        11 => KeyCode::F11,
        12 => KeyCode::F12,
        13 => KeyCode::F13,
        14 => KeyCode::F14,
        15 => KeyCode::F15,
        16 => KeyCode::F16,
        17 => KeyCode::F17,
        18 => KeyCode::F18,
        19 => KeyCode::F19,
        20 => KeyCode::F20,
        21 => KeyCode::F21,
        22 => KeyCode::F22,
        23 => KeyCode::F23,
        24 => KeyCode::F24,
        _ => return None,
    })
}

fn mutter_key(key: KeyCode) -> Option<&'static str> {
    Some(match key {
        KeyCode::Digit1 => "0x0a",
        KeyCode::Digit2 => "0x0b",
        KeyCode::Digit3 => "0x0c",
        KeyCode::Digit4 => "0x0d",
        KeyCode::Digit5 => "0x0e",
        KeyCode::Digit6 => "0x0f",
        KeyCode::Digit7 => "0x10",
        KeyCode::Digit8 => "0x11",
        KeyCode::Digit9 => "0x12",
        KeyCode::Digit0 => "0x13",
        KeyCode::ArrowLeft => "Left",
        KeyCode::ArrowDown => "Down",
        KeyCode::ArrowUp => "Up",
        KeyCode::ArrowRight => "Right",
        KeyCode::Home => "Home",
        KeyCode::End => "End",
        KeyCode::PageUp => "Page_Up",
        KeyCode::PageDown => "Page_Down",
        KeyCode::Tab => "Tab",
        KeyCode::Space => "space",
        KeyCode::Escape => "Escape",
        KeyCode::Delete => "Delete",
        KeyCode::Minus => "minus",
        KeyCode::Equal => "equal",
        KeyCode::KeyA => "a",
        KeyCode::KeyB => "b",
        KeyCode::KeyC => "c",
        KeyCode::KeyD => "d",
        KeyCode::KeyE => "e",
        KeyCode::KeyF => "f",
        KeyCode::KeyG => "g",
        KeyCode::KeyH => "h",
        KeyCode::KeyI => "i",
        KeyCode::KeyJ => "j",
        KeyCode::KeyK => "k",
        KeyCode::KeyL => "l",
        KeyCode::KeyM => "m",
        KeyCode::KeyN => "n",
        KeyCode::KeyO => "o",
        KeyCode::KeyP => "p",
        KeyCode::KeyQ => "q",
        KeyCode::KeyR => "r",
        KeyCode::KeyS => "s",
        KeyCode::KeyT => "t",
        KeyCode::KeyU => "u",
        KeyCode::KeyV => "v",
        KeyCode::KeyW => "w",
        KeyCode::KeyX => "x",
        KeyCode::KeyY => "y",
        KeyCode::KeyZ => "z",
        _ => {
            if key.is_function_key() {
                key.as_str()
            } else {
                return None;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phys(s: bool, c: bool, a: bool, sh: bool, key: KeyCode) -> PhysicalChord {
        PhysicalChord {
            modifiers: PhysicalModifiers {
                super_or_cmd: s,
                ctrl: c,
                alt_or_opt: a,
                shift: sh,
            },
            key,
        }
    }

    #[test]
    fn strv_forms_and_escapes() {
        assert_eq!(parse_strv_value("[]").expect("empty"), Vec::<String>::new());
        assert_eq!(
            parse_strv_value("@as []").expect("annotated"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_strv_value("['<Super>h', '<Super>Left']").expect("pair"),
            vec!["<Super>h".to_owned(), "<Super>Left".to_owned()]
        );
        assert_eq!(
            parse_strv_value("  [ '<Super>h' ,\n  '<Super>Left' ] ").expect("ws"),
            vec!["<Super>h".to_owned(), "<Super>Left".to_owned()]
        );
        assert_eq!(
            parse_strv_value("[\"<Super>h\"]").expect("dq"),
            vec!["<Super>h".to_owned()]
        );
        assert_eq!(
            parse_strv_value("['']").expect("empty entry"),
            vec![String::new()]
        );
        assert_eq!(
            parse_strv_value("['disabled']").expect("marker"),
            vec!["disabled".to_owned()]
        );

        let entries = vec![
            "plain".to_owned(),
            "with'quote".to_owned(),
            "with\\backslash".to_owned(),
            "tab\tnewline\ncr\r".to_owned(),
            String::new(),
        ];
        assert_eq!(
            parse_strv_value(&format_strv_value(&entries)).expect("rt"),
            entries
        );
        assert_eq!(
            parse_strv_value(r"['a\'b', 'c\\d', 'e\nf', 'g\t']").expect("esc"),
            vec![
                "a'b".to_owned(),
                "c\\d".to_owned(),
                "e\nf".to_owned(),
                "g\t".to_owned()
            ]
        );
        assert_eq!(
            parse_strv_value(r"['A', 'é']").expect("unicode"),
            vec!["A".to_owned(), "é".to_owned()]
        );
        for bad in [
            "",
            "true",
            "42",
            "'<Super>h'",
            "['a',]",
            "['a'",
            "['a'] x",
            "[1, 2]",
            "[true]",
            "['a' 'b']",
            "@s ['a']",
            "['unterminated]",
        ] {
            assert!(parse_strv_value(bad).is_err(), "must refuse {bad:?}");
        }
        assert!(parse_strv_value(r"['\q']").is_err());
        assert!(parse_strv_value(r"['\x80']").is_err());
        assert!(parse_strv_value("['a\rb']").is_err());
    }

    #[test]
    fn parse_matches_binder_and_verified_aliases() {
        assert_eq!(
            parse_physical_accelerator("<Super>h"),
            Some(phys(true, false, false, false, KeyCode::KeyH))
        );
        assert_eq!(
            parse_physical_accelerator("<Shift><Super>0x0a"),
            Some(phys(true, false, false, true, KeyCode::Digit1))
        );
        // Digit keysyms map to the physical digit row (module docs
        // carry the layout caveat, e.g. Hungarian TLDE `0`).
        for (digit, key) in [
            ('1', KeyCode::Digit1),
            ('2', KeyCode::Digit2),
            ('3', KeyCode::Digit3),
            ('4', KeyCode::Digit4),
            ('5', KeyCode::Digit5),
            ('6', KeyCode::Digit6),
            ('7', KeyCode::Digit7),
            ('8', KeyCode::Digit8),
            ('9', KeyCode::Digit9),
            ('0', KeyCode::Digit0),
        ] {
            assert_eq!(
                parse_physical_accelerator(&format!("<Super>{digit}")),
                Some(phys(true, false, false, false, key)),
                "<Super>{digit}"
            );
        }
        assert_eq!(
            parse_physical_accelerator("<Shift><Super>2"),
            Some(phys(true, false, false, true, KeyCode::Digit2))
        );
        // Verified Mutter aliases (case-insensitive, meta-accel-parse.c).
        for spelling in ["<Control>x", "<Ctrl>x", "<Ctl>x", "<Primary>x", "<CTRL>x"] {
            assert_eq!(
                parse_physical_accelerator(spelling),
                Some(phys(false, true, false, false, KeyCode::KeyX)),
                "{spelling}"
            );
        }
        for spelling in ["<Alt>x", "<Mod1>x", "<ALT>x", "<mod1>x"] {
            assert_eq!(
                parse_physical_accelerator(spelling),
                Some(phys(false, false, true, false, KeyCode::KeyX)),
                "{spelling}"
            );
        }
        for spelling in ["<Shift>x", "<Shft>x"] {
            assert_eq!(
                parse_physical_accelerator(spelling),
                Some(phys(false, false, false, true, KeyCode::KeyX)),
                "{spelling}"
            );
        }
        assert_eq!(
            parse_physical_accelerator("<Super>F12"),
            Some(phys(true, false, false, false, KeyCode::F12))
        );
        assert_eq!(
            parse_physical_accelerator("<Control><Alt>Delete"),
            Some(phys(false, true, true, false, KeyCode::Delete))
        );
    }

    #[test]
    fn parse_leaves_unverified_or_layout_dependent_unstripped() {
        // Distinct Mutter masks: never equated with Super/Alt here.
        for spelling in ["<Meta>l", "<Hyper>l", "<Mod4>l", "<Mod2>x", "<Mod5>x"] {
            assert_eq!(parse_physical_accelerator(spelling), None, "{spelling}");
        }
        // Not parsed by Mutter at all.
        for spelling in ["<Win>x", "<Cmd>x", "<Command>x"] {
            assert_eq!(parse_physical_accelerator(spelling), None, "{spelling}");
        }
        // Layout-dependent keysyms: consequences documented at module top.
        for spelling in [
            "<Super>H",
            "<Super>KP_1",
            "<Super>XF86AudioPlay",
            "<Super>Print",
            "<Super>Above_Tab",
        ] {
            assert_eq!(parse_physical_accelerator(spelling), None, "{spelling}");
        }
        // Bare keys (even F-keys) stay unstripped: no verified modifier.
        for spelling in [
            "",
            "disabled",
            "x",
            "F5",
            "<Super>",
            "<Super><Super>x",
            " <Super>x",
            "<Super>x ",
            "<Super>Returnx",
            "<Super>!",
            "<Super>F01",
            "<Super>F25",
        ] {
            assert_eq!(parse_physical_accelerator(spelling), None, "{spelling:?}");
        }
    }

    #[test]
    fn format_matches_ts_projection_and_refusals() {
        let cases: &[(PhysicalChord, &str)] = &[
            (phys(true, false, false, false, KeyCode::KeyH), "<Super>h"),
            (
                phys(true, false, false, true, KeyCode::Digit1),
                "<Super><Shift>0x0a",
            ),
            (
                phys(true, false, false, false, KeyCode::ArrowLeft),
                "<Super>Left",
            ),
            (
                phys(true, false, false, false, KeyCode::PageUp),
                "<Super>Page_Up",
            ),
            (phys(false, true, false, false, KeyCode::KeyA), "<Control>a"),
            (
                phys(false, false, true, true, KeyCode::Escape),
                "<Alt><Shift>Escape",
            ),
            (
                phys(true, false, false, false, KeyCode::Space),
                "<Super>space",
            ),
            (
                phys(true, false, false, false, KeyCode::Minus),
                "<Super>minus",
            ),
            (
                phys(true, false, false, false, KeyCode::Equal),
                "<Super>equal",
            ),
            (phys(true, false, false, false, KeyCode::F5), "<Super>F5"),
        ];
        for (chord, expected) in cases {
            assert_eq!(
                format_physical_accelerator(*chord).expect("formats"),
                *expected
            );
            assert_eq!(parse_physical_accelerator(expected), Some(*chord));
        }
        // Bare F-key formats fine for core chords but the TS binder
        // refuses registration (allowlist requires a modifier), so
        // authored formatting must refuse it too.
        assert_eq!(
            format_physical_accelerator(phys(false, false, false, false, KeyCode::F5)),
            Err(AuthoredChordError::RequiresModifier(KeyCode::F5))
        );
        assert_eq!(
            format_physical_accelerator(phys(false, false, false, true, KeyCode::KeyH)),
            Err(AuthoredChordError::RequiresModifier(KeyCode::KeyH))
        );
        assert_eq!(
            format_physical_accelerator(phys(true, false, false, false, KeyCode::KeyL)),
            Err(AuthoredChordError::ProtectedSuperL)
        );
        assert_eq!(
            format_physical_accelerator(phys(true, false, false, false, KeyCode::BracketLeft)),
            Err(AuthoredChordError::UnmappableKey(KeyCode::BracketLeft))
        );
    }
}
