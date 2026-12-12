#![forbid(unsafe_code)]

//! Product input policy for the macOS basic dogfood preview.
//!
//! The tap is the sole product interception route over the
//! shared basic tiling catalogue ([`crate::native_input::tile_catalogue`]:
//! 36 chords: focus 8, move 8, float 1, grow 8, shrink 8,
//! orientation 1, maximize 1, workspace-toggle 1; Ctrl-role modifier
//! defaulting to Ctrl).
//!
//! Presets mirror the Windows `Preset::Authentic` / `Preset::Compatible`
//! contract ([`apply semantics`]: Authentic keeps every supported chord,
//! Compatible disables known OS-conflicting chords, neither invents
//! replacements):
//! - Authentic consumes the exact supported chords while running (tap `Drop`
//!   suppression, no startup holder changes or `com.apple.symbolichotkeys`
//!   plist writes; Desktop-N holder changes require explicit Apply).
//! - Compatible leaves known conflicting chords to macOS by not arming them
//!   (they pass through natively): under the Ctrl Meta that is the 4
//!   unshifted no-Alt arrow chords (Mission Control Ctrl+arrows are the
//!   repo-established expected conflict) plus the 10 unshifted no-Alt digit
//!   chords (the native Switch to Desktop N default Ctrl+digit holders,
//!   established in-repo by [`crate::desktop_shortcuts`]); `Ctrl+Alt+arrows`
//!   resize chords, `Ctrl+Shift+arrows` move chords, and `Ctrl+Shift+digits`
//!   numbered-send chords are distinct effective chords with no established
//!   holder, so Compatible keeps them; digits exist only in the workspace
//!   catalogue ([`crate::workspace_input`]), never the basic set. Other
//!   Metas have no repo-established conflicts, so Compatible keeps the
//!   full set there rather than inventing holders. A `None` conflict answer
//!   means "no established holder", never "proven conflict-free".
//!
//! Disable recovery is a stateless table over the two native disable kinds
//! plus the owner-side enabled readback (each observed disable re-enables
//! the same tap when it verifies with an enabled readback, an unverified
//! re-enable installs a fresh tap, and only a hard creation denial refuses
//! — a notification name alone never proves consent revocation, and the
//! surveyed skhd tap-disabled restart re-enables both kinds). Native owners
//! consult [`disable_action`] / [`unverified_reenable_action`] /
//! [`unnotified_disable_action`] exhaustively; counters ride
//! [`crate::ffi::TapSourceReport`].
//!
//! Input admission (session, foreground scope/identity and typed topology)
//! and the no-raw-key rule (counters and static tokens only, never key
//! codes/flags/titles) live in [`crate::native_input`]; this module selects
//! which catalogue chords arm and resolves their legacy ANSI codes against
//! the active keyboard layout.

use serde::{Deserialize, Serialize};
#[cfg(any(target_os = "macos", test))]
use tiler_core::shortcuts::{KeyClass, KeyCode};

use crate::config::ProbeModifier;
use crate::runtime_types::TileBinding;

/// Mac virtual keycodes for the basic catalogue (`CGKeyCode` space, US
/// layout positions for letters). Single home; [`crate::native_input`]
/// re-exports these for the catalogue and matcher tables.
pub const KEY_H: u32 = 0x04;
pub const KEY_J: u32 = 0x26;
pub const KEY_K: u32 = 0x28;
pub const KEY_L: u32 = 0x25;
pub const KEY_G: u32 = 0x05;
pub const KEY_O: u32 = 0x1F;
pub const KEY_M: u32 = 0x2E;
pub const KEY_Y: u32 = 0x10;
pub const KEY_LEFT: u32 = 0x7B;
pub const KEY_RIGHT: u32 = 0x7C;
pub const KEY_DOWN: u32 = 0x7D;
pub const KEY_UP: u32 = 0x7E;

/// The exact basic key set: HJKL letters, four arrows, G, O, M, and Y. No
/// digits: the basic catalogue can never swallow native Ctrl+digits on its
/// own — numbered chords live only in the workspace catalogue
/// ([`crate::workspace_input`]), where Compatible drops the conflicting
/// unshifted Ctrl+digit selects via [`conflict_reason_for`].
const BASIC_KEYCODES: [u32; 12] = [
    KEY_H, KEY_J, KEY_K, KEY_L, KEY_G, KEY_O, KEY_M, KEY_Y, KEY_LEFT, KEY_RIGHT, KEY_DOWN, KEY_UP,
];

/// Arrow keycodes: the Mission Control Ctrl+arrow conflict surface.
const ARROW_KEYCODES: [u32; 4] = [KEY_LEFT, KEY_RIGHT, KEY_DOWN, KEY_UP];
/// Active mnemonics, each paired once with its legacy ANSI code.
#[cfg(any(target_os = "macos", test))]
const ACTIVE_MNEMONICS: [(KeyCode, u32); 8] = [
    (KeyCode::KeyH, KEY_H),
    (KeyCode::KeyJ, KEY_J),
    (KeyCode::KeyK, KEY_K),
    (KeyCode::KeyL, KEY_L),
    (KeyCode::KeyG, KEY_G),
    (KeyCode::KeyO, KEY_O),
    (KeyCode::KeyM, KEY_M),
    (KeyCode::KeyY, KEY_Y),
];

/// Positional physical codes (workspace digits, arrows) never move.
#[cfg(any(target_os = "macos", test))]
#[must_use]
fn is_positional_physical_code(key_code: u32) -> bool {
    ARROW_KEYCODES.contains(&key_code) || crate::desktop_shortcuts::is_digit_keycode(key_code)
}

/// Resolution of the eight active mnemonics against an active layout's
/// base glyphs (native table indexed by mac virtual keycode; each pair is
/// the ASCII-alphanumeric base/Shift glyph). Actual glyphs are assigned
/// for every letter first — lowest usable position on duplicates, never a
/// positional digit/arrow code — then a missing letter falls back to its
/// US ANSI position only if no actual assignment occupies it; otherwise
/// it is unresolved. Absent data therefore leaves plain ANSI valid.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyboardLayout {
    /// Per [`ACTIVE_MNEMONICS`] entry; `None` when unresolved.
    mnemonic_codes: [Option<u32>; 8],
}

#[cfg(any(target_os = "macos", test))]
impl KeyboardLayout {
    /// Resolve from native translations; only base glyphs are consulted,
    /// so resolution is independent of any chord's Shift/Alt arm.
    #[must_use]
    pub(crate) fn new(translations: Option<[(Option<u8>, Option<u8>); 128]>) -> Self {
        let mut mnemonic_codes: [Option<u32>; 8] = [None; 8];
        if let Some(table) = translations {
            for (index, &(key, _legacy)) in ACTIVE_MNEMONICS.iter().enumerate() {
                let letter = key.as_str().as_bytes()[0];
                for (physical, &(base, _shifted)) in table.iter().enumerate() {
                    let Some(base) = base else { continue };
                    let key_code = physical as u32;
                    if base.eq_ignore_ascii_case(&letter) && !is_positional_physical_code(key_code)
                    {
                        mnemonic_codes[index] = Some(key_code);
                        break;
                    }
                }
            }
        }
        for (index, &(_key, legacy)) in ACTIVE_MNEMONICS.iter().enumerate() {
            if mnemonic_codes[index].is_none()
                && !is_positional_physical_code(legacy)
                && !mnemonic_codes.contains(&Some(legacy))
            {
                mnemonic_codes[index] = Some(legacy);
            }
        }
        Self { mnemonic_codes }
    }

    /// Map a catalogue legacy ANSI code through the typed resolver when
    /// it is an active mnemonic; digits, arrows, and unrecognized legacy
    /// codes are preserved unchanged.
    #[must_use]
    pub(crate) fn translate(&self, legacy_ansi_code: u32) -> Option<u32> {
        match ACTIVE_MNEMONICS
            .iter()
            .find_map(|&(key, legacy)| (legacy == legacy_ansi_code).then_some(key))
        {
            Some(key) => self.translate_key(key),
            None => Some(legacy_ansi_code),
        }
    }

    /// Typed resolution by [`KeyCode::class`]: positional keys keep their
    /// physical code, active mnemonics use the resolved table, all other
    /// keys resolve to `None`.
    #[must_use]
    pub(crate) fn translate_key(&self, key: KeyCode) -> Option<u32> {
        match key.class() {
            KeyClass::Positional => Self::positional_code(key),
            KeyClass::Mnemonic => ACTIVE_MNEMONICS
                .iter()
                .position(|&(candidate, _legacy)| candidate == key)
                .and_then(|index| self.mnemonic_codes[index]),
            KeyClass::Punctuation => None,
        }
    }

    fn positional_code(key: KeyCode) -> Option<u32> {
        match key {
            KeyCode::Digit1 => crate::desktop_shortcuts::desktop_digit_keycode(1),
            KeyCode::Digit2 => crate::desktop_shortcuts::desktop_digit_keycode(2),
            KeyCode::Digit3 => crate::desktop_shortcuts::desktop_digit_keycode(3),
            KeyCode::Digit4 => crate::desktop_shortcuts::desktop_digit_keycode(4),
            KeyCode::Digit5 => crate::desktop_shortcuts::desktop_digit_keycode(5),
            KeyCode::Digit6 => crate::desktop_shortcuts::desktop_digit_keycode(6),
            KeyCode::Digit7 => crate::desktop_shortcuts::desktop_digit_keycode(7),
            KeyCode::Digit8 => crate::desktop_shortcuts::desktop_digit_keycode(8),
            KeyCode::Digit9 => crate::desktop_shortcuts::desktop_digit_keycode(9),
            KeyCode::Digit0 => crate::desktop_shortcuts::desktop_digit_keycode(10),
            KeyCode::ArrowLeft => Some(KEY_LEFT),
            KeyCode::ArrowRight => Some(KEY_RIGHT),
            KeyCode::ArrowDown => Some(KEY_DOWN),
            KeyCode::ArrowUp => Some(KEY_UP),
            _ => None,
        }
    }
}

/// Which interception preset the product tile arms. Defaults to Authentic
/// (the selected product behavior: own conflicting window-management
/// shortcuts while running, with no persistent native writes).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputPreset {
    /// Consume every supported exact chord while running.
    #[default]
    Authentic,
    /// Leave known conflicting chords to macOS (unarmed, passing through).
    Compatible,
}

impl InputPreset {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "authentic" => Ok(Self::Authentic),
            "compatible" => Ok(Self::Compatible),
            other => Err(format!(
                "unknown --preset '{other}' (expected authentic|compatible)"
            )),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Authentic => "authentic",
            Self::Compatible => "compatible",
        }
    }
}

/// Known native conflict for one EFFECTIVE chord, if any. Computed on the
/// full effective chord (post `--ctrl` substitution plus the binding's Shift,
/// Alt, and auxiliary arms), never a hardcoded Ctrl or a blanket keycode
/// assumption:
/// only unshifted arrow chords conflict when the effective modifier is Ctrl
/// WITHOUT the Alt arm (Mission Control Ctrl+arrows, the repo-established
/// expected conflict — `Ctrl+Alt+arrows` resize chords and `Ctrl+Shift+arrows`
/// move chords are distinct effective chords with no established holder, so
/// Compatible keeps them), plus unshifted no-Alt digit chords under Ctrl
/// (the native Switch to Desktop N default Ctrl+digit holders, established
/// in-repo by [`crate::desktop_shortcuts`] — the shifted numbered-send arm
/// is a distinct effective chord with no established holder, kept like the
/// shifted move arm). Letters, G, and O have no established native
/// holder under any Meta, and non-Ctrl Metas have no established arrow or
/// digit conflict either — those return `None` ("no established holder",
/// never a proven-conflict-free claim) rather than inventing a holder.
/// Auxiliary (`aux`) workspace chords never reach this table: they carry no
/// established holder under any Meta (see [`workspace_conflict_reason`]).
#[must_use]
pub fn conflict_reason_for(
    key_code: u32,
    shift: bool,
    alt: bool,
    modifier: ProbeModifier,
) -> Option<&'static str> {
    if modifier == ProbeModifier::Ctrl && !shift && !alt && ARROW_KEYCODES.contains(&key_code) {
        Some("Mission Control Ctrl+arrow; left to macOS under Compatible")
    } else if modifier == ProbeModifier::Ctrl
        && !shift
        && !alt
        && crate::desktop_shortcuts::is_digit_keycode(key_code)
    {
        Some("native Switch to Desktop N default Ctrl+digit holder; left to macOS under Compatible")
    } else {
        None
    }
}

/// Known native conflict for one workspace EFFECTIVE chord, if any: the
/// auxiliary arm plus the basic table. Auxiliary chords (relative select /
/// send, previous toggle, output send: Meta plus the [`aux_flag_for`] bit)
/// carry no repo-established holder under any Meta — the known-taken
/// Ctrl+Cmd keys (F/Q/Space/D) sit outside the workspace set by
/// construction (pinned by the catalogue tests), and no other auxiliary
/// chord holder is established in the local sources — so they return `None`
/// ("no established holder", never a proven-conflict-free claim) rather
/// than inventing one. Non-auxiliary workspace chords (numbered digits)
/// fall through to [`conflict_reason_for`].
#[must_use]
pub fn workspace_conflict_reason(
    key_code: u32,
    shift: bool,
    alt: bool,
    aux: bool,
    modifier: ProbeModifier,
) -> Option<&'static str> {
    if aux {
        None
    } else {
        conflict_reason_for(key_code, shift, alt, modifier)
    }
}

/// Auxiliary workspace modifier bit for one Ctrl-role modifier
/// (`CGEventFlags` space): the Command bit under the Ctrl role, else the
/// Control bit. The auxiliary arm keeps relative/previous/output workspace
/// chords disjoint from every basic chord under every Meta (the basic set
/// never carries both bits at once), and matches the fixture extra-bit
/// contract ([`crate::input_session::extra_flag_for`], which delegates
/// here). Shift is never the auxiliary bit: under the default Ctrl role it
/// would alias the move arm.
#[must_use]
pub fn aux_flag_for(modifier: ProbeModifier) -> u64 {
    const CONTROL: u64 = 0x0004_0000;
    const COMMAND: u64 = 0x0010_0000;
    let (want, _) = crate::input::cg_flag_bits(modifier);
    if want == CONTROL { COMMAND } else { CONTROL }
}

/// The armed chord set for one product run: Authentic keeps the whole
/// supported catalogue; Compatible drops chords with a known native conflict
/// (unarmed chords pass through to macOS natively — disabling, never
/// rebinding, inventing no replacements). Returns the bindings in catalogue
/// order; callers validate the result through
/// [`crate::runtime_types::RuntimeConfig::validate`] as usual.
#[must_use]
pub fn effective_bindings(
    preset: InputPreset,
    modifier: ProbeModifier,
    catalogue: &[TileBinding],
) -> Vec<TileBinding> {
    match preset {
        InputPreset::Authentic => catalogue.to_vec(),
        InputPreset::Compatible => catalogue
            .iter()
            .filter(|binding| {
                workspace_conflict_reason(
                    binding.key_code,
                    binding.shift,
                    binding.alt,
                    binding.aux,
                    modifier,
                )
                .is_none()
            })
            .cloned()
            .collect(),
    }
}

/// True only for keycodes in the supported basic set (letters/arrows/G/O/M/Y).
/// Guards against speculative workspace/digit bindings entering a preset.
#[must_use]
pub fn is_basic_keycode(key_code: u32) -> bool {
    BASIC_KEYCODES.contains(&key_code)
}

/// One native tap-disable kind, as observed by the tap callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisableKind {
    /// The window server disabled a slow tap (`TapDisabledByTimeout`).
    Timeout,
    /// The tap was disabled by user input / Secure Input
    /// (`TapDisabledByUserInput`). Transient delivery pause only: the owner
    /// releases interception while the lock / Secure Input / eligibility
    /// gates report blocked and resumes or recreates when eligible. The
    /// notification name alone never proves consent revocation (the surveyed
    /// skhd tap-disabled restart re-enables both kinds).
    UserInput,
}

/// What the owner must do about one observed disable. The table is total:
/// every observed disable re-enables the same tap when it verifies with an
/// enabled readback (counted under its own kind); an unverified re-enable
/// installs a fresh tap via [`unverified_reenable_action`]. Only a hard
/// creation denial (for example revoked Accessibility consent) refuses —
/// never a transient notification alone, never silently stopping tiling.
#[must_use]
pub const fn disable_action(kind: DisableKind) -> DisableAction {
    match kind {
        DisableKind::Timeout => DisableAction::ReenableSameTap,
        DisableKind::UserInput => DisableAction::ReenableSameTap,
    }
}

/// What the owner must do on its coalesced fallback turn when NO OS
/// notification arrived yet the tap reads directly disabled
/// (`CGEventTapIsEnabled` false):
/// re-enable the same tap when it verifies, else install a fresh tap (same
/// chords, same eligibility, same owner thread). Returns `None` while the
/// tap reads enabled (healthy) or while `explicit_fixture_hold` is set —
/// the explicit direct-disable-hold / re-arm fixture owns its deliberate
/// disabled observation and release, and the health check must never fight
/// it. Production code never sets that hold, so the bypass is structurally
/// fixture-only. An unnotified recovery counts under
/// `unnotified_disables`, never as a timeout.
#[must_use]
pub const fn unnotified_disable_action(
    direct_enabled: bool,
    explicit_fixture_hold: bool,
) -> Option<DisableAction> {
    if explicit_fixture_hold || direct_enabled {
        None
    } else {
        Some(DisableAction::ReenableSameTap)
    }
}

/// What the owner must do when a same-tap re-enable does not verify
/// (`CGEventTapIsEnabled` still false afterwards): install a FRESH tap over
/// the same chords on the same owner thread (never a second same-tap
/// enable). A fresh creation refusal fails closed with the refusal.
#[must_use]
pub const fn unverified_reenable_action() -> DisableAction {
    DisableAction::RecreateFresh
}

/// Owner action for one disable observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisableAction {
    /// Re-enable the same tap, then verify with an enabled readback before
    /// counting (an unverified re-enable falls through to
    /// [`unverified_reenable_action`]).
    ReenableSameTap,
    /// Drop the old guard without a same-tap re-enable and install a fresh
    /// tap over the same chords on the same owner thread.
    RecreateFresh,
    /// Record a truthful refusal and end the run; never touch the tap.
    /// Reserved for hard creation/permission denials (for example revoked
    /// Accessibility consent) — never for a transient disable notification
    /// alone.
    RefuseUserDisabled,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_input::tile_catalogue;
    use crate::runtime::InputDirection;
    use crate::runtime_types::InputSemanticAction;

    fn bindings() -> Vec<TileBinding> {
        tile_catalogue()
    }

    #[test]
    fn preset_parses_and_defaults_to_authentic() {
        assert_eq!(InputPreset::parse("authentic"), Ok(InputPreset::Authentic));
        assert_eq!(
            InputPreset::parse("Compatible"),
            Ok(InputPreset::Compatible)
        );
        assert!(InputPreset::parse("keep").is_err());
        assert_eq!(InputPreset::default(), InputPreset::Authentic);
        assert_eq!(InputPreset::Authentic.as_str(), "authentic");
        assert_eq!(InputPreset::Compatible.as_str(), "compatible");
    }

    #[test]
    fn authentic_consumes_the_whole_supported_catalogue() {
        for modifier in [
            ProbeModifier::Ctrl,
            ProbeModifier::Meta,
            ProbeModifier::Alt,
            ProbeModifier::Shift,
        ] {
            let effective = effective_bindings(InputPreset::Authentic, modifier, &bindings());
            assert_eq!(effective, bindings(), "modifier={modifier:?}");
        }
    }

    #[test]
    fn compatible_under_ctrl_leaves_only_unshifted_arrows_to_macos() {
        let effective =
            effective_bindings(InputPreset::Compatible, ProbeModifier::Ctrl, &bindings());
        // 8 focus + 8 move chords on letters, float, orientation, maximize,
        // the workspace toggle, all 16 Alt-arm resize chords
        // (`Ctrl+Alt+arrows` are distinct effective chords with no
        // established holder), plus the 4 shifted no-Alt arrow move chords
        // (no established holder for the shifted moves either); only the 4
        // unshifted no-Alt arrow chords pass through. Authentic 36,
        // Compatible 32.
        assert_eq!(bindings().len(), 36);
        assert_eq!(effective.len(), 32);
        for key in [KEY_H, KEY_J, KEY_K, KEY_L, KEY_G, KEY_O, KEY_M] {
            assert!(
                effective
                    .iter()
                    .any(|b| b.key_code == key && !b.shift && !b.alt)
            );
        }
        for key in [KEY_H, KEY_J, KEY_K, KEY_L] {
            assert!(
                effective
                    .iter()
                    .any(|b| b.key_code == key && b.shift && !b.alt)
            );
            assert!(
                effective
                    .iter()
                    .any(|b| b.key_code == key && !b.shift && b.alt)
            );
            assert!(
                effective
                    .iter()
                    .any(|b| b.key_code == key && b.shift && b.alt)
            );
        }
        // Resize-arm arrows survive Compatible exactly like resize letters.
        for key in ARROW_KEYCODES {
            assert!(
                effective
                    .iter()
                    .any(|b| b.key_code == key && !b.shift && b.alt)
            );
            assert!(
                effective
                    .iter()
                    .any(|b| b.key_code == key && b.shift && b.alt)
            );
        }
        // Shifted no-Alt arrows (move arm) survive: no established holder.
        for key in ARROW_KEYCODES {
            assert!(
                effective
                    .iter()
                    .any(|b| b.key_code == key && b.shift && !b.alt),
                "shifted move arrow {key:#x} must stay armed"
            );
            assert!(
                !effective
                    .iter()
                    .any(|b| b.key_code == key && !b.shift && !b.alt),
                "unshifted arrow {key:#x} passes through to macOS"
            );
        }
        // Only unshifted no-Alt arrows conflict; the Shift (move) arm and
        // the Alt arms never do.
        for key in ARROW_KEYCODES {
            assert_eq!(
                conflict_reason_for(key, false, false, ProbeModifier::Ctrl),
                Some("Mission Control Ctrl+arrow; left to macOS under Compatible")
            );
            for (shift, alt) in [(true, false), (false, true), (true, true)] {
                assert_eq!(
                    conflict_reason_for(key, shift, alt, ProbeModifier::Ctrl),
                    None,
                    "shift={shift} alt={alt}: no established holder"
                );
            }
        }
    }

    #[test]
    fn compatible_invents_no_conflicts_for_other_metas() {
        // No repo-established native holders under non-Ctrl Metas: the full
        // set stays armed rather than guessing displacements.
        for modifier in [
            ProbeModifier::Meta,
            ProbeModifier::Alt,
            ProbeModifier::Shift,
        ] {
            let effective = effective_bindings(InputPreset::Compatible, modifier, &bindings());
            assert_eq!(effective, bindings(), "modifier={modifier:?}");
        }
    }

    #[test]
    fn effective_sets_hold_no_workspace_or_effect_bindings() {
        // Supported actions only: focus/move steps and the four toggles. No digits
        // (native Ctrl+digits never swallowed), no foreign keycodes.
        for preset in [InputPreset::Authentic, InputPreset::Compatible] {
            for modifier in [
                ProbeModifier::Ctrl,
                ProbeModifier::Meta,
                ProbeModifier::Alt,
                ProbeModifier::Shift,
            ] {
                let effective = effective_bindings(preset, modifier, &bindings());
                assert!(!effective.is_empty(), "{preset:?}/{modifier:?}");
                for binding in &effective {
                    assert!(
                        is_basic_keycode(binding.key_code),
                        "{preset:?}/{modifier:?}: unexpected key {:#x}",
                        binding.key_code
                    );
                    assert!(matches!(
                        binding.action,
                        InputSemanticAction::FocusStep { .. }
                            | InputSemanticAction::MoveStep { .. }
                            | InputSemanticAction::ResizeStep { .. }
                            | InputSemanticAction::ToggleFloat
                            | InputSemanticAction::ToggleOrientation
                            | InputSemanticAction::ToggleMaximize
                            | InputSemanticAction::ToggleWorkspaceTiling
                    ));
                }
            }
        }
    }

    #[test]
    fn effective_sets_stay_duplicate_free_under_every_modifier() {
        // The runtime validator refuses effective-chord collisions; presets
        // must never introduce one (Compatible only removes chords).
        for preset in [InputPreset::Authentic, InputPreset::Compatible] {
            for modifier in [ProbeModifier::Ctrl, ProbeModifier::Meta] {
                let config = crate::runtime_types::RuntimeConfig {
                    modifier,
                    tile_bindings: Some(effective_bindings(preset, modifier, &bindings())),
                    ..crate::runtime_types::RuntimeConfig::default()
                };
                assert!(config.validate().is_ok(), "{preset:?}/{modifier:?}");
            }
        }
        // Pre-existing degeneracy, unchanged here: Shift-as-Meta collapses
        // the catalogue's Shift (move) arm onto the focus arm, so the
        // validator refuses it — for Authentic and for every Compatible
        // subset alike. Shift was never a usable tile Meta.
        //
        // Alt-as-Meta collapses the same way through the Alt (resize) arm:
        // grow (`Alt+Alt+H`) lands on the focus chord (`Alt+H`), so the
        // validator refuses it too. Only Ctrl (default) and Meta (Cmd)
        // carry the full catalogue distinctly.
        for preset in [InputPreset::Authentic, InputPreset::Compatible] {
            for modifier in [ProbeModifier::Shift, ProbeModifier::Alt] {
                let config = crate::runtime_types::RuntimeConfig {
                    modifier,
                    tile_bindings: Some(effective_bindings(preset, modifier, &bindings())),
                    ..crate::runtime_types::RuntimeConfig::default()
                };
                assert!(config.validate().is_err(), "{preset:?}/{modifier:?}");
            }
        }
        // A deliberately duplicated effective chord still refuses.
        let mut dup = bindings();
        dup.push(TileBinding {
            key_code: KEY_H,
            shift: false,
            alt: false,
            aux: false,
            action: InputSemanticAction::FocusStep {
                direction: InputDirection::Left,
            },
        });
        let config = crate::runtime_types::RuntimeConfig {
            modifier: ProbeModifier::Ctrl,
            tile_bindings: Some(dup),
            ..crate::runtime_types::RuntimeConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn disable_table_reenables_both_kinds_and_recreates_when_unverified() {
        // Both native notification kinds recover the same way: re-enable
        // the same tap when it verifies with an enabled readback (the enum
        // name alone never proves consent revocation — the surveyed skhd
        // tap-disabled restart re-enables both kinds). Only an unverified
        // re-enable escalates to a fresh tap, and only a hard creation
        // denial refuses.
        assert_eq!(
            disable_action(DisableKind::Timeout),
            DisableAction::ReenableSameTap
        );
        assert_eq!(
            disable_action(DisableKind::UserInput),
            DisableAction::ReenableSameTap
        );
        // Even after timeouts, a user-input disable still recovers — never
        // a terminal refusal for the notification alone.
        assert_eq!(
            disable_action(DisableKind::UserInput),
            DisableAction::ReenableSameTap
        );
        assert_eq!(unverified_reenable_action(), DisableAction::RecreateFresh);
    }

    #[test]
    fn unnotified_health_action_recovers_only_outside_the_fixture_hold() {
        // Healthy readback: nothing to do (neither a timeout nor a user
        // notification is claimed).
        assert_eq!(unnotified_disable_action(true, false), None);
        assert_eq!(unnotified_disable_action(true, true), None);
        // Directly disabled with no OS notification and no fixture hold:
        // re-enable the same tap when it verifies (counted as
        // unnotified-disabled, never as a timeout).
        assert_eq!(
            unnotified_disable_action(false, false),
            Some(DisableAction::ReenableSameTap)
        );
        // Explicit fixture hold owns its deliberate disabled observation
        // and release: the production health check bypasses it (production
        // never sets the hold, so the bypass is structurally fixture-only).
        assert_eq!(unnotified_disable_action(false, true), None);
    }

    #[test]
    fn workspace_tiling_toggle_ctrl_y_stays_armed_under_compatible() {
        // Ctrl+Y has no repo-established native holder (the conflict table
        // only leaves unshifted Ctrl arrows/digits to macOS), so the
        // neutral current-workspace toggle stays armed under both presets
        // for every Meta.
        for modifier in [
            ProbeModifier::Ctrl,
            ProbeModifier::Meta,
            ProbeModifier::Alt,
            ProbeModifier::Shift,
        ] {
            assert_eq!(
                conflict_reason_for(KEY_Y, false, false, modifier),
                None,
                "{modifier:?}: no established holder"
            );
            for preset in [InputPreset::Authentic, InputPreset::Compatible] {
                let effective = effective_bindings(preset, modifier, &bindings());
                assert!(
                    effective.iter().any(|b| b.key_code == KEY_Y
                        && !b.shift
                        && !b.alt
                        && !b.aux
                        && matches!(b.action, InputSemanticAction::ToggleWorkspaceTiling)),
                    "{preset:?}/{modifier:?}: Ctrl-role+Y stays armed"
                );
            }
        }
    }

    #[test]
    fn basic_keycodes_cover_letters_arrows_float_orientation_and_maximize() {
        for key in [KEY_H, KEY_J, KEY_K, KEY_L] {
            assert!(is_basic_keycode(key));
        }
        for key in [KEY_LEFT, KEY_RIGHT, KEY_DOWN, KEY_UP] {
            assert!(is_basic_keycode(key));
        }
        assert!(is_basic_keycode(KEY_G));
        assert!(is_basic_keycode(KEY_O));
        assert!(is_basic_keycode(KEY_M));
        assert!(is_basic_keycode(KEY_Y));
        assert!(!is_basic_keycode(0x00));
        assert!(!is_basic_keycode(0x12));
    }

    // KeyboardLayout: partial plain fixtures (relevant positions only;
    // `Some` bytes are ASCII alphanumeric, per the native pair contract).

    type LayoutEntry = (u32, Option<u8>, Option<u8>);

    fn letter_entry(code: u32, letter: u8) -> LayoutEntry {
        (
            code,
            Some(letter.to_ascii_lowercase()),
            Some(letter.to_ascii_uppercase()),
        )
    }

    fn layout_table(entries: &[LayoutEntry]) -> [(Option<u8>, Option<u8>); 128] {
        let mut table = [(None, None); 128];
        for &(code, base, shifted) in entries {
            table[code as usize] = (base, shifted);
        }
        table
    }

    fn assert_translations(layout: &KeyboardLayout, cases: &[(u32, Option<u32>)]) {
        for &(legacy, expected) in cases {
            assert_eq!(layout.translate(legacy), expected, "legacy {legacy:#x}");
        }
    }

    fn assert_positions_never_move(layout: &KeyboardLayout) {
        for desktop in 1..=10 {
            let code = crate::desktop_shortcuts::desktop_digit_keycode(desktop).expect("digit");
            assert_eq!(layout.translate(code), Some(code), "digit {code:#x}");
        }
        for code in ARROW_KEYCODES {
            assert_eq!(layout.translate(code), Some(code), "arrow {code:#x}");
        }
    }

    fn ansi_cases() -> Vec<(u32, Option<u32>)> {
        ACTIVE_MNEMONICS
            .iter()
            .map(|&(_key, legacy)| (legacy, Some(legacy)))
            .collect()
    }

    fn us_layout() -> [(Option<u8>, Option<u8>); 128] {
        layout_table(&[
            letter_entry(KEY_H, b'H'),
            letter_entry(KEY_J, b'J'),
            letter_entry(KEY_K, b'K'),
            letter_entry(KEY_L, b'L'),
            letter_entry(KEY_G, b'G'),
            letter_entry(KEY_O, b'O'),
            letter_entry(KEY_M, b'M'),
            letter_entry(KEY_Y, b'Y'),
        ])
    }

    fn azerty_layout() -> [(Option<u8>, Option<u8>); 128] {
        // French AZERTY keeps T/Y on their US positions; M moves to `;`.
        // The digit row carries digits only on the Shift arm.
        let mut entries = vec![
            letter_entry(KEY_H, b'H'),
            letter_entry(KEY_J, b'J'),
            letter_entry(KEY_K, b'K'),
            letter_entry(KEY_L, b'L'),
            letter_entry(KEY_G, b'G'),
            letter_entry(KEY_O, b'O'),
            letter_entry(0x29, b'M'),
            letter_entry(KEY_Y, b'Y'),
        ];
        entries.extend(
            [
                (0x12, b'1'),
                (0x13, b'2'),
                (0x14, b'3'),
                (0x15, b'4'),
                (0x17, b'5'),
                (0x16, b'6'),
                (0x1A, b'7'),
                (0x1C, b'8'),
                (0x19, b'9'),
                (0x1D, b'0'),
            ]
            .iter()
            .map(|&(code, digit)| (code, None, Some(digit))),
        );
        layout_table(&entries)
    }

    fn qwertz_layout() -> [(Option<u8>, Option<u8>); 128] {
        layout_table(&[
            letter_entry(KEY_H, b'H'),
            letter_entry(KEY_J, b'J'),
            letter_entry(KEY_K, b'K'),
            letter_entry(KEY_L, b'L'),
            letter_entry(KEY_G, b'G'),
            letter_entry(KEY_O, b'O'),
            letter_entry(KEY_M, b'M'),
            letter_entry(0x06, b'Y'),
        ])
    }

    fn dvorak_layout() -> [(Option<u8>, Option<u8>); 128] {
        layout_table(&[
            letter_entry(0x26, b'H'),
            letter_entry(0x08, b'J'),
            letter_entry(0x09, b'K'),
            letter_entry(0x23, b'L'),
            letter_entry(0x20, b'G'),
            letter_entry(0x01, b'O'),
            letter_entry(KEY_M, b'M'),
            letter_entry(0x11, b'Y'),
        ])
    }

    #[test]
    fn absent_data_keeps_plain_ansi() {
        for layout in [
            KeyboardLayout::new(None),
            KeyboardLayout::new(Some([(None, None); 128])),
        ] {
            assert_translations(&layout, &ansi_cases());
            assert_positions_never_move(&layout);
            assert_eq!(layout.translate(0x33), Some(0x33));
        }
    }

    #[test]
    fn us_positions_are_identity() {
        let layout = KeyboardLayout::new(Some(us_layout()));
        assert_translations(&layout, &ansi_cases());
        assert_positions_never_move(&layout);
    }

    #[test]
    fn azerty_moves_m_and_keeps_shifted_digits_positional() {
        let layout = KeyboardLayout::new(Some(azerty_layout()));
        assert_translations(
            &layout,
            &[
                (KEY_M, Some(0x29)),
                (KEY_Y, Some(KEY_Y)),
                (KEY_H, Some(KEY_H)),
            ],
        );
        assert_positions_never_move(&layout);
    }

    #[test]
    fn qwertz_moves_y_to_z_position() {
        let layout = KeyboardLayout::new(Some(qwertz_layout()));
        assert_translations(
            &layout,
            &[
                (KEY_Y, Some(0x06)),
                (KEY_M, Some(KEY_M)),
                (KEY_H, Some(KEY_H)),
            ],
        );
        assert_positions_never_move(&layout);
    }

    #[test]
    fn dvorak_relocates_by_base_glyph() {
        let layout = KeyboardLayout::new(Some(dvorak_layout()));
        assert_translations(
            &layout,
            &[
                (KEY_H, Some(0x26)),
                (KEY_J, Some(0x08)),
                (KEY_K, Some(0x09)),
                (KEY_L, Some(0x23)),
                (KEY_G, Some(0x20)),
                (KEY_O, Some(0x01)),
                (KEY_M, Some(KEY_M)),
                (KEY_Y, Some(0x11)),
            ],
        );
    }

    #[test]
    fn missing_letter_fallback_never_steals_actual_glyph() {
        let layout = KeyboardLayout::new(Some(layout_table(&[letter_entry(0x26, b'H')])));
        assert_translations(
            &layout,
            &[(KEY_H, Some(0x26)), (KEY_J, None), (KEY_K, Some(KEY_K))],
        );
        let layout = KeyboardLayout::new(Some(layout_table(&[letter_entry(KEY_H, b'K')])));
        assert_translations(&layout, &[(KEY_K, Some(KEY_H)), (KEY_H, None)]);
    }

    #[test]
    fn duplicate_glyph_prefers_lowest_real_position() {
        let layout = KeyboardLayout::new(Some(layout_table(&[
            letter_entry(0x26, b'H'),
            letter_entry(0x20, b'H'),
        ])));
        assert_translations(&layout, &[(KEY_H, Some(0x20))]);
    }

    #[test]
    fn glyph_on_positional_code_is_not_a_candidate() {
        let layout = KeyboardLayout::new(Some(layout_table(&[
            letter_entry(0x12, b'Y'),
            letter_entry(0x11, b'Y'),
            letter_entry(KEY_LEFT, b'J'),
        ])));
        assert_translations(&layout, &[(KEY_Y, Some(0x11)), (KEY_J, Some(KEY_J))]);
    }

    #[test]
    fn shifted_glyph_alone_does_not_resolve() {
        let layout = KeyboardLayout::new(Some(layout_table(&[(0x26, None, Some(b'H'))])));
        assert_translations(&layout, &[(KEY_H, Some(KEY_H)), (KEY_J, Some(KEY_J))]);
    }

    #[test]
    fn typed_keys_resolve_directly() {
        let dvorak = KeyboardLayout::new(Some(dvorak_layout()));
        assert_eq!(dvorak.translate_key(KeyCode::KeyH), Some(0x26));
        assert_eq!(dvorak.translate_key(KeyCode::KeyY), Some(0x11));
        let azerty = KeyboardLayout::new(Some(azerty_layout()));
        assert_eq!(
            azerty.translate_key(KeyCode::Digit1),
            crate::desktop_shortcuts::desktop_digit_keycode(1)
        );
        assert_eq!(azerty.translate_key(KeyCode::ArrowLeft), Some(KEY_LEFT));
        assert_eq!(azerty.translate_key(KeyCode::Minus), None);
    }
}
