//! Re-apply saved shortcut approvals after automatic restore on
//! disable/login.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use tiler_core::shortcuts::{PhysicalChord, ResolveRequest, resolve_keymap};

use crate::host_backend::ShortcutBackendError;
use crate::shortcuts::HostPlatform;

use super::super::gnome_shortcuts::parse_physical_accelerator;
use super::super::shortcut_ledger::{
    ForeignShortcutKey, LockedGnomeShortcutLedger, ShortcutLedgerError, production_settings_store,
};
use super::super::{
    CommandRunner, DBusExtensionInfoResolver, GNOME_SCHEMA_ID, GnomeEnv, GnomeSettingsError,
    GnomeSettingsStore, ProcessRunner, ResolveFailure, parse_gvariant_string,
    resolve_schema_location_gated,
};
use super::payload::{PersistedPayload, parse_payload};
use super::{SHORTCUT_BACKEND_STATE_KEY, SUPER_L, accel_display, owned_values, physical_of};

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

pub(super) fn read_payload_raw_free(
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

pub(super) fn reapply_with(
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
pub(super) fn reapply_inner(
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
