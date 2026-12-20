//! Persisted shortcut-backend payload: the private versioned JSON
//! document carried in the own-schema `shortcut-backend-state` key.

use serde::{Deserialize, Serialize};
use tiler_core::shortcuts::{ActionId, Chord, ConflictMode, PrimaryModifierRole, ShortcutProfile};

use crate::host_backend::ShortcutBackendError;
use crate::schema_v2::ShortcutSettings;
use crate::shortcuts::HostPlatform;

use super::super::shortcut_ledger::ForeignShortcutKey;
use super::invalid;

pub(super) const PAYLOAD_VERSION: u32 = 1;
const MAX_PAYLOAD_BYTES: usize = 256 * 1024;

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
pub(super) struct Approval {
    pub(super) holder: String,
    pub(super) action: ActionId,
    pub(super) removed: Vec<String>,
    pub(super) before: Vec<String>,
    pub(super) after: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PersistedPayload {
    pub(super) intent: ShortcutSettings,
    pub(super) approvals: Vec<Approval>,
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

pub(super) fn encode_payload(intent: &ShortcutSettings, approvals: &[Approval]) -> String {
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

pub(super) fn parse_payload(text: &str) -> Result<PersistedPayload, ShortcutBackendError> {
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

pub(super) fn parse_payload_opt(
    raw: &str,
) -> Result<Option<PersistedPayload>, ShortcutBackendError> {
    if raw.is_empty() {
        Ok(None)
    } else {
        Ok(Some(parse_payload(raw)?))
    }
}

pub(super) fn default_intent() -> ShortcutSettings {
    ShortcutSettings {
        profile: ShortcutProfile::default(),
        conflict_mode: ConflictMode::default(),
        primary_modifier: HostPlatform::Gnome.capabilities().default_primary_role,
        overrides: tiler_core::shortcuts::ShortcutOverrides::new(),
    }
}
