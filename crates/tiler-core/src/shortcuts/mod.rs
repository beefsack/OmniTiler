//! Portable shortcut catalog, reference profiles, and conflict resolution.
//!
//! A chord stores logical modifiers, not host modifier names. Top-row digits
//! are positions (`Shift+1` means Shift plus the first top-row key on every
//! layout); letters and base punctuation are layout-mapped. When compiling a
//! native binding table, translate positions to native key codes and mnemonic
//! keys through the active layout. Don't use a shifted glyph as a digit key.
//!
//! Reach for the profile table for reference defaults, or the resolver for
//! effective bindings. Resolution is pure: it consumes capability and conflict
//! information, but never probes the host, registers keys, writes settings, or
//! claims that a native shortcut has been taken over.
//!
//! Before applying, check [`detect_duplicates`] alongside the host conflict
//! report. Core compares resolved modifiers and portable keys. An adapter
//! that translates two different portable keys to the same native key must
//! also refuse that collision when compiling its table.

mod actions;
mod chord;
mod profiles;
mod resolve;

pub use actions::{ActionCategory, ActionId, ActionMeta};
pub use chord::{
    Chord, ChordParseError, KeyClass, KeyCode, LogicalModifier, ModifierLabels, ModifierMask,
    PhysicalChord, PhysicalModifiers, PrimaryModifierRole, PrimaryModifierRoleParseError,
};
pub use profiles::{ShortcutProfile, profile_defaults};
pub use resolve::{
    ConflictMode, ConflictReport, ConflictSeverity, DuplicateConflict, HostConflict,
    HostConflictRemediation, KeepOsPolicy, ResolveError, ResolveRequest, ResolvedKeymap,
    ShortcutHostCapabilities, ShortcutOverrides, StaticConflictRule, detect_duplicates,
    resolve_keymap,
};
