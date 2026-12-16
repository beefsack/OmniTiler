#![forbid(unsafe_code)]
use super::*;

use std::collections::HashMap;
use tiler_core::shortcuts::ModifierMask;

use crate::snapkey::{BindingRoute, ChordBindings};

/// One effective (validated) binding: the persisted state plus the resolved
/// live chords and whether the owner can intercept them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveBinding {
    pub id: &'static str,
    pub active: bool,
    pub chords: Vec<String>,
    pub effective: bool,
    pub reason: &'static str,
    /// Live OS conflict for the UI: the catalog conflict for kept bindings,
    /// the same OS-owner text for disabled bindings (the OS action is live
    /// there), and the rebound chord's own conflict (see [`chord_conflict`])
    /// for rebinds. `None` means not applicable (unparsable or unbound);
    /// every Win-family chord carries either its documented owner or the
    /// honest unverified note (resize Alt chords included).
    pub conflict: Option<&'static str>,
}

/// Resolve the effective bindings for live use. Assumes `settings` already
/// passed [`validate_settings`]; unknown ids are skipped defensively.
#[must_use]
pub fn effective_bindings(settings: &Settings) -> Vec<EffectiveBinding> {
    let catalog = binding_catalog();
    let mut out = Vec::with_capacity(catalog.len());
    for def in catalog {
        let setting = settings.bindings.get(def.id);
        let (active, chords, effective, reason, conflict) = match setting {
            None
            | Some(BindingSetting {
                state: BindingState::Keep,
                ..
            }) => {
                let chords: Vec<String> = def.defaults.iter().map(|s| (*s).to_owned()).collect();
                if def.defaults.is_empty() {
                    // Unbound bindable row (item 2 stay, item 5 output stay,
                    // item 14 migration): Keep means unbound,
                    // never Disabled/effective interception. The chord stays
                    // pass-through until rebound; the UI shows it unbound,
                    // distinctly from disabled.
                    (true, chords, false, "unbound: bindable", None)
                } else if def.implemented {
                    (true, chords, true, "", def.conflict)
                } else {
                    (
                        true,
                        chords,
                        false,
                        "not intercepted: Alt chords pass through",
                        def.conflict,
                    )
                }
            }
            Some(BindingSetting {
                state: BindingState::Disabled,
                ..
            }) => (
                false,
                Vec::new(),
                false,
                "disabled: passes through natively",
                def.conflict,
            ),
            Some(BindingSetting {
                state: BindingState::Rebind,
                chord,
            }) => match chord.as_deref().and_then(|text| parse_chord(text).ok()) {
                Some(parsed) if def.implemented => {
                    let rendered = render_chord(&parsed);
                    let conflict = chord_conflict(&rendered);
                    (true, vec![rendered], true, "", conflict)
                }
                Some(_) => (
                    true,
                    Vec::new(),
                    false,
                    "not intercepted: Alt chords pass through",
                    def.conflict,
                ),
                None => (
                    false,
                    Vec::new(),
                    false,
                    "malformed chord: passes through",
                    None,
                ),
            },
        };
        out.push(EffectiveBinding {
            id: def.id,
            active,
            chords,
            effective,
            reason,
            conflict,
        });
    }
    out
}

/// Flat effective binding map for the classifier: one
/// `(ModifierMask, virtual key) -> BindingRoute` entry per effective physical
/// chord. `ModifierMask.primary` is the mandatory Win modifier every parsed
/// settings chord carries, so a lookup miss (including no Win held) passes
/// through untracked. Keep rows contribute every default chord, rebinds
/// contribute only the custom chord (a keep-equivalent rebind therefore
/// still suppresses the row's other alias defaults), and disabled rows
/// contribute nothing; this is exactly the chord set the remap-plus-
/// suppression pair routed before, with the row's canonical action carried
/// by the value instead of derived from live modifiers. Hold slots preserve
/// the old routing identity exactly: default chords (and keep-equivalent
/// rebinds matching a default) pin the physical key, so alias defaults
/// such as the resize letter and arrow keep distinct holds; only a true
/// rebind pins the row's canonical slot, sharing it with kept rows on that
/// key exactly as the old remapper did. Assumes
/// `settings` already passed [`validate_settings`], which keeps effective
/// chords unique; on a duplicate the first catalog row wins defensively.
///
/// Unshifted Win+L (the OS lock chord) always carries its focus-right
/// route here; the classifier's runtime fence (the merged CLI/persisted
/// `allow_win_l` policy) passes it to the OS unless opted in, so a CLI
/// opt-in survives reloads independent of the persisted value.
#[must_use]
pub fn build_bindings(settings: &Settings) -> ChordBindings {
    let mut out: ChordBindings = HashMap::new();
    for def in binding_catalog() {
        if !def.implemented {
            continue;
        }
        let action = binding_action_id(&def);
        let canonical = binding_canonical_vk(&def);
        let insert = |out: &mut ChordBindings, parsed: Chord, hold_slot: u32| {
            out.entry((modifier_mask(&parsed), parsed.vk))
                .or_insert(BindingRoute { action, hold_slot });
        };
        match settings.bindings.get(def.id) {
            None
            | Some(BindingSetting {
                state: BindingState::Keep,
                ..
            }) => {
                for default in def.defaults {
                    if let Ok(parsed) = parse_chord(default) {
                        insert(&mut out, parsed, parsed.vk);
                    }
                }
            }
            Some(BindingSetting {
                state: BindingState::Disabled,
                ..
            }) => {}
            Some(BindingSetting {
                state: BindingState::Rebind,
                chord: Some(text),
            }) => {
                if let Ok(parsed) = parse_chord(text)
                    && binding_modifiers_ok(&def, parsed.shift, parsed.ctrl, parsed.alt)
                {
                    // Keep-equivalent rebinds (custom chord equals one of the
                    // row's own defaults) routed natively before, pinning the
                    // physical key; only true rebinds pin the canonical slot.
                    let own_default = def
                        .defaults
                        .iter()
                        .any(|default| parse_chord(default).ok() == Some(parsed));
                    let hold_slot = if own_default {
                        Some(parsed.vk)
                    } else {
                        canonical
                    };
                    if let Some(hold_slot) = hold_slot {
                        insert(&mut out, parsed, hold_slot);
                    }
                }
            }
            Some(BindingSetting {
                state: BindingState::Rebind,
                chord: None,
            }) => {}
        }
    }
    out
}

/// Logical modifier mask for one parsed settings chord: Win is mandatory in
/// the settings grammar, so `primary` always accompanies the chord.
fn modifier_mask(chord: &Chord) -> ModifierMask {
    ModifierMask {
        primary: true,
        ctrl: chord.ctrl,
        alt: chord.alt,
        shift: chord.shift,
    }
}
