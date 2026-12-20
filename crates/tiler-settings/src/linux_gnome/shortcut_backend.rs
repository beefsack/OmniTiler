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
//!   `<Super>l`. Unknown, ambiguous (digit/uppercase keysyms) and
//!   padded entries stay verbatim — the TS binder's grab probe reports
//!   the real conflict at bind time instead.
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
//!   holder is likewise a Restore-first blocker.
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
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tiler_core::shortcuts::{
    ActionId, Chord, ConflictMode, ConflictReport, ConflictSeverity, HostConflict, KeyCode,
    PhysicalChord, PhysicalModifiers, PrimaryModifierRole, ResolveRequest, ResolvedKeymap,
    ShortcutProfile, StaticConflictRule, detect_duplicates, profile_defaults, resolve_keymap,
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
    ShortcutLedgerError, production_settings_store,
};
use super::{
    CommandRunner, DBusExtensionInfoResolver, GNOME_SCHEMA_ID, GnomeEnv, GnomeSettingsError,
    GnomeSettingsStore, ProcessRunner, ResolveFailure, SchemaLocation, escape_gvariant_string,
    parse_gvariant_string, resolve_schema_location_gated,
};

/// Own-schema key carrying the persisted intent + approvals payload.
pub const SHORTCUT_BACKEND_STATE_KEY: &str = "shortcut-backend-state";

const PAYLOAD_VERSION: u32 = 1;
const MAX_PAYLOAD_BYTES: usize = 256 * 1024;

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
// Persisted payload: private versioned JSON document in the one
// own-schema `s` key. Canonical string tokens for intent, action and
// chords; exact holder vectors as JSON string arrays. Unknown or
// missing fields refuse at point of use; a corrupt own payload is
// never repaired or guessed at.
// ---------------------------------------------------------------------------

/// One approved strip: the exact holder values before and after the
/// approved removal, plus the causing action and removed entries.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Approval {
    holder: String,
    action: ActionId,
    removed: Vec<String>,
    before: Vec<String>,
    after: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PersistedPayload {
    intent: ShortcutSettings,
    approvals: Vec<Approval>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PayloadWireV1 {
    version: u32,
    profile: String,
    conflict_mode: String,
    primary_modifier: String,
    overrides: Vec<OverrideWireV1>,
    approvals: Vec<ApprovalWireV1>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideWireV1 {
    action: String,
    chords: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalWireV1 {
    holder: String,
    action: String,
    removed: Vec<String>,
    before: Vec<String>,
    after: Vec<String>,
}

fn encode_payload(intent: &ShortcutSettings, approvals: &[Approval]) -> String {
    let wire = PayloadWireV1 {
        version: PAYLOAD_VERSION,
        profile: intent.profile.as_str().to_owned(),
        conflict_mode: intent.conflict_mode.as_str().to_owned(),
        primary_modifier: intent.primary_modifier.as_str().to_owned(),
        overrides: intent
            .overrides
            .iter()
            .map(|(action, chords)| OverrideWireV1 {
                action: action.as_str().to_owned(),
                chords: chords
                    .iter()
                    .map(|chord| chord.format_canonical())
                    .collect(),
            })
            .collect(),
        approvals: approvals
            .iter()
            .map(|approval| ApprovalWireV1 {
                holder: approval.holder.clone(),
                action: approval.action.as_str().to_owned(),
                removed: approval.removed.clone(),
                before: approval.before.clone(),
                after: approval.after.clone(),
            })
            .collect(),
    };
    serde_json::to_string(&wire).expect("shortcut backend payload wire serializes")
}

fn parse_payload(text: &str) -> Result<PersistedPayload, ShortcutBackendError> {
    let bad = |detail: String| invalid(format!("shortcut backend state is corrupt: {detail}"));
    if text.len() > MAX_PAYLOAD_BYTES {
        return Err(bad("payload exceeds size bound".to_owned()));
    }
    let wire: PayloadWireV1 =
        serde_json::from_str(text).map_err(|error| bad(format!("invalid document: {error}")))?;
    if wire.version != PAYLOAD_VERSION {
        return Err(bad(format!("unknown version {}", wire.version)));
    }
    let profile = ShortcutProfile::parse(&wire.profile)
        .ok_or_else(|| bad(format!("unknown profile {:?}", wire.profile)))?;
    let conflict_mode = ConflictMode::parse(&wire.conflict_mode)
        .ok_or_else(|| bad(format!("unknown conflict mode {:?}", wire.conflict_mode)))?;
    let primary_modifier = PrimaryModifierRole::parse(&wire.primary_modifier)
        .map_err(|error| bad(error.to_string()))?;
    let mut overrides = tiler_core::shortcuts::ShortcutOverrides::new();
    for entry in &wire.overrides {
        let action = ActionId::parse(&entry.action)
            .ok_or_else(|| bad(format!("unknown action {:?}", entry.action)))?;
        if overrides.contains_key(&action) {
            return Err(bad(format!("duplicate override for {}", action.as_str())));
        }
        let mut chords = Vec::with_capacity(entry.chords.len());
        for token in &entry.chords {
            chords.push(Chord::parse(token).map_err(|error| bad(error.to_string()))?);
        }
        overrides.insert(action, chords);
    }
    let mut approvals = Vec::with_capacity(wire.approvals.len());
    for entry in &wire.approvals {
        ForeignShortcutKey::parse_ledger_key(&entry.holder)
            .map_err(|error| bad(error.to_string()))?;
        let action = ActionId::parse(&entry.action)
            .ok_or_else(|| bad(format!("unknown action {:?}", entry.action)))?;
        approvals.push(Approval {
            holder: entry.holder.clone(),
            action,
            removed: entry.removed.clone(),
            before: entry.before.clone(),
            after: entry.after.clone(),
        });
    }
    if conflict_mode == ConflictMode::KeepOs && !approvals.is_empty() {
        return Err(bad(
            "approvals present under keep-os; only override-os may strip".to_owned(),
        ));
    }
    Ok(PersistedPayload {
        intent: ShortcutSettings {
            profile,
            conflict_mode,
            primary_modifier,
            overrides,
        },
        approvals,
    })
}

fn parse_payload_opt(raw: &str) -> Result<Option<PersistedPayload>, ShortcutBackendError> {
    if raw.is_empty() {
        Ok(None)
    } else {
        Ok(Some(parse_payload(raw)?))
    }
}

fn default_intent() -> ShortcutSettings {
    ShortcutSettings {
        profile: ShortcutProfile::default(),
        conflict_mode: ConflictMode::default(),
        primary_modifier: HostPlatform::Gnome.capabilities().default_primary_role,
        overrides: tiler_core::shortcuts::ShortcutOverrides::new(),
    }
}

// ---------------------------------------------------------------------------
// Snapshot digests
// ---------------------------------------------------------------------------

fn push_lp(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    buf.extend_from_slice(bytes);
}

fn push_list(buf: &mut Vec<u8>, label: &str, entries: &[String]) {
    push_lp(buf, label.as_bytes());
    buf.extend_from_slice(&(entries.len() as u64).to_le_bytes());
    for entry in entries {
        push_lp(buf, entry.as_bytes());
    }
}

fn digest_parts(parts: &[Vec<u8>]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Typed status of one ledger holder's fresh read for the restore
/// digest. `Unavailable` is a distinct digest state, never a
/// sentinel holder value: a holder unreadable at preview and at
/// execute's digest recheck keeps the token valid and is excluded
/// from the explicit sweep, while a holder that becomes readable
/// with any value fences the preview stale.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RestoreFresh {
    Read(Vec<String>),
    Unavailable,
}

fn inventory_bytes(inventory: &BTreeMap<ForeignShortcutKey, Vec<String>>) -> Vec<u8> {
    let mut buf = Vec::new();
    for (holder, entries) in inventory {
        push_lp(&mut buf, holder.ledger_key().as_bytes());
        push_list(&mut buf, "entries", entries);
    }
    buf
}

fn own_bytes(own: &BTreeMap<ActionId, Vec<String>>) -> Vec<u8> {
    let mut buf = Vec::new();
    for (action, entries) in own {
        push_lp(&mut buf, action.as_str().as_bytes());
        push_list(&mut buf, "entries", entries);
    }
    buf
}

fn ledger_bytes(entries: &BTreeMap<String, PreimageEntry<Vec<String>>>) -> Vec<u8> {
    let mut buf = Vec::new();
    for (key, entry) in entries {
        push_lp(&mut buf, key.as_bytes());
        push_list(&mut buf, "original", entry.original());
        if let Some(applied) = entry.applied() {
            buf.push(0);
            push_list(&mut buf, "applied", applied);
        } else {
            buf.push(1);
            if let Some(before) = entry.pending_before() {
                push_list(&mut buf, "before", before);
            }
            if let Some(intended) = entry.pending_intended() {
                push_list(&mut buf, "intended", intended);
            }
        }
    }
    buf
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
                        holder_label: holder_label(holder),
                        consequence: format!(
                            "Keep OS is on, so OmniTiler will not clear {} from {} for this custom binding. Turn on Override OS, run Restore first, or choose another chord.",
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
        // approvals always count: they enforce one explicit Restore
        // revocation before a release, including over a drifted
        // entry and in the no-entry post-disable state.
        let entry_owns_current = entry.is_none() || entry_owned.contains(&current);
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
        if let Some(list) = approvals_by_holder.get(&ledger_key) {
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
                    blockers.push(HostConflict {
                        action,
                        chord,
                        severity: ConflictSeverity::Blocker,
                        holder_label: holder_label(holder),
                        consequence: format!(
                            "{} changed outside OmniTiler and OmniTiler will not overwrite it. Choose a different chord, or return the holder to its earlier value, then Apply again.",
                            holder_label(holder)
                        ),
                        safe_fallback: None,
                        settings_uri: None,
                    });
                }
            }
        }
    }

    // Approvals whose holder is absent from the live inventory (its
    // stock schema is not available) cannot be checked against a
    // current value. Never let such an approval disappear silently
    // when a new payload is persisted: carry it verbatim while the
    // new intent still binds every chord it removed under
    // OverrideOs, otherwise block the release until an explicit
    // Restore revokes it.
    let inventory_keys: BTreeSet<String> =
        inventory.keys().map(|holder| holder.ledger_key()).collect();
    let mut blocked_holders: BTreeSet<String> = BTreeSet::new();
    for approval in current_approvals {
        if inventory_keys.contains(&approval.holder) {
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
        let Some(physical) = removed_physicals.first() else {
            return Err(invalid(format!(
                "OmniTiler cannot check {label} in the live holder inventory and its saved approval records no recognisable chord, so it cannot be released here. Run Restore first, then Apply again."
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
            holder_label: label.clone(),
            consequence: format!(
                "OmniTiler cannot check {label} in the live holder inventory, so its saved stripped binding will not be released silently. Run Restore first, then Apply again."
            ),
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
            let raw = raw_by_key.get(action.as_str()).ok_or_else(|| {
                invalid(format!(
                    "own schema {GNOME_SCHEMA_ID} is missing key {}",
                    action.as_str()
                ))
            })?;
            let entries = parse_strv_value(raw.trim()).map_err(|error| {
                invalid(format!("{GNOME_SCHEMA_ID} {}: {error}", action.as_str()))
            })?;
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
                    .set_strv_verified(GNOME_SCHEMA_ID, action.as_str(), &desired, &self.env)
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
        // Approval-only state (for example after disable returned the
        // holders to their originals and dropped the ledger entries):
        // the preview must still offer the explicit Restore that
        // revokes the saved approvals, with no foreign read needed.
        if let Some(persisted) = &persisted {
            for approval in &persisted.approvals {
                if entries.contains_key(&approval.holder) {
                    continue;
                }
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
        if let Ok(Some(persisted)) = self.load_persisted()
            && !persisted.approvals.is_empty()
        {
            self.write_payload_raw(&encode_payload(&persisted.intent, &[]))?;
            host_writes += 1;
        }
        let outcome = locked
            .restore_all(&self.foreign_store, &self.env, &|| true)
            .map_err(ledger_backend)?;
        host_writes += outcome.restored.len();
        Ok(ApplyOutcome {
            applied_actions: outcome.restored.len() + outcome.already_restored.len(),
            host_writes,
            summary: format!(
                "Restored {} host binding(s); preserved {} external edit(s).",
                outcome.restored.len(),
                outcome.preserved.len()
            ),
        })
    }
}

// ---------------------------------------------------------------------------
// Re-apply saved approvals after automatic restore on disable/login
// ---------------------------------------------------------------------------

/// Outcome of [`reapply_shortcuts_at_fenced`]. Ledger keys are listed in
/// approval order; drifted holders are preserved untouched.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReapplyOutcome {
    pub applied: Vec<String>,
    pub already_applied: Vec<String>,
    pub preserved_drift: Vec<String>,
}

fn read_payload_raw_free(
    store: &GnomeSettingsStore,
    env: &[(String, String)],
) -> Result<String, GnomeSettingsError> {
    let output = store.run_with_env(
        vec![
            "get".to_owned(),
            GNOME_SCHEMA_ID.to_owned(),
            SHORTCUT_BACKEND_STATE_KEY.to_owned(),
        ],
        env,
    )?;
    parse_gvariant_string(output.stdout.trim())
        .map_err(|detail| GnomeSettingsError::InvalidValue { detail })
}

/// Verify every saved approval is a minimal removal of known chords:
/// each removed entry recognises to a physical chord the persisted
/// intent actually binds (never `<Super>l`), and `after` is exactly
/// `before` with precisely those entries removed, in order.
fn verify_approvals(parsed: &PersistedPayload) -> Result<(), ShortcutLedgerError> {
    let invalid = |detail: String| {
        ShortcutLedgerError::Settings(GnomeSettingsError::InvalidValue {
            detail: format!("saved shortcut approval is invalid: {detail}"),
        })
    };
    let intent = &parsed.intent;
    let capabilities = HostPlatform::Gnome.capabilities();
    let target = resolve_keymap(&ResolveRequest {
        capabilities: &capabilities,
        profile: intent.profile,
        conflict_mode: intent.conflict_mode,
        primary_role: intent.primary_modifier,
        overrides: &intent.overrides,
        live_conflicts: &[],
        static_conflicts: HostPlatform::Gnome.static_conflicts(),
        reserved_fallback_targets: HostPlatform::Gnome.reserved_fallback_targets(),
    })
    .map_err(|error| invalid(error.to_string()))?;
    let known: BTreeSet<PhysicalChord> = target
        .bindings
        .values()
        .flatten()
        .map(|chord| physical_of(intent.primary_modifier, *chord))
        .collect();
    for approval in &parsed.approvals {
        if approval.removed.is_empty() {
            return Err(invalid(format!(
                "approval for {} removes nothing",
                approval.holder
            )));
        }
        let mut removed_physicals: BTreeSet<PhysicalChord> = BTreeSet::new();
        for text in &approval.removed {
            let physical = parse_physical_accelerator(text).ok_or_else(|| {
                invalid(format!(
                    "approval for {} removes unrecognised entry {text:?}",
                    approval.holder
                ))
            })?;
            if physical == SUPER_L {
                return Err(invalid(format!(
                    "approval for {} removes the protected lock chord",
                    approval.holder
                )));
            }
            if !known.contains(&physical) {
                return Err(invalid(format!(
                    "approval for {} removes {} which the saved intent does not bind",
                    approval.holder,
                    accel_display(physical)
                )));
            }
            removed_physicals.insert(physical);
        }
        let expected_removed: Vec<String> = approval
            .before
            .iter()
            .filter(|e| {
                parse_physical_accelerator(e).is_some_and(|p| removed_physicals.contains(&p))
            })
            .cloned()
            .collect();
        if expected_removed != approval.removed {
            return Err(invalid(format!(
                "approval for {} does not remove exactly its saved entries",
                approval.holder
            )));
        }
        let stripped: Vec<String> = approval
            .before
            .iter()
            .filter(|e| {
                !parse_physical_accelerator(e).is_some_and(|p| removed_physicals.contains(&p))
            })
            .cloned()
            .collect();
        if stripped != approval.after {
            return Err(invalid(format!(
                "approval for {} is not the exact strip of its saved before value",
                approval.holder
            )));
        }
    }
    Ok(())
}

fn parse_saved_payload(raw: &str) -> Result<Option<PersistedPayload>, ShortcutLedgerError> {
    if raw.is_empty() {
        return Ok(None);
    }
    parse_payload(raw).map(Some).map_err(|error| match error {
        ShortcutBackendError::Backend(inner) => {
            ShortcutLedgerError::Settings(GnomeSettingsError::InvalidValue {
                detail: inner.to_string(),
            })
        }
        ShortcutBackendError::StaleSnapshot => {
            ShortcutLedgerError::Settings(GnomeSettingsError::InvalidValue {
                detail: "stale snapshot".to_owned(),
            })
        }
    })
}

fn reapply_with(
    path: &Path,
    own_store: &GnomeSettingsStore,
    foreign_store: &GnomeSettingsStore,
    env: &[(String, String)],
    gate: &dyn Fn() -> bool,
) -> Result<ReapplyOutcome, ShortcutLedgerError> {
    reapply_inner(path, own_store, foreign_store, env, gate, &|| {})
}

/// `between_lock_and_reread` is a deterministic test seam for the race
/// where an explicit Restore revokes the approvals while this call
/// waits on the ledger lock; production passes a no-op.
fn reapply_inner(
    path: &Path,
    own_store: &GnomeSettingsStore,
    foreign_store: &GnomeSettingsStore,
    env: &[(String, String)],
    gate: &dyn Fn() -> bool,
    between_lock_and_reread: &dyn Fn(),
) -> Result<ReapplyOutcome, ShortcutLedgerError> {
    // Cheap pre-read only to skip the lock entirely when there is
    // plainly nothing approved. The authoritative read happens again
    // under the lock below. The gate is consulted before this read
    // and before every later blocking step, so an already-superseded
    // caller performs no I/O at all and a caller superseded between
    // steps stops before the next one. Inside `apply_one` the gate
    // also runs before the durable prepare and before the dispatch
    // reread; only the already-dispatched set, its read-back
    // verification, and `record_applied` stay together, because the
    // prepared preimage must always be able to complete (or be
    // rolled back) the write it guards.
    if !gate() {
        return Err(ShortcutLedgerError::OwnershipRefused);
    }
    let pre_raw = read_payload_raw_free(own_store, env)?;
    let Some(pre) = parse_saved_payload(&pre_raw)? else {
        return Ok(ReapplyOutcome::default());
    };
    if pre.approvals.is_empty() {
        return Ok(ReapplyOutcome::default());
    }
    // There is deliberately no empty-ledger shortcut here: an
    // unlocked disable can leave an empty ledger beside saved
    // approvals that still must be re-applied.
    if !gate() {
        return Err(ShortcutLedgerError::OwnershipRefused);
    }
    let mut locked = LockedGnomeShortcutLedger::open(path)?;
    if !gate() {
        return Err(ShortcutLedgerError::OwnershipRefused);
    }
    between_lock_and_reread();
    if !gate() {
        return Err(ShortcutLedgerError::OwnershipRefused);
    }
    let raw = read_payload_raw_free(own_store, env)?;
    let Some(parsed) = parse_saved_payload(&raw)? else {
        return Ok(ReapplyOutcome::default());
    };
    if parsed.approvals.is_empty() {
        return Ok(ReapplyOutcome::default());
    }
    verify_approvals(&parsed)?;
    let mut outcome = ReapplyOutcome::default();
    for approval in &parsed.approvals {
        if !gate() {
            return Err(ShortcutLedgerError::OwnershipRefused);
        }
        let holder = ForeignShortcutKey::parse_ledger_key(&approval.holder)?;
        let fresh = foreign_store.get_strv(holder.schema_id(), holder.key(), env)?;
        if fresh == approval.after {
            // Already stripped: never adopt the stripped value as a
            // no-op preimage. A pending entry at exactly this value
            // settles in place, with no native write. The gate is
            // re-checked immediately before that ledger write inside
            // `settle_pending_at_current`.
            locked.settle_pending_at_current(&holder, &fresh, gate)?;
            outcome.already_applied.push(approval.holder.clone());
        } else if fresh == approval.before {
            // The only writable case: the host holds exactly the saved
            // before value, and an existing ledger entry (pending
            // before/intended handling under the same proof) owns it.
            let owns_before = match locked.ledger().get(&approval.holder) {
                Some(entry) => owned_values(entry).contains(&&fresh),
                None => true,
            };
            if owns_before {
                locked.apply_one(&holder, &fresh, &approval.after, foreign_store, env, gate)?;
                outcome.applied.push(approval.holder.clone());
            } else {
                outcome.preserved_drift.push(approval.holder.clone());
            }
        } else {
            outcome.preserved_drift.push(approval.holder.clone());
        }
    }
    Ok(outcome)
}

/// Re-apply the exact strip pairs approved by the last successful
/// explicit Apply, after automatic restore on disable/login returned
/// the holders to their originals. Resolves the GN3 own schema via
/// the gated parent seam to read the saved approvals, then opens the
/// ledger at `path` under lock. The gate (which already includes
/// receipt currency and fence supersession) is consulted before the
/// D-Bus discovery, before each schema candidate probe, before the
/// payload pre-read and reread, before the ledger open, and before
/// every per-holder foreign read and ledger transition, so a stale
/// or superseded caller stops before the next blocking step. The
/// approvals are re-read authoritatively under the lock, so a revoke
/// that landed while waiting on the lock wins. Only the exact saved
/// `before` value is written (to `after`, through the ledger);
/// `after` is already applied and is never adopted as a no-op
/// preimage; anything else is external drift and is preserved. With
/// no saved approvals a pre-read returns an empty outcome without
/// opening the ledger or touching foreign state. Inside
/// `apply_one` the gate runs before the durable prepare and before
/// the dispatch reread; only the already-dispatched set, its
/// verification, and `record_applied` complete without an
/// intervening gate check.
pub fn reapply_shortcuts_at_fenced(
    path: &Path,
    gate: &dyn Fn() -> bool,
) -> Result<ReapplyOutcome, ShortcutLedgerError> {
    let runner: Arc<dyn CommandRunner> = Arc::new(ProcessRunner);
    let mut env = GnomeEnv::from_process();
    if env.schemadir_override.is_none() && env.extension_schemas_dir.is_none() {
        match DBusExtensionInfoResolver.extension_path_gated(gate) {
            Ok(Some(dir)) => {
                env.extension_schemas_dir = Some(dir.join("schemas"));
            }
            Ok(None) => {}
            Err(()) => return Err(ShortcutLedgerError::OwnershipRefused),
        }
    }
    if !gate() {
        return Err(ShortcutLedgerError::OwnershipRefused);
    }
    let location = match resolve_schema_location_gated(&env, &*runner, "gsettings", gate) {
        Ok(location) => location,
        Err(ResolveFailure::GateClosed) => {
            return Err(ShortcutLedgerError::OwnershipRefused);
        }
        Err(ResolveFailure::SchemaMissing(error)) => {
            return Err(ShortcutLedgerError::Settings(error));
        }
    };
    let own_store = GnomeSettingsStore::with_runner(runner, "gsettings", location);
    let foreign_store = production_settings_store();
    reapply_with(path, &own_store, &foreign_store, &[], gate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_gnome::CommandOutput;
    use std::sync::Mutex as StdMutex;
    use tiler_core::shortcuts::ShortcutOverrides;

    const WM: &str = "org.gnome.desktop.wm.keybindings";
    const MUTTER: &str = "org.gnome.mutter.keybindings";
    const SHELL: &str = "org.gnome.shell.keybindings";
    const TILING: &str = "org.gnome.shell.extensions.tiling-assistant";

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[derive(Default)]
    struct FakeRunner {
        values: StdMutex<BTreeMap<(String, String), Vec<String>>>,
        scalars: StdMutex<BTreeMap<(String, String), String>>,
        avail: StdMutex<Vec<String>>,
        raw_extra: StdMutex<Vec<(String, String, String)>>,
        calls: StdMutex<Vec<String>>,
        fail_gets: StdMutex<BTreeSet<(String, String)>>,
        fail_get_counts: StdMutex<BTreeMap<(String, String), usize>>,
        invalid_gets: StdMutex<BTreeSet<(String, String)>>,
        set_events: StdMutex<Vec<String>>,
    }

    impl FakeRunner {
        fn seeded() -> Arc<Self> {
            let fake = Arc::new(Self::default());
            fake.scalars.lock().expect("scalars").insert(
                (
                    GNOME_SCHEMA_ID.to_owned(),
                    SHORTCUT_BACKEND_STATE_KEY.to_owned(),
                ),
                String::new(),
            );
            *fake.avail.lock().expect("avail") = vec![
                MUTTER.to_owned(),
                WM.to_owned(),
                SHELL.to_owned(),
                TILING.to_owned(),
            ];
            fake.plant(WM, "minimize", &["<Super>h", "mystery-entry", "<Super>2"]);
            fake.plant(MUTTER, "switch-windows", &["<Alt>Tab", "<Super>j"]);
            fake.plant(SHELL, "message-tray", &["<Super>v"]);
            fake.plant(TILING, "foo", &["<Super>h"]);
            fake.raw_extra.lock().expect("raw").push((
                MUTTER.to_owned(),
                "dynamic-workspaces".to_owned(),
                "false".to_owned(),
            ));
            fake
        }

        fn fail_get(&self, schema: &str, key: &str) {
            self.fail_gets
                .lock()
                .expect("fail-gets")
                .insert((schema.to_owned(), key.to_owned()));
        }

        fn fail_get_times(&self, schema: &str, key: &str, times: usize) {
            self.fail_get_counts
                .lock()
                .expect("fail-get-counts")
                .insert((schema.to_owned(), key.to_owned()), times);
        }

        fn invalid_get(&self, schema: &str, key: &str) {
            self.invalid_gets
                .lock()
                .expect("invalid-gets")
                .insert((schema.to_owned(), key.to_owned()));
        }

        fn plant(&self, schema: &str, key: &str, entries: &[&str]) {
            self.values
                .lock()
                .expect("values")
                .insert((schema.to_owned(), key.to_owned()), words(entries));
        }

        fn value(&self, schema: &str, key: &str) -> Vec<String> {
            self.values
                .lock()
                .expect("values")
                .get(&(schema.to_owned(), key.to_owned()))
                .cloned()
                .unwrap_or_default()
        }

        fn payload_scalar(&self) -> String {
            self.scalars
                .lock()
                .expect("scalars")
                .get(&(
                    GNOME_SCHEMA_ID.to_owned(),
                    SHORTCUT_BACKEND_STATE_KEY.to_owned(),
                ))
                .cloned()
                .unwrap_or_default()
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().expect("calls").clone()
        }

        fn set_calls(&self) -> Vec<String> {
            self.calls()
                .into_iter()
                .filter(|call| call.starts_with("set "))
                .collect()
        }

        fn clear_calls(&self) {
            self.calls.lock().expect("calls").clear();
            self.set_events.lock().expect("set-events").clear();
        }

        fn set_calls_for(&self, schema: &str, key: &str) -> Vec<String> {
            self.set_calls()
                .into_iter()
                .filter(|call| call.starts_with(&format!("set {schema} {key} ")))
                .collect()
        }

        fn note_set(&self, schema: &str, key: &str) {
            self.set_events
                .lock()
                .expect("set-events")
                .push(format!("{schema}/{key}"));
        }

        fn has_set_event(&self, schema: &str, key: &str) -> bool {
            self.set_events
                .lock()
                .expect("set-events")
                .iter()
                .any(|event| event == &format!("{schema}/{key}"))
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
            self.run_scripted(args)
        }
        fn run_with_env(
            &self,
            _program: &str,
            args: &[&str],
            _env: &[(String, String)],
        ) -> Result<CommandOutput, String> {
            self.run_scripted(args)
        }
    }

    impl FakeRunner {
        fn run_scripted(&self, args: &[&str]) -> Result<CommandOutput, String> {
            let mut argv: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            if argv.first().is_some_and(|a| a == "--schemadir") {
                argv.drain(..2);
            }
            self.calls.lock().expect("calls").push(argv.join(" "));
            let ok = |stdout: String| CommandOutput {
                success: true,
                stdout,
                stderr: String::new(),
            };
            match argv.first().map(String::as_str) {
                Some("list-schemas") => Ok(ok(format!(
                    "{}\n",
                    self.avail.lock().expect("avail").join("\n")
                ))),
                Some("list-recursively") if argv.len() == 2 => {
                    let schema = argv[1].clone();
                    let mut by_key: BTreeMap<String, String> = BTreeMap::new();
                    if schema == GNOME_SCHEMA_ID {
                        // The own schema always carries every supported
                        // action key (empty unless planted/written).
                        for action in HostPlatform::Gnome.capabilities().supported_actions {
                            by_key.insert(
                                action.as_str().to_owned(),
                                format!("{schema} {} []", action.as_str()),
                            );
                        }
                    }
                    for ((s, k), v) in self.values.lock().expect("values").iter() {
                        if s == &schema {
                            by_key.insert(
                                k.clone(),
                                format!(
                                    "{s} {k} {}",
                                    super::super::gnome_shortcuts::format_strv_value(v)
                                ),
                            );
                        }
                    }
                    for (s, k, text) in self.raw_extra.lock().expect("raw").iter() {
                        if s == &schema {
                            by_key.insert(k.clone(), format!("{s} {k} {text}"));
                        }
                    }
                    Ok(ok(format!(
                        "{}\n",
                        by_key.into_values().collect::<Vec<_>>().join("\n")
                    )))
                }
                Some("get") if argv.len() == 3 => {
                    let (schema, key) = (argv[1].clone(), argv[2].clone());
                    if self
                        .fail_gets
                        .lock()
                        .expect("fail-gets")
                        .contains(&(schema.clone(), key.clone()))
                    {
                        return Err(format!("No such schema \"{schema}\""));
                    }
                    {
                        let mut counts = self.fail_get_counts.lock().expect("fail-get-counts");
                        let remaining = counts
                            .get_mut(&(schema.clone(), key.clone()))
                            .filter(|count| **count > 0);
                        if let Some(count) = remaining {
                            *count -= 1;
                            return Err(format!("No such schema \"{schema}\""));
                        }
                    }
                    if self
                        .invalid_gets
                        .lock()
                        .expect("invalid-gets")
                        .contains(&(schema.clone(), key.clone()))
                    {
                        return Ok(ok("true\n".to_owned()));
                    }
                    if let Some(scalar) = self
                        .scalars
                        .lock()
                        .expect("scalars")
                        .get(&(schema.clone(), key.clone()))
                    {
                        return Ok(ok(format!("'{}'\n", escape_gvariant_string(scalar))));
                    }
                    Ok(ok(format!(
                        "{}\n",
                        super::super::gnome_shortcuts::format_strv_value(
                            &self.value(&schema, &key)
                        )
                    )))
                }
                Some("set") if argv.len() == 4 => {
                    let (schema, key, text) = (argv[1].clone(), argv[2].clone(), argv[3].clone());
                    self.note_set(&schema, &key);
                    if self
                        .scalars
                        .lock()
                        .expect("scalars")
                        .contains_key(&(schema.clone(), key.clone()))
                    {
                        let value = parse_gvariant_string(&text)?;
                        self.scalars
                            .lock()
                            .expect("scalars")
                            .insert((schema, key), value);
                    } else {
                        let stored = super::super::gnome_shortcuts::parse_strv_value(&text)
                            .map_err(|e| e.to_string())?;
                        self.values
                            .lock()
                            .expect("values")
                            .insert((schema, key), stored);
                    }
                    Ok(ok(String::new()))
                }
                _ => Err(format!("unhandled fake argv: {argv:?}")),
            }
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        fake: Arc<FakeRunner>,
        backend: GnomeShortcutBackend,
        ledger_path: PathBuf,
    }

    fn fixture() -> Fixture {
        let fake = FakeRunner::seeded();
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger_path = dir.path().join("gnome-shortcut-preimage.json");
        let store = GnomeSettingsStore::with_runner(
            fake.clone(),
            "gsettings",
            SchemaLocation::Dir(PathBuf::from("/fake/schemas")),
        );
        let backend = GnomeShortcutBackend::new(store, Some(ledger_path.clone()));
        fake.clear_calls();
        Fixture {
            _dir: dir,
            fake,
            backend,
            ledger_path,
        }
    }

    fn default_intent() -> ShortcutSettings {
        ShortcutSettings {
            profile: ShortcutProfile::Cosmic,
            conflict_mode: ConflictMode::OverrideOs,
            primary_modifier: PrimaryModifierRole::Super,
            overrides: ShortcutOverrides::new(),
        }
    }

    fn chord(text: &str) -> Chord {
        Chord::parse(text).expect("chord")
    }

    fn ledger_entry(fixture: &Fixture, key: &str) -> Option<PreimageEntry<Vec<String>>> {
        let locked = LockedGnomeShortcutLedger::open(&fixture.ledger_path).expect("open ledger");
        locked.ledger().entries().get(key).cloned()
    }

    fn auto_restore(fixture: &Fixture) {
        let outcome = super::super::shortcut_ledger::restore_shortcuts_at_with(
            &fixture.ledger_path,
            &fixture.backend.foreign_store,
            &[],
            &|| true,
        )
        .expect("auto restore");
        assert!(!outcome.is_empty());
    }

    #[test]
    fn payload_roundtrip_preserves_arbitrary_entries() {
        let approval = Approval {
            holder: format!("{WM}/minimize"),
            action: ActionId::FocusLeft,
            removed: words(&["<Super>h"]),
            before: vec![
                "<Super>h".to_owned(),
                "a,b\tc\nd%é".to_owned(),
                "-".to_owned(),
                String::new(),
            ],
            after: vec!["a,b\tc\nd%é".to_owned(), "-".to_owned(), String::new()],
        };
        let intent = ShortcutSettings {
            overrides: ShortcutOverrides::from([
                (ActionId::FocusLeft, vec![chord("Primary+H")]),
                (ActionId::ToggleFloat, Vec::new()),
            ]),
            ..default_intent()
        };
        let text = encode_payload(&intent, std::slice::from_ref(&approval));
        let parsed = parse_payload(&text).expect("parse payload");
        assert_eq!(parsed.intent, intent);
        assert_eq!(parsed.approvals, vec![approval]);
    }

    #[test]
    fn payload_rejects_unknown_missing_wrong_version_and_keep_os_approvals() {
        let approval = Approval {
            holder: format!("{WM}/minimize"),
            action: ActionId::FocusLeft,
            removed: words(&["<Super>h"]),
            before: words(&["<Super>h"]),
            after: Vec::new(),
        };
        let intent = default_intent();
        let text = encode_payload(&intent, std::slice::from_ref(&approval));
        let as_value = |text: &str| -> serde_json::Value {
            serde_json::from_str(text).expect("encoded payload is json")
        };
        let mut mutated = as_value(&text);
        mutated
            .as_object_mut()
            .expect("object")
            .insert("extra".to_owned(), serde_json::json!(0));
        assert!(
            parse_payload(&mutated.to_string()).is_err(),
            "unknown field"
        );
        let mut mutated = as_value(&text);
        mutated.as_object_mut().expect("object").remove("approvals");
        assert!(
            parse_payload(&mutated.to_string()).is_err(),
            "missing field"
        );
        let mut mutated = as_value(&text);
        mutated["version"] = serde_json::json!(PAYLOAD_VERSION + 1);
        assert!(
            parse_payload(&mutated.to_string()).is_err(),
            "wrong version"
        );
        let mut keep_os = intent.clone();
        keep_os.conflict_mode = ConflictMode::KeepOs;
        let text = encode_payload(&keep_os, std::slice::from_ref(&approval));
        assert!(parse_payload(&text).is_err(), "approvals under keep-os");
        assert!(parse_payload("not json").is_err(), "non-json");
    }

    #[test]
    fn preview_is_read_only_and_strips_minimally() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        assert!(
            fixture.fake.set_calls().is_empty(),
            "preview wrote: {:?}",
            fixture.fake.set_calls()
        );
        assert!(plan.blockers.is_empty(), "blockers: {:?}", plan.blockers);
        assert!(plan.requires_confirmation);
        let clear = plan.host_mutations.iter().find_map(|m| match m {
            HostMutationKind::ClearForeign {
                holder_id,
                removed_chords,
                remaining_chords,
                ..
            } if holder_id.ends_with("/minimize") => {
                Some((removed_chords.clone(), remaining_chords.clone()))
            }
            _ => None,
        });
        assert_eq!(
            clear,
            Some((words(&["<Super>h"]), words(&["mystery-entry", "<Super>2"])))
        );
        assert!(
            fixture
                .fake
                .calls()
                .iter()
                .all(|c| !c.contains("tiling-assistant")),
            "non-allowlisted schema was scanned: {:?}",
            fixture.fake.calls()
        );
    }

    #[test]
    fn execute_strips_unknowns_preserved_and_records_preimage() {
        let fixture = fixture();
        let intent = default_intent();
        let plan = fixture.backend.plan_apply(&intent).expect("plan");
        let outcome = fixture.backend.execute_apply(&plan).expect("execute");
        assert!(outcome.host_writes > 0);
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["mystery-entry", "<Super>2"])
        );
        assert_eq!(
            fixture.fake.value(MUTTER, "switch-windows"),
            words(&["<Alt>Tab"])
        );
        assert_eq!(
            fixture.fake.value(GNOME_SCHEMA_ID, "focus-left"),
            words(&["<Super>h", "<Super>Left"])
        );
        let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("ledger entry");
        assert_eq!(
            entry.original(),
            &words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
        assert_eq!(
            entry.applied(),
            Some(&words(&["mystery-entry", "<Super>2"]))
        );
        assert_eq!(fixture.backend.load_current().expect("load"), intent);
        assert!(
            fixture
                .fake
                .payload_scalar()
                .contains(&format!("\"holder\":\"{WM}/minimize\""))
        );

        // Repeat Apply of the same intent is a zero-write no-op.
        fixture.fake.clear_calls();
        let plan2 = fixture.backend.plan_apply(&intent).expect("replan");
        assert!(plan2.host_mutations.is_empty());
        assert!(plan2.blockers.is_empty(), "blockers: {:?}", plan2.blockers);
        let outcome2 = fixture.backend.execute_apply(&plan2).expect("re-execute");
        assert_eq!(outcome2.host_writes, 0);
        assert!(fixture.fake.set_calls().is_empty());
    }

    #[test]
    fn stale_preview_and_tampered_target_refuse_without_writes() {
        {
            let fixture = fixture();
            let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
            fixture.fake.plant(WM, "minimize", &["<Super>h", "<Ctrl>x"]);
            fixture.fake.clear_calls();
            let error = fixture.backend.execute_apply(&plan).expect_err("stale");
            assert!(
                matches!(error, ShortcutBackendError::StaleSnapshot),
                "{error}"
            );
            assert!(fixture.fake.set_calls().is_empty());
        }

        let fixture = fixture();
        let mut tampered = fixture.backend.plan_apply(&default_intent()).expect("plan");
        tampered
            .target
            .bindings
            .get_mut(&ActionId::FocusLeft)
            .expect("focus-left")
            .push(chord("Primary+X"));
        fixture.fake.clear_calls();
        let error = fixture
            .backend
            .execute_apply(&tampered)
            .expect_err("tampered");
        assert!(
            matches!(error, ShortcutBackendError::StaleSnapshot),
            "{error}"
        );
        assert!(fixture.fake.set_calls().is_empty());
    }

    #[test]
    fn escalating_strip_is_allowed_and_first_touch_original_survives() {
        let fixture = fixture();
        let mut first = default_intent();
        first.overrides.insert(ActionId::FocusDown, Vec::new());
        let plan1 = fixture.backend.plan_apply(&first).expect("plan1");
        fixture.backend.execute_apply(&plan1).expect("execute1");
        assert_eq!(
            fixture.fake.value(MUTTER, "switch-windows"),
            words(&["<Alt>Tab", "<Super>j"])
        );

        let mut second = default_intent();
        second
            .overrides
            .insert(ActionId::FocusDown, vec![chord("Primary+J")]);
        let plan2 = fixture.backend.plan_apply(&second).expect("plan2");
        assert!(plan2.blockers.is_empty(), "blockers: {:?}", plan2.blockers);
        fixture.backend.execute_apply(&plan2).expect("execute2");
        assert_eq!(
            fixture.fake.value(MUTTER, "switch-windows"),
            words(&["<Alt>Tab"])
        );
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["mystery-entry", "<Super>2"])
        );
        let entry = ledger_entry(&fixture, &format!("{MUTTER}/switch-windows")).expect("entry");
        assert_eq!(entry.original(), &words(&["<Alt>Tab", "<Super>j"]));
    }

    #[test]
    fn releasing_owned_strip_blocks_until_explicit_restore() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");

        let mut released = default_intent();
        released.overrides.insert(ActionId::FocusLeft, Vec::new());
        let plan2 = fixture.backend.plan_apply(&released).expect("plan2");
        assert!(
            plan2
                .blockers
                .iter()
                .any(|b| b.holder_label.contains("minimize")
                    && b.consequence.contains("Run Restore first")),
            "blockers: {:?}",
            plan2.blockers
        );
        fixture.fake.clear_calls();
        assert!(fixture.backend.execute_apply(&plan2).is_err());
        assert!(fixture.fake.set_calls().is_empty());

        let restore_plan = fixture.backend.plan_restore().expect("restore plan");
        assert!(
            restore_plan
                .entries
                .iter()
                .any(|e| e.0.contains("minimize"))
        );
        fixture
            .backend
            .execute_restore(&restore_plan)
            .expect("restore");
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
        assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));

        let plan3 = fixture.backend.plan_apply(&released).expect("plan3");
        assert!(plan3.blockers.is_empty(), "blockers: {:?}", plan3.blockers);
        fixture.backend.execute_apply(&plan3).expect("execute3");
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
    }

    #[test]
    fn keep_os_never_strips_and_blocks_conflicting_explicit_override() {
        let fixture = fixture();
        let keep = ShortcutSettings {
            conflict_mode: ConflictMode::KeepOs,
            ..default_intent()
        };
        let plan = fixture.backend.plan_apply(&keep).expect("plan");
        assert!(plan.host_mutations.is_empty());
        assert!(plan.blockers.is_empty(), "blockers: {:?}", plan.blockers);
        // Both Cosmic FocusLeft defaults drop under KeepOs: Primary+H
        // (static Drop + live holder) and Primary+Left (static Drop).
        assert!(plan.target.chords(ActionId::FocusLeft).is_empty());
        fixture.backend.execute_apply(&plan).expect("execute");
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
        assert_eq!(
            fixture.backend.load_current().expect("load").conflict_mode,
            ConflictMode::KeepOs
        );

        let mut explicit = keep.clone();
        explicit
            .overrides
            .insert(ActionId::FocusLeft, vec![chord("Primary+H")]);
        let plan2 = fixture.backend.plan_apply(&explicit).expect("plan2");
        assert!(
            plan2
                .blockers
                .iter()
                .any(|b| b.consequence.contains("Keep OS is on")),
            "blockers: {:?}",
            plan2.blockers
        );
        assert!(plan2.host_mutations.is_empty());
    }

    #[test]
    fn conditional_restore_preserves_external_edits_and_revokes_approvals() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        fixture.fake.plant(WM, "minimize", &["custom-edit"]);

        // B1 boundary: the ledger-derived strip no longer counts over
        // drift, but the saved approval still enforces one explicit
        // Restore revocation before a release may proceed.
        let mut released_before_restore = default_intent();
        released_before_restore
            .overrides
            .insert(ActionId::FocusLeft, Vec::new());
        let blocked_before_restore = fixture
            .backend
            .plan_apply(&released_before_restore)
            .expect("release plan before conditional restore");
        assert!(
            blocked_before_restore.blockers.iter().any(|b| {
                b.holder_label.contains("minimize") && b.consequence.contains("Run Restore first")
            }),
            "saved approval must still block a release over drift until revoked: {:?}",
            blocked_before_restore.blockers
        );

        let restore_plan = fixture.backend.plan_restore().expect("restore plan");
        assert!(
            restore_plan
                .preserved_external_edits
                .iter()
                .any(|p| p.contains("minimize")),
            "preserved: {:?}",
            restore_plan.preserved_external_edits
        );
        let restore_outcome = fixture
            .backend
            .execute_restore(&restore_plan)
            .expect("restore");
        assert_eq!(
            restore_outcome.summary,
            "Restored 1 host binding(s); preserved 1 external edit(s). Saved shortcut approvals were revoked."
        );
        assert_eq!(fixture.fake.value(WM, "minimize"), words(&["custom-edit"]));
        assert_eq!(
            fixture.fake.value(MUTTER, "switch-windows"),
            words(&["<Alt>Tab", "<Super>j"])
        );
        assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_some());
        assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));

        // Preserved drift must not re-block a later release: neither
        // KeepOs nor unbinding the stripped action may raise
        // restore-first over the drifted holder. (Drift overwrite
        // protection still applies only when a plan would strip a
        // chord actually present in the drifted value.)
        let keep = ShortcutSettings {
            conflict_mode: ConflictMode::KeepOs,
            ..default_intent()
        };
        let keep_plan = fixture
            .backend
            .plan_apply(&keep)
            .expect("keep-os plan after conditional restore");
        assert!(
            keep_plan.blockers.is_empty(),
            "keep-os blockers over preserved drift: {:?}",
            keep_plan.blockers
        );
        fixture
            .backend
            .execute_apply(&keep_plan)
            .expect("keep-os execute after conditional restore");

        let mut released = default_intent();
        released.overrides.insert(ActionId::FocusLeft, Vec::new());
        let released_plan = fixture
            .backend
            .plan_apply(&released)
            .expect("unbinding plan after conditional restore");
        assert!(
            released_plan.blockers.is_empty(),
            "unbinding blockers over preserved drift: {:?}",
            released_plan.blockers
        );
        fixture
            .backend
            .execute_apply(&released_plan)
            .expect("unbinding execute after conditional restore");
        assert_eq!(fixture.fake.value(WM, "minimize"), words(&["custom-edit"]));
        assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_some());
        assert!(
            !fixture
                .fake
                .payload_scalar()
                .contains(&format!("\"holder\":\"{WM}/minimize\"")),
            "preserved drift must not re-mint a strip approval: {}",
            fixture.fake.payload_scalar()
        );
    }

    #[test]
    fn disable_then_reapply_restores_exact_strips_and_respects_gate_and_drift() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");

        // Disable: automatic restore returns originals, approvals stay.
        auto_restore(&fixture);
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
        assert!(
            fixture
                .fake
                .payload_scalar()
                .contains(&format!("\"holder\":\"{WM}/minimize\""))
        );

        let gated = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| false,
        );
        assert!(matches!(gated, Err(ShortcutLedgerError::OwnershipRefused)));
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );

        let outcome = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| true,
        )
        .expect("reapply");
        assert_eq!(
            outcome.applied,
            vec![format!("{WM}/minimize"), format!("{MUTTER}/switch-windows")]
        );
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["mystery-entry", "<Super>2"])
        );
        let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
        assert_eq!(
            entry.original(),
            &words(&["<Super>h", "mystery-entry", "<Super>2"])
        );

        // Second reapply is already-applied, not a no-op adoption.
        let outcome2 = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| true,
        )
        .expect("reapply2");
        assert!(outcome2.applied.is_empty());
        assert_eq!(outcome2.already_applied.len(), 2);

        // Drift after another disable is preserved, never adopted.
        auto_restore(&fixture);
        fixture.fake.plant(WM, "minimize", &["drift"]);
        let outcome3 = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| true,
        )
        .expect("reapply3");
        assert_eq!(outcome3.preserved_drift, vec![format!("{WM}/minimize")]);
        assert_eq!(fixture.fake.value(WM, "minimize"), words(&["drift"]));
        assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_none());
    }

    #[test]
    fn duplicates_and_super_l_are_blockers_and_never_stripped() {
        let fixture = fixture();
        fixture.fake.plant(WM, "lock-screen", &["<Super>l"]);
        let mut intent = default_intent();
        intent
            .overrides
            .insert(ActionId::FocusRight, vec![chord("Primary+L")]);
        intent
            .overrides
            .insert(ActionId::FocusLeft, vec![chord("Primary+H")]);
        intent
            .overrides
            .insert(ActionId::FocusDown, vec![chord("Primary+H")]);
        let plan = fixture.backend.plan_apply(&intent).expect("plan");
        assert!(
            plan.blockers
                .iter()
                .any(|b| b.severity == ConflictSeverity::Blocker && b.chord == chord("Primary+L")),
            "blockers: {:?}",
            plan.blockers
        );
        assert!(
            plan.blockers
                .iter()
                .any(|b| b.consequence.to_lowercase().contains("duplicate")),
            "blockers: {:?}",
            plan.blockers
        );
        assert!(
            plan.host_mutations.iter().all(|m| match m {
                HostMutationKind::ClearForeign { holder_id, .. } =>
                    !holder_id.contains("lock-screen"),
                _ => true,
            }),
            "mutations: {:?}",
            plan.host_mutations
        );
        fixture.fake.clear_calls();
        assert!(fixture.backend.execute_apply(&plan).is_err());
        assert!(fixture.fake.set_calls().is_empty());
    }

    #[test]
    fn empty_and_noop_paths_touch_nothing() {
        let fixture = fixture();
        let current = fixture.backend.load_current().expect("load");
        assert_eq!(current.primary_modifier, PrimaryModifierRole::Super);
        assert_eq!(current.conflict_mode, ConflictMode::OverrideOs);
        assert!(current.overrides.is_empty());

        let restore_plan = fixture.backend.plan_restore().expect("restore plan");
        assert!(restore_plan.entries.is_empty());
        assert!(restore_plan.preserved_external_edits.is_empty());
        fixture.fake.clear_calls();
        let outcome = fixture
            .backend
            .execute_restore(&restore_plan)
            .expect("restore");
        assert_eq!(outcome.host_writes, 0);
        let uninstall = fixture
            .backend
            .restore_all_for_uninstall()
            .expect("uninstall");
        assert_eq!(uninstall.host_writes, 0);
        assert!(fixture.fake.set_calls().is_empty());

        // An already-superseded gate stops before the payload
        // pre-read: nothing approved, but no I/O either.
        fixture.fake.clear_calls();
        let gated = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| false,
        );
        assert!(matches!(gated, Err(ShortcutLedgerError::OwnershipRefused)));
        assert!(
            fixture.fake.calls().is_empty(),
            "stale gate must not read the payload: {:?}",
            fixture.fake.calls()
        );
        assert!(fixture.fake.set_calls().is_empty());

        let outcome = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| true,
        )
        .expect("open-gate reapply with no approvals");
        assert_eq!(outcome, ReapplyOutcome::default());
        assert!(fixture.fake.set_calls().is_empty());
    }

    #[test]
    fn reapply_loses_to_revoke_that_lands_while_waiting_on_lock() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        auto_restore(&fixture);
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
        let fake = fixture.fake.clone();
        let outcome = reapply_inner(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| true,
            &|| {
                // An explicit Restore revokes the approvals while this
                // reapply is waiting between pre-read and lock read.
                let intent = default_intent();
                fake.scalars.lock().expect("scalars").insert(
                    (
                        GNOME_SCHEMA_ID.to_owned(),
                        SHORTCUT_BACKEND_STATE_KEY.to_owned(),
                    ),
                    encode_payload(&intent, &[]),
                );
            },
        )
        .expect("reapply");
        assert_eq!(outcome, ReapplyOutcome::default());
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
        assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_none());
    }

    #[test]
    fn reapply_stale_gate_performs_no_io_or_ledger_open() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        auto_restore(&fixture);
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
        fixture.fake.clear_calls();
        let gated = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| false,
        );
        assert!(matches!(gated, Err(ShortcutLedgerError::OwnershipRefused)));
        assert!(
            fixture.fake.calls().is_empty(),
            "already-stale gate must not read the payload: {:?}",
            fixture.fake.calls()
        );
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
        assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_none());
    }

    #[test]
    fn reapply_entry_stale_gate_refuses_before_discovery() {
        // The production entry itself: an already-superseded gate
        // must refuse before any D-Bus discovery, schema probe, or
        // payload read. The ledger path is a scratch file that must
        // not gain a lock sibling or ledger content.
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger_path = dir.path().join("gnome-shortcut-preimage.json");
        let refused = reapply_shortcuts_at_fenced(&ledger_path, &|| false);
        assert!(
            matches!(refused, Err(ShortcutLedgerError::OwnershipRefused)),
            "got {refused:?}"
        );
        assert!(
            !ledger_path.exists(),
            "stale entry must not create the ledger"
        );
        assert!(
            !super::super::shortcut_ledger::shortcut_ledger_lock_path(&ledger_path).exists(),
            "stale entry must not open the ledger lock"
        );
    }

    #[test]
    fn reapply_gate_loss_between_steps_stops_before_next_holder() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        auto_restore(&fixture);
        fixture.fake.clear_calls();
        // Cancellation is an event on the fake, not a check count:
        // ownership is lost once the first holder's native write
        // has landed, so the loop-top gate for the second holder
        // refuses before its foreign read.
        let fake = fixture.fake.clone();
        let gate = move || !fake.has_set_event(WM, "minimize");
        let refused = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &gate,
        );
        assert!(
            matches!(refused, Err(ShortcutLedgerError::OwnershipRefused)),
            "reapply after gate loss: {refused:?}"
        );
        assert_eq!(
            fixture
                .fake
                .calls()
                .iter()
                .filter(|call| call.starts_with(&format!("get {MUTTER} switch-windows")))
                .count(),
            0,
            "second holder must not be read after gate loss: {:?}",
            fixture.fake.calls()
        );
        assert_eq!(
            fixture
                .fake
                .calls()
                .iter()
                .filter(|call| call.starts_with(&format!("get {WM} minimize")))
                .count(),
            4,
            "first holder reads complete before cancellation: {:?}",
            fixture.fake.calls()
        );
        assert_eq!(fixture.fake.set_calls_for(WM, "minimize").len(), 1);
        assert!(
            fixture
                .fake
                .set_calls_for(MUTTER, "switch-windows")
                .is_empty()
        );
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["mystery-entry", "<Super>2"])
        );
        assert_eq!(
            fixture.fake.value(MUTTER, "switch-windows"),
            words(&["<Alt>Tab", "<Super>j"])
        );
    }

    #[test]
    fn reapply_gate_loss_before_settle_leaves_entry_pending() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        auto_restore(&fixture);
        // Seed a crash-pending entry whose intended (the saved after)
        // value the host already holds.
        {
            let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
                fixture.ledger_path.clone(),
            )
            .expect("seed open");
            ledger
                .prepare(
                    format!("{WM}/minimize"),
                    words(&["<Super>h", "mystery-entry", "<Super>2"]),
                    words(&["mystery-entry", "<Super>2"]),
                )
                .expect("seed pending");
        }
        fixture
            .fake
            .plant(WM, "minimize", &["mystery-entry", "<Super>2"]);
        fixture.fake.clear_calls();
        // Cancellation is keyed to a fake event, not a check count:
        // the gate holds through the outer boundaries and the
        // loop-top check, and closes once the first holder's
        // foreign read has landed, so the gate immediately before
        // the settle write refuses and the entry stays pending.
        let fake = fixture.fake.clone();
        let gate = move || {
            !fake
                .calls()
                .iter()
                .any(|call| call.starts_with(&format!("get {WM} minimize")))
        };
        let refused = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &gate,
        );
        assert!(
            matches!(refused, Err(ShortcutLedgerError::OwnershipRefused)),
            "reapply after gate loss: {refused:?}"
        );
        assert!(fixture.fake.set_calls().is_empty());
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["mystery-entry", "<Super>2"])
        );
        let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
        assert_eq!(
            entry.pending_intended().cloned(),
            Some(words(&["mystery-entry", "<Super>2"]))
        );
        assert_eq!(entry.applied(), None);
    }

    #[test]
    fn reapply_preserves_owned_side_value_that_is_neither_before_nor_after() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        // Move the owned ledger value to a third value the entry owns
        // but which is neither the saved before nor after.
        {
            let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
                fixture.ledger_path.clone(),
            )
            .expect("seed open");
            let key = format!("{WM}/minimize");
            let after = words(&["mystery-entry", "<Super>2"]);
            ledger
                .prepare(key.clone(), after, words(&["owned-other"]))
                .expect("seed prepare");
            ledger
                .record_applied(&key, words(&["owned-other"]))
                .expect("seed applied");
        }
        fixture.fake.plant(WM, "minimize", &["owned-other"]);
        let outcome = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| true,
        )
        .expect("reapply");
        assert!(
            outcome
                .preserved_drift
                .iter()
                .any(|k| k == &format!("{WM}/minimize")),
            "outcome: {outcome:?}"
        );
        assert_eq!(fixture.fake.value(WM, "minimize"), words(&["owned-other"]));
    }

    #[test]
    fn reapply_applies_from_pending_before_under_saved_before_proof() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        auto_restore(&fixture);
        // Seed a crash-pending entry: host still at pending_before,
        // which is exactly the saved before value.
        {
            let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
                fixture.ledger_path.clone(),
            )
            .expect("seed open");
            ledger
                .prepare(
                    format!("{WM}/minimize"),
                    words(&["<Super>h", "mystery-entry", "<Super>2"]),
                    words(&["mystery-entry", "<Super>2"]),
                )
                .expect("seed pending");
        }
        let outcome = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| true,
        )
        .expect("reapply");
        assert!(
            outcome
                .applied
                .iter()
                .any(|k| k == &format!("{WM}/minimize")),
            "outcome: {outcome:?}"
        );
        assert_eq!(
            ledger_entry(&fixture, &format!("{WM}/minimize"))
                .expect("entry")
                .applied(),
            Some(&words(&["mystery-entry", "<Super>2"]))
        );
    }

    #[test]
    fn disable_blocks_release_apply_until_approval_only_restore() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");

        // Disable: automatic restore returns the originals and drops
        // the ledger entries, but the saved approvals remain.
        auto_restore(&fixture);
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
        assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_none());
        assert!(
            fixture
                .fake
                .payload_scalar()
                .contains(&format!("\"holder\":\"{WM}/minimize\""))
        );

        // Releasing the stripped chord is still blocked restore-first.
        let mut released = default_intent();
        released.overrides.insert(ActionId::FocusLeft, Vec::new());
        let blocked = fixture.backend.plan_apply(&released).expect("blocked plan");
        assert!(
            blocked
                .blockers
                .iter()
                .any(|b| b.holder_label.contains("minimize")
                    && b.consequence.contains("Run Restore first")),
            "blockers: {:?}",
            blocked.blockers
        );
        fixture.fake.clear_calls();
        assert!(fixture.backend.execute_apply(&blocked).is_err());
        assert!(fixture.fake.set_calls().is_empty());

        // The ledger is empty, so the Restore preview must still be
        // non-empty: it offers revoking the saved approvals.
        let restore_plan = fixture.backend.plan_restore().expect("restore plan");
        assert!(
            !restore_plan.entries.is_empty(),
            "approval-only restore preview must be non-empty: preserved={:?}",
            restore_plan.preserved_external_edits
        );
        assert!(
            restore_plan
                .entries
                .iter()
                .any(|e| e.0.contains("minimize")),
            "preview entries: {:?}",
            restore_plan.entries
        );

        let outcome = fixture
            .backend
            .execute_restore(&restore_plan)
            .expect("approval-only restore");
        assert_eq!(outcome.applied_actions, 0);
        assert_eq!(outcome.host_writes, 1);
        assert_eq!(
            outcome.summary,
            "Revoked saved shortcut approvals; nothing else to restore."
        );
        assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));

        // The released Apply now succeeds without touching the holder.
        let plan3 = fixture
            .backend
            .plan_apply(&released)
            .expect("plan after restore");
        assert!(
            plan3.blockers.is_empty(),
            "blockers after approval-only restore: {:?}",
            plan3.blockers
        );
        fixture
            .backend
            .execute_apply(&plan3)
            .expect("execute after restore");
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
    }

    #[test]
    fn restore_preview_rejects_corrupt_saved_payload() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        fixture.fake.scalars.lock().expect("scalars").insert(
            (
                GNOME_SCHEMA_ID.to_owned(),
                SHORTCUT_BACKEND_STATE_KEY.to_owned(),
            ),
            "not json".to_owned(),
        );
        fixture.fake.clear_calls();
        let error = fixture
            .backend
            .plan_restore()
            .expect_err("corrupt payload must fail the restore preview");
        assert!(!error.to_string().is_empty());
        assert!(
            fixture.fake.set_calls().is_empty(),
            "preview wrote: {:?}",
            fixture.fake.set_calls()
        );
    }

    #[test]
    fn uninstall_restores_ledger_despite_corrupt_or_missing_own_state() {
        // Corrupt own payload: the valid non-empty ledger decides.
        {
            let fixture = fixture();
            let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
            fixture.backend.execute_apply(&plan).expect("execute");
            fixture.fake.scalars.lock().expect("scalars").insert(
                (
                    GNOME_SCHEMA_ID.to_owned(),
                    SHORTCUT_BACKEND_STATE_KEY.to_owned(),
                ),
                "not json".to_owned(),
            );
            let outcome = fixture
                .backend
                .restore_all_for_uninstall()
                .expect("uninstall despite corrupt own payload");
            assert_eq!(
                outcome.summary,
                "Restored 2 host binding(s); preserved 0 external edit(s)."
            );
            assert_eq!(
                fixture.fake.value(WM, "minimize"),
                words(&["<Super>h", "mystery-entry", "<Super>2"])
            );
            assert_eq!(
                fixture.fake.value(MUTTER, "switch-windows"),
                words(&["<Alt>Tab", "<Super>j"])
            );
        }

        // Missing own state (the saved-payload key reads back as a
        // non-payload): the valid non-empty ledger still decides.
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        fixture.fake.scalars.lock().expect("scalars").remove(&(
            GNOME_SCHEMA_ID.to_owned(),
            SHORTCUT_BACKEND_STATE_KEY.to_owned(),
        ));
        let outcome = fixture
            .backend
            .restore_all_for_uninstall()
            .expect("uninstall despite missing own state");
        assert_eq!(
            outcome.summary,
            "Restored 2 host binding(s); preserved 0 external edit(s)."
        );
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
    }

    #[test]
    fn missing_schema_approval_blocks_release_until_restore() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        // The stock schema holding the approved strip disappears from
        // the live schema list.
        fixture
            .fake
            .avail
            .lock()
            .expect("avail")
            .retain(|schema| schema != WM);

        let mut released = default_intent();
        released.overrides.insert(ActionId::FocusLeft, Vec::new());
        let blocked = fixture.backend.plan_apply(&released).expect("blocked plan");
        assert!(
            blocked
                .blockers
                .iter()
                .any(|b| b.holder_label.contains("minimize")
                    && b.consequence.contains("will not be released silently")),
            "missing-schema release must block truthfully: {:?}",
            blocked.blockers
        );
        fixture.fake.clear_calls();
        assert!(fixture.backend.execute_apply(&blocked).is_err());
        assert!(fixture.fake.set_calls().is_empty());
        assert!(
            fixture
                .fake
                .payload_scalar()
                .contains(&format!("\"holder\":\"{WM}/minimize\"")),
            "approval must not disappear on a blocked apply"
        );

        // Recovery stays reachable through an explicit Restore.
        let restore_plan = fixture.backend.plan_restore().expect("restore plan");
        assert!(
            restore_plan
                .entries
                .iter()
                .any(|e| e.0.contains("minimize")),
            "preview entries: {:?}",
            restore_plan.entries
        );
        fixture
            .backend
            .execute_restore(&restore_plan)
            .expect("restore");
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
        let released_plan = fixture
            .backend
            .plan_apply(&released)
            .expect("released plan after restore");
        assert!(
            released_plan.blockers.is_empty(),
            "blockers after restore: {:?}",
            released_plan.blockers
        );
        fixture
            .backend
            .execute_apply(&released_plan)
            .expect("released execute after restore");
    }

    #[test]
    fn missing_schema_approval_is_carried_over_when_strip_still_desired() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        fixture
            .fake
            .avail
            .lock()
            .expect("avail")
            .retain(|schema| schema != WM);

        // The same intent still wants the strip, so the saved
        // approval is preserved verbatim instead of silently dropped
        // because its holder is absent from the live inventory.
        let replan = fixture
            .backend
            .plan_apply(&default_intent())
            .expect("replan");
        assert!(
            replan.blockers.is_empty(),
            "blockers: {:?}",
            replan.blockers
        );
        fixture.backend.execute_apply(&replan).expect("re-execute");
        assert!(
            fixture
                .fake
                .payload_scalar()
                .contains(&format!("\"holder\":\"{WM}/minimize\"")),
            "approval for the unavailable holder must be carried over: {}",
            fixture.fake.payload_scalar()
        );
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["mystery-entry", "<Super>2"])
        );
    }

    #[test]
    fn pending_entry_settles_only_when_host_already_holds_intended() {
        // Crash after the host write landed but before settling: the
        // next Apply finds the host at the pending intended value and
        // settles without another native write to that holder.
        {
            let fixture = fixture();
            {
                let mut ledger =
                    crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
                        fixture.ledger_path.clone(),
                    )
                    .expect("seed open");
                ledger
                    .prepare(
                        format!("{WM}/minimize"),
                        words(&["<Super>h", "mystery-entry", "<Super>2"]),
                        words(&["mystery-entry", "<Super>2"]),
                    )
                    .expect("seed pending");
            }
            fixture
                .fake
                .plant(WM, "minimize", &["mystery-entry", "<Super>2"]);
            let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
            assert!(plan.blockers.is_empty(), "blockers: {:?}", plan.blockers);
            fixture.fake.clear_calls();
            fixture.backend.execute_apply(&plan).expect("execute");
            let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
            assert_eq!(
                entry.applied().cloned(),
                Some(words(&["mystery-entry", "<Super>2"]))
            );
            assert_eq!(entry.pending_intended(), None);
            assert_eq!(entry.pending_before(), None);
            assert!(
                fixture
                    .fake
                    .set_calls()
                    .iter()
                    .all(|call| !call.starts_with(&format!("set {WM} minimize "))),
                "settlement must not rewrite the holder: {:?}",
                fixture.fake.set_calls()
            );
        }

        // A pending entry whose intended value the host does not hold
        // is never adopted as applied.
        let fixture = fixture();
        {
            let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
                fixture.ledger_path.clone(),
            )
            .expect("seed open");
            ledger
                .prepare(
                    format!("{WM}/minimize"),
                    words(&["<Super>h", "mystery-entry", "<Super>2"]),
                    words(&["mystery-entry", "<Super>2"]),
                )
                .expect("seed pending");
        }
        fixture.fake.plant(WM, "minimize", &["custom-drift"]);
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        assert!(plan.blockers.is_empty(), "blockers: {:?}", plan.blockers);
        fixture.backend.execute_apply(&plan).expect("execute");
        let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
        assert_eq!(entry.applied(), None);
        assert_eq!(
            entry.pending_intended().cloned(),
            Some(words(&["mystery-entry", "<Super>2"]))
        );
    }

    #[test]
    fn reapply_settles_pending_at_after_without_write() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        auto_restore(&fixture);
        // Seed a crash-pending entry whose intended (the saved after)
        // value the host already holds.
        {
            let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
                fixture.ledger_path.clone(),
            )
            .expect("seed open");
            ledger
                .prepare(
                    format!("{WM}/minimize"),
                    words(&["<Super>h", "mystery-entry", "<Super>2"]),
                    words(&["mystery-entry", "<Super>2"]),
                )
                .expect("seed pending");
        }
        fixture
            .fake
            .plant(WM, "minimize", &["mystery-entry", "<Super>2"]);
        fixture.fake.clear_calls();
        let outcome = reapply_with(
            &fixture.ledger_path,
            &fixture.backend.store,
            &fixture.backend.foreign_store,
            &[],
            &|| true,
        )
        .expect("reapply");
        assert!(
            outcome
                .already_applied
                .iter()
                .any(|k| k == &format!("{WM}/minimize")),
            "outcome: {outcome:?}"
        );
        let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
        assert_eq!(
            entry.applied().cloned(),
            Some(words(&["mystery-entry", "<Super>2"]))
        );
        assert_eq!(entry.pending_intended(), None);
        assert!(
            fixture
                .fake
                .set_calls()
                .iter()
                .all(|call| !call.starts_with(&format!("set {WM} minimize "))),
            "settlement must not rewrite the holder: {:?}",
            fixture.fake.set_calls()
        );
    }

    #[test]
    fn unreadable_missing_schema_holder_keeps_restore_reachable() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        // The holder's schema disappears: it leaves the live
        // inventory and its reads fail, while its ledger entry and
        // saved approval remain.
        fixture
            .fake
            .avail
            .lock()
            .expect("avail")
            .retain(|schema| schema != WM);
        fixture.fake.fail_get(WM, "minimize");

        // The preview stays reachable: the readable holder is offered
        // for restore and the unreadable one is reported preserved
        // with its entry kept, instead of failing the whole preview.
        let restore_plan = fixture
            .backend
            .plan_restore()
            .expect("restore preview with one unreadable holder");
        assert!(
            restore_plan
                .entries
                .iter()
                .any(|e| e.0.contains("switch windows")),
            "preview entries: {:?}",
            restore_plan.entries
        );
        assert!(
            restore_plan
                .preserved_external_edits
                .iter()
                .any(|p| p.contains("minimize")),
            "preserved: {:?}",
            restore_plan.preserved_external_edits
        );

        // Executing revokes the approvals and restores the readable
        // holder; the unreadable holder is excluded from the sweep,
        // retained, and reported truthfully in the summary.
        let outcome = fixture
            .backend
            .execute_restore(&restore_plan)
            .expect("restore with one unreadable holder");
        assert_eq!(outcome.applied_actions, 1);
        assert_eq!(outcome.host_writes, 2);
        assert_eq!(
            outcome.summary,
            "Restored 1 host binding(s); preserved 0 external edit(s); 1 unreadable holder(s) kept for later restore. Saved shortcut approvals were revoked."
        );
        assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));
        assert_eq!(
            fixture.fake.value(MUTTER, "switch-windows"),
            words(&["<Alt>Tab", "<Super>j"])
        );
        assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_some());

        // With the approvals revoked, releasing the chord is no
        // longer blocked by the missing holder.
        let mut released = default_intent();
        released.overrides.insert(ActionId::FocusLeft, Vec::new());
        let released_plan = fixture
            .backend
            .plan_apply(&released)
            .expect("released plan after partial restore");
        assert!(
            released_plan.blockers.is_empty(),
            "blockers: {:?}",
            released_plan.blockers
        );
        fixture
            .backend
            .execute_apply(&released_plan)
            .expect("released execute after partial restore");
    }

    #[test]
    fn unreadable_holder_returning_after_digest_is_not_written() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        fixture
            .fake
            .avail
            .lock()
            .expect("avail")
            .retain(|schema| schema != WM);
        // Reads fail for the preview and for execute's digest recheck,
        // then the schema "returns": any later read would succeed.
        fixture.fake.fail_get_times(WM, "minimize", 2);

        let restore_plan = fixture
            .backend
            .plan_restore()
            .expect("restore preview with unreadable holder");
        assert!(
            restore_plan
                .preserved_external_edits
                .iter()
                .any(|p| p.contains("minimize")),
            "preserved: {:?}",
            restore_plan.preserved_external_edits
        );

        fixture.fake.clear_calls();
        let outcome = fixture
            .backend
            .execute_restore(&restore_plan)
            .expect("execute restore");
        assert_eq!(
            outcome.summary,
            "Restored 1 host binding(s); preserved 0 external edit(s); 1 unreadable holder(s) kept for later restore. Saved shortcut approvals were revoked."
        );
        // The holder that became readable again after the digest was
        // excluded from the sweep: never written, entry retained.
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["mystery-entry", "<Super>2"])
        );
        assert!(
            fixture
                .fake
                .set_calls()
                .iter()
                .all(|call| !call.starts_with(&format!("set {WM} minimize "))),
            "unreadable-at-preview holder must not be written: {:?}",
            fixture.fake.set_calls()
        );
        assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_some());
        assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));
        assert_eq!(
            fixture.fake.value(MUTTER, "switch-windows"),
            words(&["<Alt>Tab", "<Super>j"])
        );

        // Approval recovery is complete and a later retry, now that
        // the holder reads again, restores it normally.
        let retry_plan = fixture.backend.plan_restore().expect("retry preview");
        assert!(
            retry_plan.entries.iter().any(|e| e.0.contains("minimize")),
            "retry entries: {:?}",
            retry_plan.entries
        );
        fixture
            .backend
            .execute_restore(&retry_plan)
            .expect("retry restore");
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>2"])
        );
    }

    #[test]
    fn restore_preview_still_fails_closed_on_invalid_holder_value() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        fixture.fake.invalid_get(WM, "minimize");
        let error = fixture
            .backend
            .plan_restore()
            .expect_err("invalid holder value must fail closed, not become unreadable");
        assert!(error.to_string().contains("minimize"), "error: {error}");
    }

    #[test]
    fn missing_schema_approval_without_saved_chord_errors_guiding_restore() {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        // Leave the saved approval's holder/action intact but remove
        // every recognisable saved chord from it.
        let mut value: serde_json::Value =
            serde_json::from_str(&fixture.fake.payload_scalar()).expect("payload json");
        for approval in value["approvals"].as_array_mut().expect("approvals") {
            if approval["holder"] == serde_json::json!(format!("{WM}/minimize")) {
                approval["removed"] = serde_json::json!(["bogus-entry"]);
            }
        }
        fixture.fake.scalars.lock().expect("scalars").insert(
            (
                GNOME_SCHEMA_ID.to_owned(),
                SHORTCUT_BACKEND_STATE_KEY.to_owned(),
            ),
            value.to_string(),
        );
        fixture
            .fake
            .avail
            .lock()
            .expect("avail")
            .retain(|schema| schema != WM);

        let mut released = default_intent();
        released.overrides.insert(ActionId::FocusLeft, Vec::new());
        fixture.fake.clear_calls();
        let error = fixture
            .backend
            .plan_apply(&released)
            .expect_err("approval without a saved chord must error, not invent one");
        assert!(
            error.to_string().contains("Run Restore first"),
            "error must guide to Restore: {error}"
        );
        assert!(fixture.fake.set_calls().is_empty());

        // Restore remains the reachable recovery path.
        let restore_plan = fixture.backend.plan_restore().expect("restore plan");
        fixture
            .backend
            .execute_restore(&restore_plan)
            .expect("restore");
        assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));
        let released_plan = fixture
            .backend
            .plan_apply(&released)
            .expect("released plan after restore");
        assert!(
            released_plan.blockers.is_empty(),
            "blockers after restore: {:?}",
            released_plan.blockers
        );
        fixture
            .backend
            .execute_apply(&released_plan)
            .expect("released execute after restore");
    }

    #[test]
    fn probe_reports_live_holders_and_is_complete() {
        let fixture = fixture();
        let resolved = fixture
            .backend
            .resolve_intent(
                &default_intent(),
                &fixture.backend.build_inventory().expect("inv"),
            )
            .expect("resolve");
        let report = fixture.backend.probe_conflicts(&resolved).expect("probe");
        assert!(report.probe_complete);
        assert!(
            report
                .conflicts
                .iter()
                .any(|c| c.action == ActionId::FocusLeft && c.holder_label.contains("minimize")),
            "conflicts: {:?}",
            report.conflicts
        );
    }
}
