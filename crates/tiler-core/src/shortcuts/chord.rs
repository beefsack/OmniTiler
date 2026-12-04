//! Portable key chords: logical modifiers, physical key codes, and their
//! canonical string grammar.
//!
//! Canonical storage is platform independent: modifiers are written in the
//! fixed order `Primary`, `Ctrl`, `Alt`, `Shift`, followed by one key token,
//! for example `Primary+Ctrl+Shift+H`. Host display names are derived only
//! when formatting for a UI, through [`PrimaryModifierRole`] and the
//! host-supplied [`ModifierLabels`]; the stored chord never contains a host
//! modifier name or a shifted US symbol such as `!`.
//!
//! Top-row digits are positional (`Shift+1` is Shift plus the first top-row
//! key on every layout). Letters are mnemonic and base punctuation is the
//! unshifted key, so both follow the active layout. Parsing is allocation-free
//! on success; formatting allocates only the returned string.

use std::fmt;
use std::str::FromStr;

/// One logical modifier slot. Host adapters map these onto physical modifiers
/// with [`PrimaryModifierRole`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogicalModifier {
    /// The host's principal command modifier slot; adapters map it through
    /// [`PrimaryModifierRole`].
    Primary,
    /// Secondary/auxiliary chord modifier (workspace/output arms). Resolves to
    /// physical Ctrl unless the selected role assigns the Ctrl slot to the
    /// host's principal command modifier.
    Ctrl,
    Alt,
    Shift,
}

impl LogicalModifier {
    /// All four modifiers in canonical storage and display order.
    pub const ALL: [Self; 4] = [Self::Primary, Self::Ctrl, Self::Alt, Self::Shift];

    /// Canonical storage token (`Primary`, `Ctrl`, `Alt`, `Shift`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "Primary",
            Self::Ctrl => "Ctrl",
            Self::Alt => "Alt",
            Self::Shift => "Shift",
        }
    }

    /// Parse a modifier token case-insensitively. Only the canonical logical
    /// names are accepted; host modifier names are not storage tokens.
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|modifier| token.eq_ignore_ascii_case(modifier.as_str()))
    }
}

/// Set of logical modifiers held with a key. `Default` is the empty set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModifierMask {
    pub primary: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl ModifierMask {
    /// Mask with no modifiers held.
    pub const EMPTY: Self = Self {
        primary: false,
        ctrl: false,
        alt: false,
        shift: false,
    };

    /// True when no modifier is held.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        !self.primary && !self.ctrl && !self.alt && !self.shift
    }

    /// True when `modifier` is held.
    #[must_use]
    pub const fn contains(self, modifier: LogicalModifier) -> bool {
        match modifier {
            LogicalModifier::Primary => self.primary,
            LogicalModifier::Ctrl => self.ctrl,
            LogicalModifier::Alt => self.alt,
            LogicalModifier::Shift => self.shift,
        }
    }

    /// Add `modifier`; idempotent.
    pub fn insert(&mut self, modifier: LogicalModifier) {
        match modifier {
            LogicalModifier::Primary => self.primary = true,
            LogicalModifier::Ctrl => self.ctrl = true,
            LogicalModifier::Alt => self.alt = true,
            LogicalModifier::Shift => self.shift = true,
        }
    }

    /// Remove `modifier`; idempotent.
    pub fn remove(&mut self, modifier: LogicalModifier) {
        match modifier {
            LogicalModifier::Primary => self.primary = false,
            LogicalModifier::Ctrl => self.ctrl = false,
            LogicalModifier::Alt => self.alt = false,
            LogicalModifier::Shift => self.shift = false,
        }
    }

    /// Held modifiers in canonical `Primary`, `Ctrl`, `Alt`, `Shift` order.
    pub fn present(self) -> impl Iterator<Item = LogicalModifier> {
        LogicalModifier::ALL
            .into_iter()
            .filter(move |modifier| self.contains(*modifier))
    }
}

/// Physical modifier state after resolving a [`ModifierMask`] through a
/// [`PrimaryModifierRole`]. The fields are the four physical modifier
/// categories; host-specific names are presentation.
///
/// Ordered so callers can use it as part of a physical duplicate key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PhysicalModifiers {
    pub super_or_cmd: bool,
    pub ctrl: bool,
    pub alt_or_opt: bool,
    pub shift: bool,
}

impl PhysicalModifiers {
    /// No physical modifier held.
    pub const NONE: Self = Self {
        super_or_cmd: false,
        ctrl: false,
        alt_or_opt: false,
        shift: false,
    };

    /// True when no physical modifier is held.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        !self.super_or_cmd && !self.ctrl && !self.alt_or_opt && !self.shift
    }
}

/// Mapping of the logical modifier slots onto the four physical modifier
/// categories for one host policy.
///
/// Each role is a permutation of the four logical modifiers onto the four
/// physical categories, so distinct logical chords never collapse onto one
/// physical chord and a recorded physical chord maps uniquely back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrimaryModifierRole {
    /// Primary and Ctrl occupy the command and Ctrl categories respectively.
    Super,
    /// Primary occupies physical Ctrl; logical Ctrl occupies the command
    /// category.
    Control,
    /// Same physical mapping as [`Self::Super`]; an explicit token for hosts
    /// that expose both mappings.
    Command,
    /// Primary occupies physical Alt; logical Alt occupies the command
    /// category.
    Option,
}

impl PrimaryModifierRole {
    /// All roles in canonical storage order.
    pub const ALL: [Self; 4] = [Self::Super, Self::Control, Self::Command, Self::Option];

    /// Canonical storage token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Super => "super",
            Self::Control => "control",
            Self::Command => "command",
            Self::Option => "option",
        }
    }

    /// Parse a canonical storage token case-insensitively.
    pub fn parse(token: &str) -> Result<Self, PrimaryModifierRoleParseError> {
        <Self as FromStr>::from_str(token)
    }

    /// Physical category carrying `logical` under this role.
    const fn physical_kind(self, logical: LogicalModifier) -> PhysicalModifierKind {
        use LogicalModifier::{Alt, Ctrl, Primary, Shift};
        match (self, logical) {
            (Self::Super | Self::Command, Primary) => PhysicalModifierKind::SuperOrCmd,
            (Self::Super | Self::Command, Ctrl) => PhysicalModifierKind::Ctrl,
            (Self::Super | Self::Command, Alt) => PhysicalModifierKind::AltOrOpt,
            (Self::Super | Self::Command, Shift) => PhysicalModifierKind::Shift,
            (Self::Control, Primary) => PhysicalModifierKind::Ctrl,
            (Self::Control, Ctrl) => PhysicalModifierKind::SuperOrCmd,
            (Self::Control, Alt) => PhysicalModifierKind::AltOrOpt,
            (Self::Control, Shift) => PhysicalModifierKind::Shift,
            (Self::Option, Primary) => PhysicalModifierKind::AltOrOpt,
            (Self::Option, Ctrl) => PhysicalModifierKind::Ctrl,
            (Self::Option, Alt) => PhysicalModifierKind::SuperOrCmd,
            (Self::Option, Shift) => PhysicalModifierKind::Shift,
        }
    }

    /// Map logical modifiers onto the physical modifier categories.
    #[must_use]
    pub fn resolve(self, modifiers: ModifierMask) -> PhysicalModifiers {
        let mut physical = PhysicalModifiers::NONE;
        for logical in LogicalModifier::ALL {
            if modifiers.contains(logical) {
                physical.set(self.physical_kind(logical));
            }
        }
        physical
    }

    /// Map physical modifier state back to the unique logical mask.
    #[must_use]
    pub fn unresolve(self, physical: PhysicalModifiers) -> ModifierMask {
        let mut modifiers = ModifierMask::EMPTY;
        for logical in LogicalModifier::ALL {
            if physical.get(self.physical_kind(logical)) {
                modifiers.insert(logical);
            }
        }
        modifiers
    }
}

impl FromStr for PrimaryModifierRole {
    type Err = PrimaryModifierRoleParseError;

    fn from_str(token: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|role| token.eq_ignore_ascii_case(role.as_str()))
            .ok_or_else(|| PrimaryModifierRoleParseError(token.to_owned()))
    }
}

/// Failure parsing a canonical [`PrimaryModifierRole`] token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimaryModifierRoleParseError(String);

impl PrimaryModifierRoleParseError {
    /// The rejected token.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PrimaryModifierRoleParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown primary modifier role '{}'; expected super, control, command, or option",
            self.0
        )
    }
}

impl std::error::Error for PrimaryModifierRoleParseError {}

/// Physical modifier category used internally for the permutation and host
/// presentation. The public representation stays [`PhysicalModifiers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhysicalModifierKind {
    SuperOrCmd,
    Ctrl,
    AltOrOpt,
    Shift,
}

impl PhysicalModifiers {
    const fn set(&mut self, kind: PhysicalModifierKind) {
        match kind {
            PhysicalModifierKind::SuperOrCmd => self.super_or_cmd = true,
            PhysicalModifierKind::Ctrl => self.ctrl = true,
            PhysicalModifierKind::AltOrOpt => self.alt_or_opt = true,
            PhysicalModifierKind::Shift => self.shift = true,
        }
    }

    const fn get(self, kind: PhysicalModifierKind) -> bool {
        match kind {
            PhysicalModifierKind::SuperOrCmd => self.super_or_cmd,
            PhysicalModifierKind::Ctrl => self.ctrl,
            PhysicalModifierKind::AltOrOpt => self.alt_or_opt,
            PhysicalModifierKind::Shift => self.shift,
        }
    }
}

/// Host-supplied display names for the four physical modifier categories.
///
/// The host adapter owns these strings; `tiler-core` only maps a logical
/// chord through [`PrimaryModifierRole`] and picks the matching label. A
/// stored chord never contains these names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModifierLabels {
    /// Host UI name for the command modifier category.
    pub super_or_cmd: &'static str,
    pub ctrl: &'static str,
    /// Host UI name for the Alt category.
    pub alt_or_opt: &'static str,
    pub shift: &'static str,
}

impl ModifierLabels {
    const fn for_kind(self, kind: PhysicalModifierKind) -> &'static str {
        match kind {
            PhysicalModifierKind::SuperOrCmd => self.super_or_cmd,
            PhysicalModifierKind::Ctrl => self.ctrl,
            PhysicalModifierKind::AltOrOpt => self.alt_or_opt,
            PhysicalModifierKind::Shift => self.shift,
        }
    }
}

macro_rules! key_catalog {
    ($(
        $variant:ident => $token:literal, $class:ident, $function:literal;
    )+) => {
        /// A positional or layout-mapped key.
        ///
        /// Positional keys always mean the physical key, independent of layout
        /// and Shift level. Mnemonic letters and base punctuation follow the
        /// active keyboard layout. Shifted US symbols (`!`, `@`, ...) are not
        /// key tokens.
        ///
        /// [`Self::ALL`], [`Self::as_str`], and [`KeyClass::of`] are generated
        /// from one table; keep new keys in table order.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum KeyCode {
            $($variant,)+
        }

        impl KeyCode {
            /// Every key code in canonical enum order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            // Metadata arrays are indexed by the enum's declaration-order
            // discriminant. All four lists are generated from this one table,
            // so their order cannot drift from the variants.
            //
            /// Canonical key tokens in declaration order.
            const TOKENS: &'static [&'static str] = &[$($token,)+];

            /// Key classes in declaration order.
            const CLASSES: &'static [KeyClass] = &[$(KeyClass::$class,)+];

            /// Function-key flags in declaration order. True only for `F1..F24`.
            const FUNCTION_KEYS: &'static [bool] = &[$($function,)+];
        }
    };
}

key_catalog! {
    // Positional: Top-row digits (ANSI AE01..AE10; never shifted US symbols).
    Digit1 => "1", Positional, false;
    Digit2 => "2", Positional, false;
    Digit3 => "3", Positional, false;
    Digit4 => "4", Positional, false;
    Digit5 => "5", Positional, false;
    Digit6 => "6", Positional, false;
    Digit7 => "7", Positional, false;
    Digit8 => "8", Positional, false;
    Digit9 => "9", Positional, false;
    Digit0 => "0", Positional, false;

    // Positional: Navigation & control.
    ArrowLeft => "Left", Positional, false;
    ArrowDown => "Down", Positional, false;
    ArrowUp => "Up", Positional, false;
    ArrowRight => "Right", Positional, false;
    Home => "Home", Positional, false;
    End => "End", Positional, false;
    PageUp => "PageUp", Positional, false;
    PageDown => "PageDown", Positional, false;
    Tab => "Tab", Positional, false;
    Return => "Return", Positional, false;
    Space => "Space", Positional, false;
    Escape => "Escape", Positional, false;
    Backspace => "Backspace", Positional, false;
    Delete => "Delete", Positional, false;
    Insert => "Insert", Positional, false;

    // Positional: Function keys (the only 0.1 keys that may bind bare).
    F1 => "F1", Positional, true;
    F2 => "F2", Positional, true;
    F3 => "F3", Positional, true;
    F4 => "F4", Positional, true;
    F5 => "F5", Positional, true;
    F6 => "F6", Positional, true;
    F7 => "F7", Positional, true;
    F8 => "F8", Positional, true;
    F9 => "F9", Positional, true;
    F10 => "F10", Positional, true;
    F11 => "F11", Positional, true;
    F12 => "F12", Positional, true;
    F13 => "F13", Positional, true;
    F14 => "F14", Positional, true;
    F15 => "F15", Positional, true;
    F16 => "F16", Positional, true;
    F17 => "F17", Positional, true;
    F18 => "F18", Positional, true;
    F19 => "F19", Positional, true;
    F20 => "F20", Positional, true;
    F21 => "F21", Positional, true;
    F22 => "F22", Positional, true;
    F23 => "F23", Positional, true;
    F24 => "F24", Positional, true;

    // Mnemonic: Letters (layout-mapped).
    KeyA => "A", Mnemonic, false;
    KeyB => "B", Mnemonic, false;
    KeyC => "C", Mnemonic, false;
    KeyD => "D", Mnemonic, false;
    KeyE => "E", Mnemonic, false;
    KeyF => "F", Mnemonic, false;
    KeyG => "G", Mnemonic, false;
    KeyH => "H", Mnemonic, false;
    KeyI => "I", Mnemonic, false;
    KeyJ => "J", Mnemonic, false;
    KeyK => "K", Mnemonic, false;
    KeyL => "L", Mnemonic, false;
    KeyM => "M", Mnemonic, false;
    KeyN => "N", Mnemonic, false;
    KeyO => "O", Mnemonic, false;
    KeyP => "P", Mnemonic, false;
    KeyQ => "Q", Mnemonic, false;
    KeyR => "R", Mnemonic, false;
    KeyS => "S", Mnemonic, false;
    KeyT => "T", Mnemonic, false;
    KeyU => "U", Mnemonic, false;
    KeyV => "V", Mnemonic, false;
    KeyW => "W", Mnemonic, false;
    KeyX => "X", Mnemonic, false;
    KeyY => "Y", Mnemonic, false;
    KeyZ => "Z", Mnemonic, false;

    // Punctuation: Unshifted base keys (for custom user rebinds).
    Minus => "Minus", Punctuation, false;
    Equal => "Equal", Punctuation, false;
    BracketLeft => "BracketLeft", Punctuation, false;
    BracketRight => "BracketRight", Punctuation, false;
    Semicolon => "Semicolon", Punctuation, false;
    Quote => "Quote", Punctuation, false;
    Backquote => "Backquote", Punctuation, false;
    Backslash => "Backslash", Punctuation, false;
    Comma => "Comma", Punctuation, false;
    Period => "Period", Punctuation, false;
    Slash => "Slash", Punctuation, false;
}

impl KeyCode {
    /// Canonical key token used in storage and UI.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        Self::TOKENS[self as usize]
    }

    /// Parse a canonical key token case-insensitively. `Enter` is accepted for
    /// `Return` and `Esc` for `Escape`; shifted symbols are never accepted.
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("Enter") {
            return Some(Self::Return);
        }
        if token.eq_ignore_ascii_case("Esc") {
            return Some(Self::Escape);
        }
        Self::ALL
            .iter()
            .copied()
            .find(|key| token.eq_ignore_ascii_case(key.as_str()))
    }

    /// Behavioral class controlling layout and Shift interpretation.
    #[must_use]
    pub const fn class(self) -> KeyClass {
        KeyClass::of(self)
    }

    /// True for `F1..F24`, the only 0.1 keys that may form a bare chord.
    #[must_use]
    pub const fn is_function_key(self) -> bool {
        Self::FUNCTION_KEYS[self as usize]
    }
}

/// How a key is interpreted across keyboard layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyClass {
    /// Physical key position independent of layout and Shift level.
    Positional,
    /// Layout-mapped letter glyph (A-Z).
    Mnemonic,
    /// Layout-mapped base (unshifted) punctuation key.
    Punctuation,
}

impl KeyClass {
    /// Classify a key.
    #[must_use]
    pub const fn of(key: KeyCode) -> Self {
        KeyCode::CLASSES[key as usize]
    }
}

/// The ten US shifted top-row digit symbols that must never become key
/// tokens. Detection is layout-agnostic: advice names a physical digit token,
/// never a layout-specific symbol-to-digit mapping.
const SHIFTED_DIGIT_SYMBOLS: [char; 10] = ['!', '@', '#', '$', '%', '^', '&', '*', '(', ')'];

fn shifted_digit_symbol(token: &str) -> Option<char> {
    let mut chars = token.chars();
    let symbol = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    SHIFTED_DIGIT_SYMBOLS
        .iter()
        .copied()
        .find(|candidate| *candidate == symbol)
}

/// One physical chord: physical modifier state plus one key.
///
/// Host policy supplies static rules and reserved fallback targets in this
/// form, so matching is independent of the logical-to-physical role mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PhysicalChord {
    pub modifiers: PhysicalModifiers,
    pub key: KeyCode,
}

/// One logical chord: modifiers plus exactly one key. `Shift+1` is the first
/// top-row key with Shift, not the `!` symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Chord {
    pub modifiers: ModifierMask,
    pub key: KeyCode,
}

impl Chord {
    /// Parse canonical chord text case-insensitively. Modifiers may appear in
    /// any order but must precede the key; repeats, a second key, unknown
    /// tokens, and shifted US symbols are rejected. Non-function keys require
    /// `Primary`, `Ctrl`, or `Alt`, so a bare letter or `Shift+letter` cannot
    /// swallow ordinary typing.
    pub fn parse(text: &str) -> Result<Self, ChordParseError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ChordParseError::Empty);
        }
        let mut modifiers = ModifierMask::EMPTY;
        let mut key = None;
        for raw in text.split('+') {
            let token = raw.trim();
            if token.is_empty() {
                return Err(ChordParseError::EmptyToken);
            }
            if let Some(modifier) = LogicalModifier::from_token(token) {
                if key.is_some() {
                    return Err(ChordParseError::ModifierAfterKey(modifier));
                }
                if modifiers.contains(modifier) {
                    return Err(ChordParseError::DuplicateModifier(modifier));
                }
                modifiers.insert(modifier);
                continue;
            }
            match KeyCode::from_token(token) {
                Some(candidate) => {
                    if key.replace(candidate).is_some() {
                        return Err(ChordParseError::DuplicateKey);
                    }
                }
                None => {
                    if let Some(symbol) = shifted_digit_symbol(token) {
                        return Err(ChordParseError::ShiftedSymbol(symbol));
                    }
                    return Err(ChordParseError::UnknownToken(token.to_owned()));
                }
            }
        }
        let key = key.ok_or(ChordParseError::MissingKey)?;
        Self::new(modifiers, key)
    }

    /// Build a chord from programmatic parts, enforcing the same invariant as
    /// parsing.
    ///
    /// Function keys may be bare; every other key requires `Primary`, `Ctrl`,
    /// or `Alt`, so a bare letter or `Shift+letter` cannot swallow ordinary
    /// typing.
    pub fn new(modifiers: ModifierMask, key: KeyCode) -> Result<Self, ChordParseError> {
        let chord = Self { modifiers, key };
        chord.validate()?;
        Ok(chord)
    }

    /// Validate the non-function modifier invariant for an already-built
    /// chord.
    pub fn validate(self) -> Result<(), ChordParseError> {
        if !self.key.is_function_key()
            && !(self.modifiers.primary || self.modifiers.ctrl || self.modifiers.alt)
        {
            return Err(ChordParseError::RequiresModifier(self.key));
        }
        Ok(())
    }

    /// Canonical platform-independent storage text.
    #[must_use]
    pub fn format_canonical(self) -> String {
        self.to_string()
    }

    /// UI text with host-supplied physical modifier names, resolving the
    /// logical `Primary`/`Ctrl` slots through `role`. Modifier order stays
    /// canonical logical order (`Primary`, `Ctrl`, `Alt`, `Shift`).
    #[must_use]
    pub fn format_with_labels(self, labels: ModifierLabels, role: PrimaryModifierRole) -> String {
        let mut text = String::new();
        for logical in self.modifiers.present() {
            if !text.is_empty() {
                text.push('+');
            }
            text.push_str(labels.for_kind(role.physical_kind(logical)));
        }
        if !text.is_empty() {
            text.push('+');
        }
        text.push_str(self.key.as_str());
        text
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut wrote_modifier = false;
        for modifier in self.modifiers.present() {
            if wrote_modifier {
                f.write_str("+")?;
            }
            f.write_str(modifier.as_str())?;
            wrote_modifier = true;
        }
        if wrote_modifier {
            f.write_str("+")?;
        }
        f.write_str(self.key.as_str())
    }
}

impl FromStr for Chord {
    type Err = ChordParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

/// Failure parsing canonical chord text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChordParseError {
    /// The input is empty or whitespace only.
    Empty,
    /// A `+` separates an empty token.
    EmptyToken,
    /// A modifier occurs more than once.
    DuplicateModifier(LogicalModifier),
    /// A modifier appears after the key token.
    ModifierAfterKey(LogicalModifier),
    /// More than one key token is present.
    DuplicateKey,
    /// No key token is present.
    MissingKey,
    /// A token is neither a modifier nor a key.
    UnknownToken(String),
    /// A shifted US top-row digit symbol was used instead of a digit token.
    ShiftedSymbol(char),
    /// A non-function key lacks `Primary`, `Ctrl`, or `Alt`.
    RequiresModifier(KeyCode),
}

impl fmt::Display for ChordParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("empty chord"),
            Self::EmptyToken => {
                f.write_str("empty token in chord; check the placement of '+' separators")
            }
            Self::DuplicateModifier(modifier) => {
                write!(f, "modifier '{}' is repeated", modifier.as_str())
            }
            Self::ModifierAfterKey(modifier) => write!(
                f,
                "modifier '{}' must appear before the key",
                modifier.as_str()
            ),
            Self::DuplicateKey => f.write_str("chord contains more than one key"),
            Self::MissingKey => f.write_str("chord has no key"),
            Self::UnknownToken(token) => write!(
                f,
                "unknown chord token '{token}'; expected a modifier or key name"
            ),
            Self::ShiftedSymbol(symbol) => write!(
                f,
                "shifted symbol '{symbol}' is not a key token; use a physical digit token with Shift, e.g. Shift+1"
            ),
            Self::RequiresModifier(key) => write!(
                f,
                "key '{}' requires Primary, Ctrl, or Alt; Shift alone would swallow ordinary typing",
                key.as_str()
            ),
        }
    }
}

impl std::error::Error for ChordParseError {}

#[cfg(test)]
#[path = "chord_tests.rs"]
mod chord_tests;
