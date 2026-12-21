//! Exact `iced::keyboard::Event::KeyPressed` -> `tiler_core::shortcuts::Chord`
//! mapping for the keybindings recorder (settings architecture section 3.3).
//!
//! The caller owns the capture lifecycle (pause lease, IME-off recording
//! focus); this module is pure: one pressed event plus the active
//! [`PrimaryModifierRole`] in, one [`CaptureKey`] out. `modified_key` and
//! `text` are never inspected.

use iced::keyboard::key::{Code, Named, Physical};
use iced::keyboard::{Event, Key};
use tiler_core::shortcuts::{
    Chord, ChordParseError, KeyCode, PhysicalModifiers, PrimaryModifierRole,
};

/// User-facing hint when a non-function key is recorded without `Primary`,
/// `Ctrl`, or `Alt` (the `Chord` invariant).
pub(crate) const INVALID_REQUIRES_MODIFIER: &str =
    "Add a modifier key (e.g., Super, Ctrl, or Alt) to avoid blocking normal typing.";

/// User-facing hint for numpad keys, which have no `KeyCode` yet.
pub(crate) const INVALID_NUMPAD: &str =
    "Numpad keys are not supported yet; use the top-row number keys instead.";

/// User-facing hint for keys with no `KeyCode` mapping.
pub(crate) const INVALID_UNSUPPORTED_KEY: &str = "That key cannot be recorded. Choose a letter, digit, function, navigation, or punctuation key.";

/// Outcome of mapping one keyboard event during chord capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureKey {
    /// Not a recordable press (release, modifier change, repeat, or a bare
    /// modifier); keep recording.
    Ignore,
    /// Bare `Escape`; cancel recording without recording a chord.
    Cancel,
    /// A recordable-looking press that cannot become a chord; the payload is
    /// an inline hint for the recorder row.
    Invalid(&'static str),
    /// A validated chord.
    Chord(Chord),
}

/// Map one keyboard event observed while the recorder is active.
///
/// `role` is the active primary-modifier role (GNOME stage default:
/// `PrimaryModifierRole::Super`, from the persisted `primary_modifier`);
/// physical modifier state is unobserved through it so, e.g., under
/// `Control` physical `Ctrl+Cmd` becomes logical `Primary+Ctrl`.
pub(crate) fn map(event: &Event, role: PrimaryModifierRole) -> CaptureKey {
    let Event::KeyPressed {
        key,
        physical_key,
        modifiers,
        repeat,
        ..
    } = event
    else {
        return CaptureKey::Ignore;
    };
    if *repeat || is_bare_modifier(key, *physical_key) {
        return CaptureKey::Ignore;
    }
    if matches!(key, Key::Named(Named::Escape)) && modifiers.is_empty() {
        return CaptureKey::Cancel;
    }

    let logical = role.unresolve(PhysicalModifiers {
        super_or_cmd: modifiers.logo(),
        ctrl: modifiers.control(),
        alt_or_opt: modifiers.alt(),
        shift: modifiers.shift(),
    });
    let key_code = match resolve_key(key, *physical_key) {
        Ok(key_code) => key_code,
        Err(hint) => return CaptureKey::Invalid(hint),
    };
    match Chord::new(logical, key_code) {
        Ok(chord) => CaptureKey::Chord(chord),
        Err(ChordParseError::RequiresModifier(_)) => CaptureKey::Invalid(INVALID_REQUIRES_MODIFIER),
        Err(_) => CaptureKey::Invalid(INVALID_UNSUPPORTED_KEY),
    }
}

/// Bare modifier presses never start a chord. Either the logical named
/// modifier or its physical code identifies one.
fn is_bare_modifier(key: &Key, physical_key: Physical) -> bool {
    if matches!(
        key,
        Key::Named(
            Named::Alt
                | Named::AltGraph
                | Named::Control
                | Named::Shift
                | Named::Meta
                | Named::Hyper
                | Named::Super
                | Named::Symbol
                | Named::SymbolLock
        )
    ) {
        return true;
    }
    matches!(
        physical_key,
        Physical::Code(
            Code::ShiftLeft
                | Code::ShiftRight
                | Code::ControlLeft
                | Code::ControlRight
                | Code::AltLeft
                | Code::AltRight
                | Code::SuperLeft
                | Code::SuperRight
        )
    )
}

/// Resolve the pressed key to a `KeyCode`, or the inline refusal hint.
///
/// Positional physical codes (top-row digits, navigation, function keys)
/// win first so shifted symbols (`!`, `&`) and layout glyphs cannot leak
/// in; numpad codes refuse outright. Letters and base punctuation then
/// follow the unmodified logical key, with the physical letter/punctuation
/// position as the non-Latin / Shift-or-AltGr fallback.
fn resolve_key(key: &Key, physical_key: Physical) -> Result<KeyCode, &'static str> {
    if let Physical::Code(code) = physical_key {
        if is_numpad(code) {
            return Err(INVALID_NUMPAD);
        }
        if let Some(positional) = positional_key(code) {
            return Ok(positional);
        }
    }

    match key {
        Key::Character(text) => {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => Ok(letter_key(c)),
                (Some(c), None) if let Some(punctuation) = punctuation_key(c) => Ok(punctuation),
                (Some(c), None) if c.is_alphabetic() => {
                    // Non-Latin layout letter: keep the physical position.
                    physical_letter_or_punctuation(physical_key).ok_or(INVALID_UNSUPPORTED_KEY)
                }
                _ => physical_letter_or_punctuation(physical_key).ok_or(INVALID_UNSUPPORTED_KEY),
            }
        }
        Key::Named(named) => named_key(*named).ok_or(INVALID_UNSUPPORTED_KEY),
        Key::Unidentified => {
            physical_letter_or_punctuation(physical_key).ok_or(INVALID_UNSUPPORTED_KEY)
        }
    }
}

fn is_numpad(code: Code) -> bool {
    matches!(
        code,
        Code::Numpad0
            | Code::Numpad1
            | Code::Numpad2
            | Code::Numpad3
            | Code::Numpad4
            | Code::Numpad5
            | Code::Numpad6
            | Code::Numpad7
            | Code::Numpad8
            | Code::Numpad9
            | Code::NumpadAdd
            | Code::NumpadBackspace
            | Code::NumpadClear
            | Code::NumpadClearEntry
            | Code::NumpadComma
            | Code::NumpadDecimal
            | Code::NumpadDivide
            | Code::NumpadEnter
            | Code::NumpadEqual
            | Code::NumpadHash
            | Code::NumpadMemoryAdd
            | Code::NumpadMemoryClear
            | Code::NumpadMemoryRecall
            | Code::NumpadMemoryStore
            | Code::NumpadMemorySubtract
            | Code::NumpadMultiply
            | Code::NumpadParenLeft
            | Code::NumpadParenRight
            | Code::NumpadStar
            | Code::NumpadSubtract
    )
}

/// Layout-independent physical keys: digits are positions, never the
/// shifted symbol they produce.
fn positional_key(code: Code) -> Option<KeyCode> {
    Some(match code {
        Code::Digit1 => KeyCode::Digit1,
        Code::Digit2 => KeyCode::Digit2,
        Code::Digit3 => KeyCode::Digit3,
        Code::Digit4 => KeyCode::Digit4,
        Code::Digit5 => KeyCode::Digit5,
        Code::Digit6 => KeyCode::Digit6,
        Code::Digit7 => KeyCode::Digit7,
        Code::Digit8 => KeyCode::Digit8,
        Code::Digit9 => KeyCode::Digit9,
        Code::Digit0 => KeyCode::Digit0,
        Code::ArrowLeft => KeyCode::ArrowLeft,
        Code::ArrowDown => KeyCode::ArrowDown,
        Code::ArrowUp => KeyCode::ArrowUp,
        Code::ArrowRight => KeyCode::ArrowRight,
        Code::Home => KeyCode::Home,
        Code::End => KeyCode::End,
        Code::PageUp => KeyCode::PageUp,
        Code::PageDown => KeyCode::PageDown,
        Code::Tab => KeyCode::Tab,
        Code::Enter => KeyCode::Return,
        Code::Space => KeyCode::Space,
        Code::Escape => KeyCode::Escape,
        Code::Backspace => KeyCode::Backspace,
        Code::Delete => KeyCode::Delete,
        Code::Insert => KeyCode::Insert,
        Code::F1 => KeyCode::F1,
        Code::F2 => KeyCode::F2,
        Code::F3 => KeyCode::F3,
        Code::F4 => KeyCode::F4,
        Code::F5 => KeyCode::F5,
        Code::F6 => KeyCode::F6,
        Code::F7 => KeyCode::F7,
        Code::F8 => KeyCode::F8,
        Code::F9 => KeyCode::F9,
        Code::F10 => KeyCode::F10,
        Code::F11 => KeyCode::F11,
        Code::F12 => KeyCode::F12,
        Code::F13 => KeyCode::F13,
        Code::F14 => KeyCode::F14,
        Code::F15 => KeyCode::F15,
        Code::F16 => KeyCode::F16,
        Code::F17 => KeyCode::F17,
        Code::F18 => KeyCode::F18,
        Code::F19 => KeyCode::F19,
        Code::F20 => KeyCode::F20,
        Code::F21 => KeyCode::F21,
        Code::F22 => KeyCode::F22,
        Code::F23 => KeyCode::F23,
        Code::F24 => KeyCode::F24,
        _ => return None,
    })
}

/// Positional fallbacks for a logical named key whose physical code was
/// unidentified.
fn named_key(named: Named) -> Option<KeyCode> {
    Some(match named {
        Named::Enter => KeyCode::Return,
        Named::Tab => KeyCode::Tab,
        Named::Space => KeyCode::Space,
        Named::ArrowLeft => KeyCode::ArrowLeft,
        Named::ArrowDown => KeyCode::ArrowDown,
        Named::ArrowUp => KeyCode::ArrowUp,
        Named::ArrowRight => KeyCode::ArrowRight,
        Named::Home => KeyCode::Home,
        Named::End => KeyCode::End,
        Named::PageUp => KeyCode::PageUp,
        Named::PageDown => KeyCode::PageDown,
        Named::Backspace => KeyCode::Backspace,
        Named::Delete => KeyCode::Delete,
        Named::Insert => KeyCode::Insert,
        Named::Escape => KeyCode::Escape,
        Named::F1 => KeyCode::F1,
        Named::F2 => KeyCode::F2,
        Named::F3 => KeyCode::F3,
        Named::F4 => KeyCode::F4,
        Named::F5 => KeyCode::F5,
        Named::F6 => KeyCode::F6,
        Named::F7 => KeyCode::F7,
        Named::F8 => KeyCode::F8,
        Named::F9 => KeyCode::F9,
        Named::F10 => KeyCode::F10,
        Named::F11 => KeyCode::F11,
        Named::F12 => KeyCode::F12,
        Named::F13 => KeyCode::F13,
        Named::F14 => KeyCode::F14,
        Named::F15 => KeyCode::F15,
        Named::F16 => KeyCode::F16,
        Named::F17 => KeyCode::F17,
        Named::F18 => KeyCode::F18,
        Named::F19 => KeyCode::F19,
        Named::F20 => KeyCode::F20,
        Named::F21 => KeyCode::F21,
        Named::F22 => KeyCode::F22,
        Named::F23 => KeyCode::F23,
        Named::F24 => KeyCode::F24,
        _ => return None,
    })
}

fn letter_key(c: char) -> KeyCode {
    match c.to_ascii_lowercase() {
        'a' => KeyCode::KeyA,
        'b' => KeyCode::KeyB,
        'c' => KeyCode::KeyC,
        'd' => KeyCode::KeyD,
        'e' => KeyCode::KeyE,
        'f' => KeyCode::KeyF,
        'g' => KeyCode::KeyG,
        'h' => KeyCode::KeyH,
        'i' => KeyCode::KeyI,
        'j' => KeyCode::KeyJ,
        'k' => KeyCode::KeyK,
        'l' => KeyCode::KeyL,
        'm' => KeyCode::KeyM,
        'n' => KeyCode::KeyN,
        'o' => KeyCode::KeyO,
        'p' => KeyCode::KeyP,
        'q' => KeyCode::KeyQ,
        'r' => KeyCode::KeyR,
        's' => KeyCode::KeyS,
        't' => KeyCode::KeyT,
        'u' => KeyCode::KeyU,
        'v' => KeyCode::KeyV,
        'w' => KeyCode::KeyW,
        'x' => KeyCode::KeyX,
        'y' => KeyCode::KeyY,
        _ => KeyCode::KeyZ,
    }
}

/// The unshifted base punctuation characters and their key codes.
fn punctuation_key(c: char) -> Option<KeyCode> {
    Some(match c {
        '-' => KeyCode::Minus,
        '=' => KeyCode::Equal,
        '[' => KeyCode::BracketLeft,
        ']' => KeyCode::BracketRight,
        ';' => KeyCode::Semicolon,
        '\'' => KeyCode::Quote,
        '`' => KeyCode::Backquote,
        '\\' => KeyCode::Backslash,
        ',' => KeyCode::Comma,
        '.' => KeyCode::Period,
        '/' => KeyCode::Slash,
        _ => return None,
    })
}

/// Physical letter and base-punctuation positions, used when the logical
/// character cannot decide (non-Latin letters, layouts that need
/// Shift/AltGr for base punctuation, unidentified logical keys).
fn physical_letter_or_punctuation(physical_key: Physical) -> Option<KeyCode> {
    let Physical::Code(code) = physical_key else {
        return None;
    };
    Some(match code {
        Code::KeyA => KeyCode::KeyA,
        Code::KeyB => KeyCode::KeyB,
        Code::KeyC => KeyCode::KeyC,
        Code::KeyD => KeyCode::KeyD,
        Code::KeyE => KeyCode::KeyE,
        Code::KeyF => KeyCode::KeyF,
        Code::KeyG => KeyCode::KeyG,
        Code::KeyH => KeyCode::KeyH,
        Code::KeyI => KeyCode::KeyI,
        Code::KeyJ => KeyCode::KeyJ,
        Code::KeyK => KeyCode::KeyK,
        Code::KeyL => KeyCode::KeyL,
        Code::KeyM => KeyCode::KeyM,
        Code::KeyN => KeyCode::KeyN,
        Code::KeyO => KeyCode::KeyO,
        Code::KeyP => KeyCode::KeyP,
        Code::KeyQ => KeyCode::KeyQ,
        Code::KeyR => KeyCode::KeyR,
        Code::KeyS => KeyCode::KeyS,
        Code::KeyT => KeyCode::KeyT,
        Code::KeyU => KeyCode::KeyU,
        Code::KeyV => KeyCode::KeyV,
        Code::KeyW => KeyCode::KeyW,
        Code::KeyX => KeyCode::KeyX,
        Code::KeyY => KeyCode::KeyY,
        Code::KeyZ => KeyCode::KeyZ,
        Code::Minus => KeyCode::Minus,
        Code::Equal => KeyCode::Equal,
        Code::BracketLeft => KeyCode::BracketLeft,
        Code::BracketRight => KeyCode::BracketRight,
        Code::Semicolon => KeyCode::Semicolon,
        Code::Quote => KeyCode::Quote,
        Code::Backquote => KeyCode::Backquote,
        Code::Backslash => KeyCode::Backslash,
        Code::Comma => KeyCode::Comma,
        Code::Period => KeyCode::Period,
        Code::Slash => KeyCode::Slash,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::keyboard::key::{Code, Physical};
    use iced::keyboard::{Event, Key, Location, Modifiers, key::Named};
    use tiler_core::shortcuts::{Chord, KeyCode, ModifierMask, PrimaryModifierRole};

    fn pressed(key: Key, physical_key: Physical, modifiers: Modifiers) -> Event {
        Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key,
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        }
    }

    fn code(code: Code) -> Physical {
        Physical::Code(code)
    }

    fn chord(primary: bool, ctrl: bool, alt: bool, shift: bool, key: KeyCode) -> CaptureKey {
        CaptureKey::Chord(
            Chord::new(
                ModifierMask {
                    primary,
                    ctrl,
                    alt,
                    shift,
                },
                key,
            )
            .expect("test chord must satisfy the Chord invariant"),
        )
    }

    #[test]
    fn super_role_maps_logo_to_primary() {
        let event = pressed(
            Key::Character("h".into()),
            code(Code::KeyH),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&event, PrimaryModifierRole::Super),
            chord(true, false, false, false, KeyCode::KeyH)
        );
    }

    #[test]
    fn control_role_unresolves_ctrl_and_cmd() {
        // Physical Ctrl+Cmd under the Control role is Primary+Ctrl, never
        // Ctrl+Ctrl.
        let event = pressed(
            Key::Character("h".into()),
            code(Code::KeyH),
            Modifiers::CTRL | Modifiers::LOGO,
        );
        assert_eq!(
            map(&event, PrimaryModifierRole::Control),
            chord(true, true, false, false, KeyCode::KeyH)
        );

        // Physical Ctrl alone under Control is logical Primary, which also
        // satisfies the chord modifier invariant on its own.
        let event = pressed(
            Key::Character("1".into()),
            code(Code::Digit1),
            Modifiers::CTRL,
        );
        assert_eq!(
            map(&event, PrimaryModifierRole::Control),
            chord(true, false, false, false, KeyCode::Digit1)
        );
    }

    #[test]
    fn repeat_released_and_modifier_changes_are_ignored() {
        let mut event = pressed(
            Key::Character("h".into()),
            code(Code::KeyH),
            Modifiers::LOGO,
        );
        if let Event::KeyPressed { repeat, .. } = &mut event {
            *repeat = true;
        }
        assert_eq!(map(&event, PrimaryModifierRole::Super), CaptureKey::Ignore);

        let released = Event::KeyReleased {
            key: Key::Character("h".into()),
            modified_key: Key::Character("h".into()),
            physical_key: code(Code::KeyH),
            location: Location::Standard,
            modifiers: Modifiers::LOGO,
        };
        assert_eq!(
            map(&released, PrimaryModifierRole::Super),
            CaptureKey::Ignore
        );
        assert_eq!(
            map(
                &Event::ModifiersChanged(Modifiers::LOGO),
                PrimaryModifierRole::Super
            ),
            CaptureKey::Ignore
        );
    }

    #[test]
    fn bare_modifiers_are_ignored() {
        for (named, physical_code, modifiers) in [
            (Named::Shift, Code::ShiftLeft, Modifiers::SHIFT),
            (Named::Control, Code::ControlLeft, Modifiers::CTRL),
            (Named::Alt, Code::AltLeft, Modifiers::ALT),
            (Named::Super, Code::SuperLeft, Modifiers::LOGO),
        ] {
            let event = pressed(Key::Named(named), code(physical_code), modifiers);
            assert_eq!(
                map(&event, PrimaryModifierRole::Super),
                CaptureKey::Ignore,
                "bare {named:?} must be ignored"
            );
        }
    }

    #[test]
    fn bare_escape_cancels_but_modified_escape_records() {
        let bare = pressed(
            Key::Named(Named::Escape),
            code(Code::Escape),
            Modifiers::empty(),
        );
        assert_eq!(map(&bare, PrimaryModifierRole::Super), CaptureKey::Cancel);

        let modified = pressed(
            Key::Named(Named::Escape),
            code(Code::Escape),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&modified, PrimaryModifierRole::Super),
            chord(true, false, false, false, KeyCode::Escape)
        );

        // Shift+Escape is not bare: it is the Escape key with a shift-only
        // mask, so the Chord invariant refuses it.
        let shifted = pressed(
            Key::Named(Named::Escape),
            code(Code::Escape),
            Modifiers::SHIFT,
        );
        assert_eq!(
            map(&shifted, PrimaryModifierRole::Super),
            CaptureKey::Invalid(INVALID_REQUIRES_MODIFIER)
        );
    }

    #[test]
    fn top_row_digits_are_positional_before_logical_key() {
        // US Shift+1: the modified glyph must never leak into the chord.
        let us_shift = pressed(
            Key::Character("!".into()),
            code(Code::Digit1),
            Modifiers::LOGO | Modifiers::SHIFT,
        );
        assert_eq!(
            map(&us_shift, PrimaryModifierRole::Super),
            chord(true, false, false, true, KeyCode::Digit1)
        );

        // AZERTY unshifted Digit1 position produces '&'.
        let azerty = pressed(
            Key::Character("&".into()),
            code(Code::Digit1),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&azerty, PrimaryModifierRole::Super),
            chord(true, false, false, false, KeyCode::Digit1)
        );

        // QWERTZ Shift+Digit6 produces '&' on the Digit6 position.
        let qwertz = pressed(
            Key::Character("&".into()),
            code(Code::Digit6),
            Modifiers::LOGO | Modifiers::SHIFT,
        );
        assert_eq!(
            map(&qwertz, PrimaryModifierRole::Super),
            chord(true, false, false, true, KeyCode::Digit6)
        );
    }

    #[test]
    fn navigation_and_function_keys_are_positional() {
        let arrow = pressed(
            Key::Named(Named::ArrowLeft),
            code(Code::ArrowLeft),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&arrow, PrimaryModifierRole::Super),
            chord(true, false, false, false, KeyCode::ArrowLeft)
        );

        let enter = pressed(Key::Named(Named::Enter), code(Code::Enter), Modifiers::LOGO);
        assert_eq!(
            map(&enter, PrimaryModifierRole::Super),
            chord(true, false, false, false, KeyCode::Return)
        );

        // Function keys are the one class allowed to bind bare.
        let bare_f5 = pressed(Key::Named(Named::F5), code(Code::F5), Modifiers::empty());
        assert_eq!(
            map(&bare_f5, PrimaryModifierRole::Super),
            chord(false, false, false, false, KeyCode::F5)
        );

        let shifted_f5 = pressed(Key::Named(Named::F5), code(Code::F5), Modifiers::SHIFT);
        assert_eq!(
            map(&shifted_f5, PrimaryModifierRole::Super),
            chord(false, false, false, true, KeyCode::F5)
        );
    }

    #[test]
    fn numpad_keys_are_refused() {
        let digit = pressed(
            Key::Character("1".into()),
            code(Code::Numpad1),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&digit, PrimaryModifierRole::Super),
            CaptureKey::Invalid(INVALID_NUMPAD)
        );

        let operator = pressed(
            Key::Character("+".into()),
            code(Code::NumpadAdd),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&operator, PrimaryModifierRole::Super),
            CaptureKey::Invalid(INVALID_NUMPAD)
        );
    }

    #[test]
    fn letters_are_mnemonic_from_unmodified_key() {
        // Shift+H still yields the H letter; Shift is a recorded modifier.
        let shifted = pressed(
            Key::Character("H".into()),
            code(Code::KeyH),
            Modifiers::LOGO | Modifiers::SHIFT,
        );
        assert_eq!(
            map(&shifted, PrimaryModifierRole::Super),
            chord(true, false, false, true, KeyCode::KeyH)
        );

        // AZERTY produces A at the physical Q position.
        let azerty = pressed(
            Key::Character("a".into()),
            code(Code::KeyQ),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&azerty, PrimaryModifierRole::Super),
            chord(true, false, false, false, KeyCode::KeyA)
        );

        // A non-Latin logical letter falls back to the physical position.
        let cyrillic = pressed(
            Key::Character("\u{0441}".into()),
            code(Code::KeyC),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&cyrillic, PrimaryModifierRole::Super),
            chord(true, false, false, false, KeyCode::KeyC)
        );
    }

    #[test]
    fn base_punctuation_maps_with_physical_fallback() {
        let slash = pressed(
            Key::Character("/".into()),
            code(Code::Slash),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&slash, PrimaryModifierRole::Super),
            chord(true, false, false, false, KeyCode::Slash)
        );

        let semicolon = pressed(
            Key::Character(";".into()),
            code(Code::Semicolon),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&semicolon, PrimaryModifierRole::Super),
            chord(true, false, false, false, KeyCode::Semicolon)
        );

        // A layout where producing a base punctuation character needs
        // Shift/AltGr: the logical character is not in the base set, so the
        // physical punctuation position decides.
        let fallback = pressed(
            Key::Character("|".into()),
            code(Code::Backslash),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&fallback, PrimaryModifierRole::Super),
            chord(true, false, false, false, KeyCode::Backslash)
        );
    }

    #[test]
    fn non_function_keys_require_a_non_shift_modifier() {
        let bare_letter = pressed(
            Key::Character("h".into()),
            code(Code::KeyH),
            Modifiers::empty(),
        );
        assert_eq!(
            map(&bare_letter, PrimaryModifierRole::Super),
            CaptureKey::Invalid(INVALID_REQUIRES_MODIFIER)
        );

        let shift_letter = pressed(
            Key::Character("H".into()),
            code(Code::KeyH),
            Modifiers::SHIFT,
        );
        assert_eq!(
            map(&shift_letter, PrimaryModifierRole::Super),
            CaptureKey::Invalid(INVALID_REQUIRES_MODIFIER)
        );

        let bare_arrow = pressed(
            Key::Named(Named::ArrowLeft),
            code(Code::ArrowLeft),
            Modifiers::empty(),
        );
        assert_eq!(
            map(&bare_arrow, PrimaryModifierRole::Super),
            CaptureKey::Invalid(INVALID_REQUIRES_MODIFIER)
        );
    }

    #[test]
    fn unmapped_keys_are_invalid() {
        // A non-Latin letter with no physical letter fallback.
        let unidentified = pressed(
            Key::Character("\u{0441}".into()),
            Physical::Unidentified(iced::keyboard::key::NativeCode::Unidentified),
            Modifiers::LOGO,
        );
        assert_eq!(
            map(&unidentified, PrimaryModifierRole::Super),
            CaptureKey::Invalid(INVALID_UNSUPPORTED_KEY)
        );
    }
}
