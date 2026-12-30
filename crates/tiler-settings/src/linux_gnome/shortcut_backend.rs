//! GNOME [`ShortcutHostBackend`] over foreign `strv` holders plus the
//! extension's own strv keys.
//!
//! Responsibilities and invariants:
//!
//! * **Live holder inventory.** [`ALLOWLISTED_SCHEMAS`] (the five stock
//!   schemas the ledger will ever write) are intersected with
//!   `gsettings list-schemas`; each available schema is read with one
//!   `list-recursively`. Arbitrary and relocatable schemas are never
//!   scanned. Keys whose value does not parse as an `as` are skipped
//!   (bool/int holders such as `dynamic-workspaces`).
//! * **Conservative stripping.** A foreign entry is stripped only when
//!   [`parse_physical_accelerator`] recognises it as a physical chord
//!   that a resolved OmniTiler binding also claims, and never for
//!   `<Super>l`. Unknown, ambiguous (uppercase keysyms) and padded
//!   entries stay verbatim - the TS binder's grab probe reports the
//!   real conflict at bind time instead. Digit keysyms count as the
//!   physical digit row (see the `gnome_shortcuts` module docs for
//!   the layout caveat).
//! * **Modes.** Resolution is the shared `HostPlatform::Gnome`
//!   resolver fed with live conflicts built from the inventory.
//!   `KeepOs` drops conflicting defaults in the resolver and never
//!   strips; an explicit override that collides with a live holder
//!   under `KeepOs` is a blocker, not a silent strip. `OverrideOs`
//!   strips through the locked ledger (`ClearForeign` mutations,
//!   confirmation required). `RelocateForeign` and
//!   `EnableNativeHolder` are never emitted on GNOME.
//! * **Restore-first.** If a new Apply would release a chord that an
//!   existing ledger entry (or a saved approval) still owns stripped
//!   — compared against the ledger *original*, so re-applying the
//!   same or an escalating strip set is fine — the plan carries a
//!   blocker telling the user to run Restore first, then Apply again
//!   (the explicit release path; overloads neither
//!   `RelocateForeign` nor the trait). External drift on an owned
//!   holder is likewise a Restore-first blocker. Every such blocker must
//!   clear via Plan Restore then Restore, never wedge unrelated Apply.
//! * **Persisted intent.** `load_current` returns the authored intent
//!   persisted in the own-schema `shortcut-backend-state` key (a
//!   private versioned JSON document): profile, conflict mode,
//!   primary role, sparse overrides, and the exact approved strip
//!   pairs (holder, causing action, before, removed, after). It is written
//!   only by a successful explicit Apply (and cleared of approvals by
//!   explicit Restore / uninstall-restore). Automatic restore on
//!   disable/login goes through the ledger sibling and preserves the
//!   approvals; [`reapply_shortcuts_at_fenced`] re-applies exactly
//!   those pairs.
//! * **Plan/execute.** `plan_apply` is read-only and mints an opaque
//!   token carrying the snapshot digest plus the intended
//!   `ShortcutSettings` (the trait's `execute_apply` receives only
//!   the plan, so the intent to persist must travel with it).
//!   `execute_apply` re-derives the snapshot, refuses stale or
//!   tampered previews with zero writes, writes foreign holders only
//!   through `LockedGnomeShortcutLedger::apply_one` (durable preimage
//!   before the write, expected-value fenced), then writes only the
//!   own keys that change, then persists intent+approvals last.
//!   A repeat Apply whose desired state already holds performs zero
//!   `gsettings set` calls.
//! * **Empty means untouched.** With no ledger entries and no saved
//!   approvals, restore/uninstall perform no foreign reads beyond
//!   what the caller already asked for and no writes at all. Reapply
//!   resolves the own schema and reads the saved payload to learn
//!   whether approvals exist (an unlocked disable can leave an empty
//!   ledger beside saved approvals, so there is no empty-ledger
//!   shortcut); it still writes nothing without approvals.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
#[cfg(test)]
use std::sync::Arc;

#[cfg(test)]
use tiler_core::shortcuts::ShortcutProfile;
use tiler_core::shortcuts::{
    ActionId, Chord, ConflictMode, ConflictReport, ConflictSeverity, HostConflict,
    HostConflictRemediation, KeyCode, PhysicalChord, PhysicalModifiers, PrimaryModifierRole,
    ResolveRequest, ResolvedKeymap, StaticConflictRule, detect_duplicates, profile_defaults,
    resolve_keymap,
};

use crate::host_backend::{
    ApplyOutcome, ApplyPlan, HostMutationKind, RestoreEntryPreview, RestorePlan,
    SettingsBackendError, ShortcutBackendError, ShortcutHostBackend, SnapshotToken,
};
use crate::preimage_ledger::{PreimageEntry, RestorePlanEntry};
use crate::schema_v2::ShortcutSettings;
use crate::shortcuts::HostPlatform;

use super::gnome_shortcuts::{
    format_physical_accelerator, parse_physical_accelerator, parse_strv_value,
};
use super::shortcut_ledger::{
    ALLOWLISTED_SCHEMAS, ForeignShortcutKey, LockedGnomeShortcutLedger, RestoreAllOutcome,
    ShortcutLedgerError,
};
#[cfg(test)]
use super::{CommandRunner, parse_gvariant_string};
use super::{
    GNOME_SCHEMA_ID, GnomeSettingsError, GnomeSettingsStore, SchemaLocation, escape_gvariant_string,
};

mod digest;
mod payload;
mod reapply;

use digest::{
    RestoreFresh, digest_parts, inventory_bytes, ledger_bytes, own_bytes, push_list, push_lp,
};
#[cfg(test)]
use payload::PAYLOAD_VERSION;
use payload::{
    Approval, PersistedPayload, default_intent, encode_payload, parse_payload, parse_payload_opt,
};
use reapply::read_payload_raw_free;
pub use reapply::{ReapplyOutcome, reapply_shortcuts_at_fenced};
#[cfg(test)]
use reapply::{reapply_inner, reapply_with, reapply_with_preloaded_payload};

#[cfg(test)]
#[path = "shortcut_backend_tests.rs"]
mod tests;

/// Own-schema key carrying the persisted intent + approvals payload.
pub const SHORTCUT_BACKEND_STATE_KEY: &str = "shortcut-backend-state";

/// Own-schema GSettings key for an action. `Main.wm.addKeybinding`
/// uses its name argument both as the GSettings key and as the key
/// in Mutter's single process-wide keybinding table, so a bare
/// token (e.g. `toggle-fullscreen`) collides with Mutter's built-in;
/// the `omnitiler-` prefix keeps every own key out of that table.
/// The action token itself stays unchanged in reports and payloads.
pub fn own_shortcut_key(action: ActionId) -> String {
    format!("omnitiler-{}", action.as_str())
}

const SUPER_L: PhysicalChord = PhysicalChord {
    modifiers: PhysicalModifiers {
        super_or_cmd: true,
        ctrl: false,
        alt_or_opt: false,
        shift: false,
    },
    key: KeyCode::KeyL,
};

// ---------------------------------------------------------------------------
// Error helpers
// ---------------------------------------------------------------------------

fn backend(error: GnomeSettingsError) -> ShortcutBackendError {
    ShortcutBackendError::Backend(Box::new(error) as SettingsBackendError)
}

fn invalid(detail: impl Into<String>) -> ShortcutBackendError {
    backend(GnomeSettingsError::InvalidValue {
        detail: detail.into(),
    })
}

fn ledger_backend(error: ShortcutLedgerError) -> ShortcutBackendError {
    ShortcutBackendError::Backend(Box::new(error) as SettingsBackendError)
}

// ---------------------------------------------------------------------------
// Conflict construction helpers
// ---------------------------------------------------------------------------

fn physical_of(role: PrimaryModifierRole, chord: Chord) -> PhysicalChord {
    PhysicalChord {
        modifiers: role.resolve(chord.modifiers),
        key: chord.key,
    }
}

fn static_rule(physical: PhysicalChord) -> Option<&'static StaticConflictRule> {
    HostPlatform::Gnome
        .static_conflicts()
        .iter()
        .find(|rule| rule.chord == physical)
}

fn holder_label(holder: &ForeignShortcutKey) -> String {
    format!(
        "{} ({})",
        holder.key().replace('-', " "),
        holder.schema_id()
    )
}

fn accel_display(physical: PhysicalChord) -> String {
    format_physical_accelerator(physical).unwrap_or_else(|_| format!("{physical:?}"))
}

fn host_conflict_for(
    action: ActionId,
    chord: Chord,
    physical: PhysicalChord,
    holder: &ForeignShortcutKey,
    mode: ConflictMode,
) -> HostConflict {
    if let Some(rule) = static_rule(physical) {
        return HostConflict {
            action,
            chord,
            severity: rule.severity,
            remediation: HostConflictRemediation::ChangeBinding,
            holder_label: holder_label(holder),
            consequence: rule.consequence.to_owned(),
            safe_fallback: rule.fallback,
            settings_uri: None,
        };
    }
    let consequence = match mode {
        ConflictMode::OverrideOs => {
            "GNOME host binding uses this chord; Apply will clear it while OmniTiler owns the binding."
        }
        ConflictMode::KeepOs => {
            "GNOME host binding uses this chord; Keep OS leaves it in place and drops conflicting defaults."
        }
    };
    HostConflict {
        action,
        chord,
        severity: ConflictSeverity::Overrideable,
        remediation: HostConflictRemediation::ChangeBinding,
        holder_label: holder_label(holder),
        consequence: consequence.to_owned(),
        safe_fallback: None,
        settings_uri: None,
    }
}

/// Physical chord -> holders claiming it, built once per inventory read.
fn holder_index(
    inventory: &BTreeMap<ForeignShortcutKey, Vec<String>>,
) -> BTreeMap<PhysicalChord, Vec<ForeignShortcutKey>> {
    let mut index: BTreeMap<PhysicalChord, Vec<ForeignShortcutKey>> = BTreeMap::new();
    for (holder, entries) in inventory {
        let mut seen: BTreeSet<PhysicalChord> = BTreeSet::new();
        for entry in entries {
            if let Some(physical) = parse_physical_accelerator(entry)
                && seen.insert(physical)
            {
                index.entry(physical).or_default().push(holder.clone());
            }
        }
    }
    index
}

fn unique_in_order(entries: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for entry in entries {
        if seen.insert(entry.clone()) {
            out.push(entry.clone());
        }
    }
    out
}

fn owned_values(entry: &PreimageEntry<Vec<String>>) -> Vec<&Vec<String>> {
    let mut values = Vec::new();
    if let Some(v) = entry.applied() {
        values.push(v);
    }
    if let Some(v) = entry.pending_before() {
        values.push(v);
    }
    if let Some(v) = entry.pending_intended() {
        values.push(v);
    }
    values
}

fn dedupe_conflicts(conflicts: &mut Vec<HostConflict>) {
    let mut seen: Vec<HostConflict> = Vec::new();
    conflicts.retain(|conflict| {
        if seen.contains(conflict) {
            false
        } else {
            seen.push(conflict.clone());
            true
        }
    });
}

// ---------------------------------------------------------------------------
// Plan computation shared by plan_apply and execute_apply
// ---------------------------------------------------------------------------

struct PlanParts {
    mutations: Vec<HostMutationKind>,
    blockers: Vec<HostConflict>,
    approvals: Vec<Approval>,
}

fn compute_parts(
    target: &ResolvedKeymap,
    explicit: &BTreeMap<PhysicalChord, Vec<ActionId>>,
    inventory: &BTreeMap<ForeignShortcutKey, Vec<String>>,
    ledger_entries: &BTreeMap<String, PreimageEntry<Vec<String>>>,
    current_approvals: &[Approval],
) -> Result<PlanParts, ShortcutBackendError> {
    let role = target.primary_role;
    let mut by_physical: BTreeMap<PhysicalChord, Vec<(ActionId, Chord)>> = BTreeMap::new();
    for (&action, chords) in &target.bindings {
        for &chord in chords {
            by_physical
                .entry(physical_of(role, chord))
                .or_default()
                .push((action, chord));
        }
    }
    let causing = |physical: &PhysicalChord| -> Option<(ActionId, Chord)> {
        by_physical
            .get(physical)
            .and_then(|hits| hits.first().copied())
    };

    let mut approvals_by_holder: BTreeMap<String, Vec<&Approval>> = BTreeMap::new();
    for approval in current_approvals {
        approvals_by_holder
            .entry(approval.holder.clone())
            .or_default()
            .push(approval);
    }

    let mut mutations = Vec::new();
    let mut blockers = Vec::new();
    let mut approvals = Vec::new();
    // Holders whose saved approvals the live pass below can verify
    // against the current value. Verified holders take the normal
    // pass; every other saved approval (unavailable holder, or an
    // externally drifted owned holder) falls back to the common
    // carry-or-block path after the loop, so a malformed saved
    // approval can never disappear silently.
    let mut verified_keys: BTreeSet<String> = BTreeSet::new();
    let mut drifted_keys: BTreeSet<String> = BTreeSet::new();

    for (holder, current) in inventory {
        let ledger_key = holder.ledger_key();
        let entry = ledger_entries.get(&ledger_key);
        let base: &[String] = entry.map_or(current.as_slice(), |e| e.original().as_slice());

        let base_physicals: Vec<Option<PhysicalChord>> =
            base.iter().map(|e| parse_physical_accelerator(e)).collect();
        let desired: BTreeSet<PhysicalChord> = base_physicals
            .iter()
            .filter_map(|p| *p)
            .filter(|p| *p != SUPER_L && by_physical.contains_key(p))
            .collect();
        let desired_removed: Vec<String> = base
            .iter()
            .zip(&base_physicals)
            .filter(|(_, p)| p.is_some_and(|p| desired.contains(&p)))
            .map(|(entry, _)| entry.clone())
            .collect();
        let entry_owned: Vec<&Vec<String>> = entry.map_or_else(Vec::new, owned_values);
        // A fresh approval may only be minted on first touch (no entry)
        // or carried over when the current value is one the entry owns.
        // A drifted entry must not mint a new approval from its
        // historical original.
        let carryover = entry.is_none() || entry_owned.contains(&current);
        if carryover {
            verified_keys.insert(ledger_key.clone());
        } else {
            drifted_keys.insert(ledger_key.clone());
        }

        // Approvals describe the strip relative to the ledger original
        // (or the current value on first touch), so a repeat Apply that
        // keeps the same strip set re-persists the same pairs. KeepOs
        // never strips, so it never mints approvals.
        if target.conflict_mode == ConflictMode::OverrideOs
            && carryover
            && !desired_removed.is_empty()
        {
            let first = desired.iter().next().copied();
            if let Some(physical) = first
                && let Some((action, _)) = causing(&physical)
            {
                let after: Vec<String> = base
                    .iter()
                    .zip(&base_physicals)
                    .filter(|(_, p)| !p.is_some_and(|p| desired.contains(&p)))
                    .map(|(entry, _)| entry.clone())
                    .collect();
                approvals.push(Approval {
                    holder: ledger_key.clone(),
                    action,
                    removed: desired_removed.clone(),
                    before: base.to_vec(),
                    after,
                });
            }
        }

        let matched_current: Vec<String> = current
            .iter()
            .filter(|e| match parse_physical_accelerator(e) {
                Some(p) => p != SUPER_L && by_physical.contains_key(&p),
                None => false,
            })
            .cloned()
            .collect();

        match target.conflict_mode {
            ConflictMode::OverrideOs => {
                if !matched_current.is_empty() {
                    let remaining: Vec<String> = current
                        .iter()
                        .filter(|e| match parse_physical_accelerator(e) {
                            Some(p) => !(p != SUPER_L && by_physical.contains_key(&p)),
                            None => true,
                        })
                        .cloned()
                        .collect();
                    mutations.push(HostMutationKind::ClearForeign {
                        holder_id: ledger_key.clone(),
                        holder_label: holder_label(holder),
                        removed_chords: unique_in_order(&matched_current),
                        remaining_chords: remaining,
                    });
                }
            }
            ConflictMode::KeepOs => {
                // Collisions are judged against the live holder value:
                // a still-stripped chord absent from the current value
                // is a restore-first case below, not a fresh collision.
                let matched_physicals: BTreeSet<PhysicalChord> = current
                    .iter()
                    .filter_map(|e| parse_physical_accelerator(e))
                    .filter(|p| *p != SUPER_L && by_physical.contains_key(p))
                    .collect();
                for physical in &matched_physicals {
                    let Some(actions) = explicit.get(physical) else {
                        continue;
                    };
                    let Some(&action) = actions.first() else {
                        continue;
                    };
                    let chord = by_physical
                        .get(physical)
                        .and_then(|hits| hits.iter().find(|(a, _)| *a == action))
                        .map(|(_, chord)| *chord)
                        .unwrap_or(Chord {
                            modifiers: role.unresolve(physical.modifiers),
                            key: physical.key,
                        });
                    blockers.push(HostConflict {
                        action,
                        chord,
                        severity: ConflictSeverity::Blocker,
                        remediation: HostConflictRemediation::ChangeBinding,
                        holder_label: holder_label(holder),
                        consequence: format!(
                            "Keep OS is on, so OmniTiler will not clear {} from {} for this custom binding. Turn on Override OS or choose another chord.",
                            accel_display(*physical),
                            holder_label(holder)
                        ),
                        safe_fallback: None,
                        settings_uri: None,
                    });
                }
            }
        }

        // Restore-first: chords still owned stripped (ledger original
        // minus the owned value, plus saved approvals) that this plan
        // would release by no longer stripping them from the base.
        // Only the ledger-derived strip is gated on the entry owning
        // the current value: a drifted holder no longer holds the
        // stripped state the entry owns, so it must not raise
        // restore-first by itself (the drift overwrite check below
        // still governs any new strip over a drifted chord). Saved
        // approvals count here only for verified holders: an approval
        // on a drifted holder is omitted from this pass and handled
        // by the common carry-or-block fallback below, so malformed
        // saved approvals over drift cannot vanish silently.
        let entry_owns_current = carryover;
        let mut owned_stripped: BTreeSet<PhysicalChord> = BTreeSet::new();
        if entry_owns_current && let Some(entry) = entry {
            let owned_value = entry
                .applied()
                .or_else(|| entry.pending_intended())
                .or_else(|| entry.pending_before());
            let owned_physicals: BTreeSet<PhysicalChord> = owned_value
                .map(|v| {
                    v.iter()
                        .filter_map(|s| parse_physical_accelerator(s))
                        .collect()
                })
                .unwrap_or_default();
            for text in entry.original() {
                if let Some(physical) = parse_physical_accelerator(text)
                    && !owned_physicals.contains(&physical)
                {
                    owned_stripped.insert(physical);
                }
            }
        }
        let mut approval_action: Option<ActionId> = None;
        if carryover && let Some(list) = approvals_by_holder.get(&ledger_key) {
            for approval in list {
                approval_action = Some(approval.action);
                for text in &approval.removed {
                    if let Some(physical) = parse_physical_accelerator(text) {
                        owned_stripped.insert(physical);
                    }
                }
            }
        }
        let empty_desired: BTreeSet<PhysicalChord> = BTreeSet::new();
        let effective_desired: &BTreeSet<PhysicalChord> = match target.conflict_mode {
            ConflictMode::OverrideOs => &desired,
            // KeepOs carries no strips forward: every still-owned strip
            // must surface as restore-first.
            ConflictMode::KeepOs => &empty_desired,
        };
        for physical in owned_stripped.difference(effective_desired) {
            let (action, chord) = causing(physical).unwrap_or((
                approval_action.unwrap_or(ActionId::FocusLeft),
                Chord {
                    modifiers: role.unresolve(physical.modifiers),
                    key: physical.key,
                },
            ));
            blockers.push(HostConflict {
                action,
                chord,
                severity: ConflictSeverity::Blocker,
                remediation: HostConflictRemediation::RestoreFirst,
                holder_label: holder_label(holder),
                consequence: format!(
                    "OmniTiler still owns the stripped {} binding on {}. Run Restore first, then Apply again to release it.",
                    accel_display(*physical),
                    holder_label(holder)
                ),
                safe_fallback: None,
                settings_uri: None,
            });
        }

        // Drift: an owned holder whose current value matches no owned
        // ledger value must be restored (or preserved) explicitly
        // before a new strip can be prepared over it.
        if entry.is_some() {
            let drifted = !entry_owned.contains(&current);
            let would_strip = current.iter().any(|e| {
                parse_physical_accelerator(e)
                    .is_some_and(|p| p != SUPER_L && by_physical.contains_key(&p))
            });
            if drifted && would_strip {
                let physical = current
                    .iter()
                    .filter_map(|e| parse_physical_accelerator(e))
                    .find(|p| *p != SUPER_L && by_physical.contains_key(p));
                if let Some(physical) = physical
                    && let Some((action, chord)) = causing(&physical)
                {
                    // Ambiguous, preserved: Restore alone preserves the
                    // external edit; it completes this remedy only after
                    // the holder is returned to its original value.
                    blockers.push(HostConflict {
                        action,
                        chord,
                        severity: ConflictSeverity::Blocker,
                        remediation: HostConflictRemediation::RestoreAfterExternalRevert,
                        holder_label: holder_label(holder),
                        consequence: format!(
                            "{} changed outside OmniTiler and OmniTiler will not overwrite it. Choose a different chord, or return the holder to its original value, then run Restore before Apply.",
                            holder_label(holder)
                        ),
                        safe_fallback: None,
                        settings_uri: None,
                    });
                }
            }
        }
    }

    // Approvals whose holder the live pass could not verify (its
    // stock schema is unavailable, or the holder drifted externally
    // since the strip) cannot be checked against the current owned
    // value. Never let such an approval disappear silently when a
    // new payload is persisted: carry it verbatim while the new
    // intent still binds every chord it removed under OverrideOs,
    // otherwise block the release until an explicit Restore revokes
    // it.
    let mut blocked_holders: BTreeSet<String> = BTreeSet::new();
    for approval in current_approvals {
        if verified_keys.contains(&approval.holder) {
            continue;
        }
        let removed_physicals: Vec<PhysicalChord> = approval
            .removed
            .iter()
            .filter_map(|text| parse_physical_accelerator(text))
            .collect();
        let carry = target.conflict_mode == ConflictMode::OverrideOs
            && !removed_physicals.is_empty()
            && removed_physicals.len() == approval.removed.len()
            && removed_physicals
                .iter()
                .all(|physical| *physical != SUPER_L && by_physical.contains_key(physical));
        if carry {
            approvals.push(approval.clone());
            continue;
        }
        if !blocked_holders.insert(approval.holder.clone()) {
            continue;
        }
        let label = ForeignShortcutKey::parse_ledger_key(&approval.holder)
            .map(|holder| holder_label(&holder))
            .unwrap_or_else(|_| approval.holder.clone());
        let drifted = drifted_keys.contains(&approval.holder);
        let Some(physical) = removed_physicals.first() else {
            return Err(invalid(format!(
                "OmniTiler cannot release the saved approval for {label}{} because its saved approval records no recognisable chord. Run Restore first, then Apply again.",
                if drifted {
                    ", which changed outside OmniTiler"
                } else {
                    " in the live holder inventory"
                }
            )));
        };
        let (action, chord) = (
            approval.action,
            Chord {
                modifiers: role.unresolve(physical.modifiers),
                key: physical.key,
            },
        );
        blockers.push(HostConflict {
            action,
            chord,
            severity: ConflictSeverity::Blocker,
            remediation: HostConflictRemediation::RestoreFirst,
            holder_label: label.clone(),
            consequence: if drifted {
                format!(
                    "{label} changed outside OmniTiler, so its saved stripped binding will not be released silently. Run Restore first, then Apply again."
                )
            } else {
                format!(
                    "OmniTiler cannot check {label} in the live holder inventory, so its saved stripped binding will not be released silently. Run Restore first, then Apply again."
                )
            },
            safe_fallback: None,
            settings_uri: None,
        });
    }

    dedupe_conflicts(&mut blockers);
    Ok(PlanParts {
        mutations,
        blockers,
        approvals,
    })
}

fn format_blockers(target: &ResolvedKeymap) -> Vec<HostConflict> {
    let mut blockers = Vec::new();
    for (&action, chords) in &target.bindings {
        for &chord in chords {
            let physical = physical_of(target.primary_role, chord);
            if let Err(error) = format_physical_accelerator(physical) {
                blockers.push(HostConflict {
                    action,
                    chord,
                    severity: ConflictSeverity::Blocker,
                    remediation: HostConflictRemediation::ChangeBinding,
                    holder_label: "GNOME accelerator".to_owned(),
                    consequence: format!(
                        "OmniTiler cannot bind {chord} on GNOME: {error}. Choose a different binding."
                    ),
                    safe_fallback: None,
                    settings_uri: None,
                });
            }
        }
    }
    blockers
}

fn duplicate_blockers(target: &ResolvedKeymap) -> Vec<HostConflict> {
    detect_duplicates(target)
        .into_iter()
        .map(|duplicate| HostConflict {
            action: duplicate.second_action,
            chord: duplicate.chord,
            severity: ConflictSeverity::Blocker,
            remediation: HostConflictRemediation::ChangeBinding,
            holder_label: "OmniTiler keybindings".to_owned(),
            consequence: format!(
                "Duplicate binding: {} and {} both use this chord. Remove it from one action before applying.",
                duplicate.first_action.as_str(),
                duplicate.second_action.as_str()
            ),
            safe_fallback: None,
            settings_uri: None,
        })
        .collect()
}

fn explicit_map(
    overrides: &tiler_core::shortcuts::ShortcutOverrides,
    role: PrimaryModifierRole,
) -> BTreeMap<PhysicalChord, Vec<ActionId>> {
    let mut map: BTreeMap<PhysicalChord, Vec<ActionId>> = BTreeMap::new();
    for (&action, chords) in overrides {
        for &chord in chords {
            map.entry(physical_of(role, chord))
                .or_default()
                .push(action);
        }
    }
    map
}

// ---------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------

/// GNOME shortcut backend. Holds the own-schema store (GN3-resolved)
/// plus a system-default store for foreign stock schemas sharing the
/// same runner, per-child env overrides (empty in production), and
/// the ledger path.
pub struct GnomeShortcutBackend {
    store: GnomeSettingsStore,
    foreign_store: GnomeSettingsStore,
    env: Vec<(String, String)>,
    ledger_path: Option<PathBuf>,
}

struct Snapshot {
    inventory: BTreeMap<ForeignShortcutKey, Vec<String>>,
    own: BTreeMap<ActionId, Vec<String>>,
    payload_raw: String,
}

impl GnomeShortcutBackend {
    /// Production constructor over an already-resolved own store. The
    /// foreign store reuses its runner/program against the compiled
    /// system schemas, so stock holders stay reachable even when the
    /// extension schema directory is not consulted.
    #[must_use]
    pub(super) fn new(store: GnomeSettingsStore, ledger_path: Option<PathBuf>) -> Self {
        let foreign_store = GnomeSettingsStore::with_runner(
            store.runner.clone(),
            store.program.clone(),
            SchemaLocation::SystemDefault,
        );
        Self {
            store,
            foreign_store,
            env: Vec::new(),
            ledger_path,
        }
    }

    fn supported_actions(&self) -> Vec<ActionId> {
        let capabilities = HostPlatform::Gnome.capabilities();
        ActionId::ALL
            .into_iter()
            .filter(|action| capabilities.supports(*action))
            .collect()
    }

    fn open_ledger(&self) -> Result<LockedGnomeShortcutLedger, ShortcutBackendError> {
        let path = self
            .ledger_path
            .as_deref()
            .ok_or_else(|| invalid("no GNOME shortcut ledger path is derivable"))?;
        LockedGnomeShortcutLedger::open(path).map_err(ledger_backend)
    }

    fn ledger_entries(
        &self,
    ) -> Result<BTreeMap<String, PreimageEntry<Vec<String>>>, ShortcutBackendError> {
        let locked = self.open_ledger()?;
        Ok(locked.ledger().entries().clone())
    }

    fn read_payload_raw(&self, store: &GnomeSettingsStore) -> Result<String, ShortcutBackendError> {
        read_payload_raw_free(store, &self.env).map_err(backend)
    }

    fn write_payload_raw(&self, text: &str) -> Result<(), ShortcutBackendError> {
        self.store
            .run_with_env(
                vec![
                    "set".to_owned(),
                    GNOME_SCHEMA_ID.to_owned(),
                    SHORTCUT_BACKEND_STATE_KEY.to_owned(),
                    format!("'{}'", escape_gvariant_string(text)),
                ],
                &self.env,
            )
            .map_err(backend)?;
        let current = self.read_payload_raw(&self.store)?;
        if current == text {
            Ok(())
        } else {
            Err(backend(GnomeSettingsError::CommandFailed {
                detail: format!(
                    "gsettings reported success but {GNOME_SCHEMA_ID} {SHORTCUT_BACKEND_STATE_KEY} did not take the written value"
                ),
            }))
        }
    }

    fn load_persisted(&self) -> Result<Option<PersistedPayload>, ShortcutBackendError> {
        let raw = self.read_payload_raw(&self.store)?;
        parse_payload_opt(&raw)
    }

    fn build_inventory(
        &self,
    ) -> Result<BTreeMap<ForeignShortcutKey, Vec<String>>, ShortcutBackendError> {
        let output = self
            .foreign_store
            .run_with_env(vec!["list-schemas".to_owned()], &self.env)
            .map_err(backend)?;
        let available: BTreeSet<&str> = output
            .stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let mut inventory: BTreeMap<ForeignShortcutKey, Vec<String>> = BTreeMap::new();
        for &schema in &ALLOWLISTED_SCHEMAS {
            if !available.contains(schema) {
                continue;
            }
            let output = self
                .foreign_store
                .run_with_env(
                    vec!["list-recursively".to_owned(), schema.to_owned()],
                    &self.env,
                )
                .map_err(backend)?;
            for line in output.stdout.lines() {
                let mut parts = line.splitn(3, ' ');
                let (Some(line_schema), Some(key), Some(rest)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                if line_schema != schema {
                    continue;
                }
                let entries = match parse_strv_value(rest.trim()) {
                    Ok(entries) => entries,
                    // A vector-shaped value that does not parse is
                    // malformed stdout for an expected vector row:
                    // fail the inventory (probe reports incomplete)
                    // instead of silently skipping the holder.
                    Err(_) if rest.trim().starts_with('[') || rest.trim().starts_with("@as") => {
                        return Err(invalid(format!(
                            "malformed vector value for {schema} {key}"
                        )));
                    }
                    Err(_) => continue,
                };
                let Ok(holder) = ForeignShortcutKey::new(schema, key) else {
                    continue;
                };
                inventory.entry(holder).or_insert(entries);
            }
        }
        Ok(inventory)
    }

    fn own_values(&self) -> Result<BTreeMap<ActionId, Vec<String>>, ShortcutBackendError> {
        // One `list-recursively` over the own schema, parsed per line,
        // with every supported action key required (the
        // `read_all_raw` pattern) instead of one process launch per
        // action key.
        let output = self
            .store
            .run_with_env(
                vec!["list-recursively".to_owned(), GNOME_SCHEMA_ID.to_owned()],
                &self.env,
            )
            .map_err(backend)?;
        let mut raw_by_key: BTreeMap<&str, &str> = BTreeMap::new();
        for line in output.stdout.lines() {
            let mut parts = line.splitn(3, ' ');
            let (Some(line_schema), Some(key), Some(rest)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if line_schema == GNOME_SCHEMA_ID {
                raw_by_key.entry(key).or_insert(rest);
            }
        }
        let mut own = BTreeMap::new();
        for action in self.supported_actions() {
            let key = own_shortcut_key(action);
            let raw = raw_by_key.get(key.as_str()).ok_or_else(|| {
                invalid(format!(
                    "own schema {GNOME_SCHEMA_ID} is missing key {}",
                    key
                ))
            })?;
            let entries = parse_strv_value(raw.trim())
                .map_err(|error| invalid(format!("{GNOME_SCHEMA_ID} {}: {error}", key)))?;
            own.insert(action, entries);
        }
        Ok(own)
    }

    fn snapshot(&self) -> Result<Snapshot, ShortcutBackendError> {
        let inventory = self.build_inventory()?;
        let own = self.own_values()?;
        let payload_raw = self.read_payload_raw(&self.store)?;
        Ok(Snapshot {
            inventory,
            own,
            payload_raw,
        })
    }

    fn apply_digest(
        snapshot: &Snapshot,
        entries: &BTreeMap<String, PreimageEntry<Vec<String>>>,
    ) -> String {
        digest_parts(&[
            snapshot.payload_raw.as_bytes().to_vec(),
            own_bytes(&snapshot.own),
            inventory_bytes(&snapshot.inventory),
            ledger_bytes(entries),
        ])
    }

    fn restore_digest(
        payload_raw: &str,
        entries: &BTreeMap<String, PreimageEntry<Vec<String>>>,
        fresh: &BTreeMap<String, RestoreFresh>,
    ) -> String {
        let mut fresh_bytes = Vec::new();
        for (key, status) in fresh {
            push_lp(&mut fresh_bytes, key.as_bytes());
            match status {
                RestoreFresh::Read(values) => {
                    fresh_bytes.push(0);
                    push_list(&mut fresh_bytes, "fresh", values);
                }
                RestoreFresh::Unavailable => fresh_bytes.push(1),
            }
        }
        digest_parts(&[
            payload_raw.as_bytes().to_vec(),
            ledger_bytes(entries),
            fresh_bytes,
        ])
    }

    fn live_conflicts(
        &self,
        inventory: &BTreeMap<ForeignShortcutKey, Vec<String>>,
        candidates: &[(ActionId, Chord)],
        role: PrimaryModifierRole,
        mode: ConflictMode,
    ) -> Vec<HostConflict> {
        let index = holder_index(inventory);
        let mut conflicts = Vec::new();
        let mut seen: BTreeSet<(ActionId, Chord, String)> = BTreeSet::new();
        for &(action, chord) in candidates {
            let physical = physical_of(role, chord);
            let Some(holders) = index.get(&physical) else {
                continue;
            };
            for holder in holders {
                if seen.insert((action, chord, holder.ledger_key())) {
                    conflicts.push(host_conflict_for(action, chord, physical, holder, mode));
                }
            }
        }
        conflicts
    }

    fn resolve_intent(
        &self,
        intent: &ShortcutSettings,
        inventory: &BTreeMap<ForeignShortcutKey, Vec<String>>,
    ) -> Result<ResolvedKeymap, ShortcutBackendError> {
        let capabilities = HostPlatform::Gnome.capabilities();
        let mut candidates: Vec<(ActionId, Chord)> = Vec::new();
        for action in self.supported_actions() {
            for &chord in profile_defaults(intent.profile, action) {
                candidates.push((action, chord));
            }
            if let Some(overrides) = intent.overrides.get(&action) {
                for &chord in overrides {
                    candidates.push((action, chord));
                }
            }
        }
        let live = self.live_conflicts(
            inventory,
            &candidates,
            intent.primary_modifier,
            intent.conflict_mode,
        );
        resolve_keymap(&ResolveRequest {
            capabilities: &capabilities,
            profile: intent.profile,
            conflict_mode: intent.conflict_mode,
            primary_role: intent.primary_modifier,
            overrides: &intent.overrides,
            live_conflicts: &live,
            static_conflicts: HostPlatform::Gnome.static_conflicts(),
            reserved_fallback_targets: HostPlatform::Gnome.reserved_fallback_targets(),
        })
        .map_err(|error| invalid(error.to_string()))
    }

    fn parse_apply_token(token: &str) -> Result<(String, ShortcutSettings), ShortcutBackendError> {
        let (digest, rest) = token
            .split_once('\n')
            .ok_or_else(|| invalid("apply plan token is malformed"))?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("apply plan token is malformed"));
        }
        let parsed = parse_payload(rest)?;
        if !parsed.approvals.is_empty() {
            return Err(invalid("apply plan token is malformed"));
        }
        Ok((digest.to_owned(), parsed.intent))
    }
}

impl ShortcutHostBackend for GnomeShortcutBackend {
    fn capabilities(&self) -> tiler_core::shortcuts::ShortcutHostCapabilities {
        HostPlatform::Gnome.capabilities()
    }

    fn load_current(&self) -> Result<ShortcutSettings, ShortcutBackendError> {
        match self.load_persisted()? {
            Some(persisted) => Ok(persisted.intent),
            None => Ok(default_intent()),
        }
    }

    fn probe_conflicts(
        &self,
        resolved: &ResolvedKeymap,
    ) -> Result<ConflictReport, ShortcutBackendError> {
        let (inventory, complete, reason) = match self.build_inventory() {
            Ok(inventory) => (inventory, true, None),
            Err(error) => (BTreeMap::new(), false, Some(error.to_string())),
        };
        let mut conflicts = resolved.conflicts.clone();
        if complete {
            let index = holder_index(&inventory);
            for (&action, chords) in &resolved.bindings {
                for &chord in chords {
                    let physical = physical_of(resolved.primary_role, chord);
                    let Some(holders) = index.get(&physical) else {
                        continue;
                    };
                    for holder in holders {
                        let conflict = host_conflict_for(
                            action,
                            chord,
                            physical,
                            holder,
                            resolved.conflict_mode,
                        );
                        if !conflicts.contains(&conflict) {
                            conflicts.push(conflict);
                        }
                    }
                }
            }
        }
        let (active, ledger_complete, ledger_reason) = match self.ledger_entries() {
            Ok(entries) => (entries.len(), true, None),
            Err(error) => (
                0,
                false,
                Some(format!("shortcut ledger unavailable: {error}")),
            ),
        };
        Ok(ConflictReport {
            conflicts,
            probe_complete: complete && ledger_complete,
            unavailable_reason: reason.or(ledger_reason),
            active_host_overrides: active,
        })
    }

    fn plan_apply(&self, state: &ShortcutSettings) -> Result<ApplyPlan, ShortcutBackendError> {
        // Hold the ledger lock across the snapshot so the token's
        // inventory/ledger pair cannot tear against a cooperating
        // writer mid-preview.
        let locked = self.open_ledger()?;
        let snapshot = self.snapshot()?;
        let entries = locked.ledger().entries().clone();
        let persisted = parse_payload_opt(&snapshot.payload_raw)?;
        let current_approvals: &[Approval] =
            persisted.as_ref().map_or(&[], |p| p.approvals.as_slice());
        let target = self.resolve_intent(state, &snapshot.inventory)?;
        let explicit = explicit_map(&state.overrides, state.primary_modifier);
        let parts = compute_parts(
            &target,
            &explicit,
            &snapshot.inventory,
            &entries,
            current_approvals,
        )?;
        let mut blockers: Vec<HostConflict> = target.blockers().cloned().collect();
        blockers.extend(duplicate_blockers(&target));
        blockers.extend(format_blockers(&target));
        blockers.extend(parts.blockers);
        dedupe_conflicts(&mut blockers);
        let digest = Self::apply_digest(&snapshot, &entries);
        let token = format!("{digest}\n{}", encode_payload(state, &[]));
        Ok(ApplyPlan {
            token: SnapshotToken(token),
            target,
            requires_confirmation: !parts.mutations.is_empty(),
            host_mutations: parts.mutations,
            blockers,
        })
    }

    fn execute_apply(&self, plan: &ApplyPlan) -> Result<ApplyOutcome, ShortcutBackendError> {
        let (digest, intent) = Self::parse_apply_token(&plan.token.0)?;
        // Lock first, then read: a snapshot taken before the lock could
        // still match the token after another cooperating Apply has
        // rewritten the owned keys with the ledger unchanged.
        let mut locked = self.open_ledger()?;
        let snapshot = self.snapshot()?;
        let entries = locked.ledger().entries().clone();
        if Self::apply_digest(&snapshot, &entries) != digest {
            return Err(ShortcutBackendError::StaleSnapshot);
        }
        let persisted = parse_payload_opt(&snapshot.payload_raw)?;
        let current_approvals: &[Approval] =
            persisted.as_ref().map_or(&[], |p| p.approvals.as_slice());
        let recomputed = self.resolve_intent(&intent, &snapshot.inventory)?;
        if recomputed != plan.target {
            return Err(ShortcutBackendError::StaleSnapshot);
        }
        let explicit = explicit_map(&intent.overrides, intent.primary_modifier);
        let parts = compute_parts(
            &plan.target,
            &explicit,
            &snapshot.inventory,
            &entries,
            current_approvals,
        )?;
        let mut blockers: Vec<HostConflict> = plan.target.blockers().cloned().collect();
        blockers.extend(duplicate_blockers(&plan.target));
        blockers.extend(format_blockers(&plan.target));
        blockers.extend(parts.blockers.iter().cloned());
        dedupe_conflicts(&mut blockers);
        if let Some(first) = blockers.first() {
            return Err(invalid(format!(
                "cannot apply shortcuts: {}",
                first.consequence
            )));
        }
        if parts.mutations != plan.host_mutations {
            return Err(ShortcutBackendError::StaleSnapshot);
        }

        // Settle crash-pending entries whose intended value the host
        // already holds: the write landed, only settling was lost.
        // The snapshot inventory only nominates candidates; each is
        // re-read freshly here, immediately before settling, so a
        // change since the inventory read cannot be adopted. This
        // persists ledger state only, with no native write.
        for (key, entry) in &entries {
            let Some(intended) = entry.pending_intended() else {
                continue;
            };
            let holder = ForeignShortcutKey::parse_ledger_key(key)
                .map_err(|error| invalid(error.to_string()))?;
            let Some(current) = snapshot.inventory.get(&holder) else {
                continue;
            };
            if current != intended {
                continue;
            }
            let fresh = self
                .foreign_store
                .get_strv(holder.schema_id(), holder.key(), &self.env)
                .map_err(backend)?;
            locked
                .settle_pending_at_current(&holder, &fresh, &|| true)
                .map_err(ledger_backend)?;
        }

        let mut host_writes: usize = 0;
        let mut applied_actions: usize = 0;
        for mutation in &parts.mutations {
            let HostMutationKind::ClearForeign {
                holder_id,
                remaining_chords,
                ..
            } = mutation
            else {
                continue;
            };
            let holder = ForeignShortcutKey::parse_ledger_key(holder_id)
                .map_err(|error| invalid(error.to_string()))?;
            let expected = snapshot.inventory.get(&holder).cloned().unwrap_or_default();
            if expected == *remaining_chords {
                continue;
            }
            locked
                .apply_one(
                    &holder,
                    &expected,
                    remaining_chords,
                    &self.foreign_store,
                    &self.env,
                    &|| true,
                )
                .map_err(ledger_backend)?;
            host_writes += 1;
        }

        for action in self.supported_actions() {
            let mut desired: Vec<String> = Vec::new();
            for &chord in plan.target.chords(action) {
                let physical = physical_of(plan.target.primary_role, chord);
                desired.push(
                    format_physical_accelerator(physical)
                        .map_err(|error| invalid(error.to_string()))?,
                );
            }
            if snapshot.own.get(&action) != Some(&desired) {
                self.store
                    .set_strv_verified(
                        GNOME_SCHEMA_ID,
                        &own_shortcut_key(action),
                        &desired,
                        &self.env,
                    )
                    .map_err(backend)?;
                host_writes += 1;
                applied_actions += 1;
            }
        }

        let new_payload = encode_payload(&intent, &parts.approvals);
        if new_payload != snapshot.payload_raw {
            self.write_payload_raw(&new_payload)?;
            host_writes += 1;
        }

        let summary = if host_writes == 0 {
            "Shortcuts already applied; nothing to change.".to_owned()
        } else if parts.mutations.is_empty() {
            format!("Applied shortcuts; updated {applied_actions} action(s).")
        } else {
            format!(
                "Applied shortcuts; cleared {} host binding(s) and updated {applied_actions} action(s).",
                parts.mutations.len()
            )
        };
        Ok(ApplyOutcome {
            applied_actions,
            host_writes,
            summary,
        })
    }

    fn plan_restore(&self) -> Result<RestorePlan, ShortcutBackendError> {
        let locked = self.open_ledger()?;
        let entries = locked.ledger().entries().clone();
        let payload_raw = self.read_payload_raw(&self.store)?;
        // Validate the saved payload in the preview itself, so a
        // corrupt payload fails here instead of minting a preview
        // that execute would refuse.
        let persisted = parse_payload_opt(&payload_raw)?;
        let mut fresh: BTreeMap<String, RestoreFresh> = BTreeMap::new();
        let mut preview_entries = Vec::new();
        let mut preserved = Vec::new();
        for key in entries.keys() {
            let holder = ForeignShortcutKey::parse_ledger_key(key)
                .map_err(|error| invalid(error.to_string()))?;
            let current = match self.foreign_store.get_strv(
                holder.schema_id(),
                holder.key(),
                &self.env,
            ) {
                Ok(current) => current,
                // Invalid values (and corrupt payloads, above) stay
                // fail-closed; only availability failures become the
                // typed unreadable status.
                Err(error @ GnomeSettingsError::InvalidValue { .. }) => {
                    return Err(backend(error));
                }
                Err(error) => {
                    preserved.push(format!(
                        "{} could not be read ({error}); its current value will be preserved and its restore entry kept",
                        holder_label(&holder)
                    ));
                    fresh.insert(key.clone(), RestoreFresh::Unavailable);
                    continue;
                }
            };
            let plan = locked.ledger().plan_restore(key, &current);
            fresh.insert(key.clone(), RestoreFresh::Read(current));
            match plan {
                Some(RestorePlanEntry::RestoreOriginal(original)) => {
                    preview_entries.push(RestoreEntryPreview(format!(
                        "Restore {} to {}",
                        holder_label(&holder),
                        super::gnome_shortcuts::format_strv_value(original)
                    )));
                }
                Some(RestorePlanEntry::AlreadyRestored) => {
                    preview_entries.push(RestoreEntryPreview(format!(
                        "{} already holds its original value; its restore entry will be dropped",
                        holder_label(&holder)
                    )));
                }
                Some(RestorePlanEntry::Preserve) | None => {
                    preserved.push(format!(
                        "{} changed outside OmniTiler; its current value will be preserved and its restore entry kept",
                        holder_label(&holder)
                    ));
                }
            }
        }
        // Revocation is independent of foreign writes and ledger cleanup.
        // Show it even if the holder will be preserved or has no preimage.
        if let Some(persisted) = &persisted {
            for approval in &persisted.approvals {
                let holder = ForeignShortcutKey::parse_ledger_key(&approval.holder)
                    .map_err(|error| invalid(error.to_string()))?;
                preview_entries.push(RestoreEntryPreview(format!(
                    "Revoke saved shortcut approval for {}",
                    holder_label(&holder)
                )));
            }
        }
        let token = Self::restore_digest(&payload_raw, &entries, &fresh);
        Ok(RestorePlan {
            token: SnapshotToken(token),
            entries: preview_entries,
            preserved_external_edits: preserved,
        })
    }

    fn execute_restore(&self, plan: &RestorePlan) -> Result<ApplyOutcome, ShortcutBackendError> {
        let mut locked = self.open_ledger()?;
        let entries = locked.ledger().entries().clone();
        let payload_raw = self.read_payload_raw(&self.store)?;
        // Fail closed on a corrupt payload before touching the host.
        let persisted = parse_payload_opt(&payload_raw)?;
        let mut fresh: BTreeMap<String, RestoreFresh> = BTreeMap::new();
        let mut unreadable_keys: Vec<String> = Vec::new();
        for key in entries.keys() {
            let holder = ForeignShortcutKey::parse_ledger_key(key)
                .map_err(|error| invalid(error.to_string()))?;
            match self
                .foreign_store
                .get_strv(holder.schema_id(), holder.key(), &self.env)
            {
                Ok(current) => {
                    fresh.insert(key.clone(), RestoreFresh::Read(current));
                }
                Err(error @ GnomeSettingsError::InvalidValue { .. }) => {
                    return Err(backend(error));
                }
                Err(_) => {
                    unreadable_keys.push(key.clone());
                    fresh.insert(key.clone(), RestoreFresh::Unavailable);
                }
            }
        }
        if Self::restore_digest(&payload_raw, &entries, &fresh) != plan.token.0 {
            return Err(ShortcutBackendError::StaleSnapshot);
        }
        // Revoke approvals before the foreign restore: a partial
        // restore failure must not leave a delayed reapply able to
        // resurrect rows this Restore already returned to their
        // originals.
        let mut host_writes = 0;
        let mut revoked = false;
        if let Some(persisted) = &persisted
            && !persisted.approvals.is_empty()
        {
            self.write_payload_raw(&encode_payload(&persisted.intent, &[]))?;
            host_writes += 1;
            revoked = true;
        }
        // Sweep only the holders readable at the digest recheck.
        // A holder matched as unavailable stays excluded even if it
        // becomes readable again before the sweep: the preview
        // promised to preserve it and keep its entry, and a later
        // Restore can then handle it on a fresh preview.
        let readable_keys: Vec<String> = entries
            .keys()
            .filter(|key| !unreadable_keys.contains(key))
            .cloned()
            .collect();
        let outcome: RestoreAllOutcome = locked
            .restore_selected(&readable_keys, &self.foreign_store, &self.env, &|| true)
            .map_err(ledger_backend)?;
        host_writes += outcome.restored.len();
        let summary = if outcome.is_empty() && !revoked && unreadable_keys.is_empty() {
            "Nothing to restore.".to_owned()
        } else if revoked && outcome.is_empty() && unreadable_keys.is_empty() {
            "Revoked saved shortcut approvals; nothing else to restore.".to_owned()
        } else {
            let mut summary = if unreadable_keys.is_empty() {
                format!(
                    "Restored {} host binding(s); preserved {} external edit(s).",
                    outcome.restored.len(),
                    outcome.preserved.len()
                )
            } else {
                format!(
                    "Restored {} host binding(s); preserved {} external edit(s); {} unreadable holder(s) kept for later restore.",
                    outcome.restored.len(),
                    outcome.preserved.len(),
                    unreadable_keys.len()
                )
            };
            if revoked {
                summary.push_str(" Saved shortcut approvals were revoked.");
            }
            summary
        };
        Ok(ApplyOutcome {
            applied_actions: outcome.restored.len() + outcome.already_restored.len(),
            host_writes,
            summary,
        })
    }

    fn restore_all_for_uninstall(&self) -> Result<ApplyOutcome, ShortcutBackendError> {
        let mut locked = self.open_ledger()?;
        if locked.is_empty() {
            // Nothing foreign is owned. Still revoke saved approvals
            // when the own schema is readable; when it is already gone
            // the approvals are moot and the empty ledger decides.
            match self.load_persisted() {
                Ok(Some(persisted)) if !persisted.approvals.is_empty() => {
                    self.write_payload_raw(&encode_payload(&persisted.intent, &[]))?;
                    return Ok(ApplyOutcome {
                        applied_actions: 0,
                        host_writes: 1,
                        summary: "Revoked saved shortcut approvals; nothing to restore.".to_owned(),
                    });
                }
                _ => {
                    return Ok(ApplyOutcome {
                        applied_actions: 0,
                        host_writes: 0,
                        summary: "Nothing to restore.".to_owned(),
                    });
                }
            }
        }
        // Revoke before restoring, as in explicit Restore, so a
        // partial failure cannot leave approvals able to re-arm.
        // Missing or corrupt own state must not block the restore:
        // the valid non-empty ledger decides, and approvals are
        // revoked only when the own payload is readable.
        let mut host_writes = 0;
        let mut revoked = false;
        if let Ok(Some(persisted)) = self.load_persisted()
            && !persisted.approvals.is_empty()
        {
            self.write_payload_raw(&encode_payload(&persisted.intent, &[]))?;
            host_writes += 1;
            revoked = true;
        }
        let outcome = locked
            .restore_all(&self.foreign_store, &self.env, &|| true)
            .map_err(ledger_backend)?;
        host_writes += outcome.restored.len();
        let mut summary = format!(
            "Restored {} host binding(s); preserved {} external edit(s).",
            outcome.restored.len(),
            outcome.preserved.len()
        );
        if revoked {
            summary.push_str(" Saved shortcut approvals were revoked.");
        }
        Ok(ApplyOutcome {
            applied_actions: outcome.restored.len() + outcome.already_restored.len(),
            host_writes,
            summary,
        })
    }
}
