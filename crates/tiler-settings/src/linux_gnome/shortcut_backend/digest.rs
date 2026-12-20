//! Snapshot digest encoding for the GNOME shortcut backend.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use tiler_core::shortcuts::ActionId;

use crate::preimage_ledger::PreimageEntry;

use super::super::shortcut_ledger::ForeignShortcutKey;

// ---------------------------------------------------------------------------
// Snapshot digests
// ---------------------------------------------------------------------------

pub(super) fn push_lp(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    buf.extend_from_slice(bytes);
}

pub(super) fn push_list(buf: &mut Vec<u8>, label: &str, entries: &[String]) {
    push_lp(buf, label.as_bytes());
    buf.extend_from_slice(&(entries.len() as u64).to_le_bytes());
    for entry in entries {
        push_lp(buf, entry.as_bytes());
    }
}

pub(super) fn digest_parts(parts: &[Vec<u8>]) -> String {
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
pub(super) enum RestoreFresh {
    Read(Vec<String>),
    Unavailable,
}

pub(super) fn inventory_bytes(inventory: &BTreeMap<ForeignShortcutKey, Vec<String>>) -> Vec<u8> {
    let mut buf = Vec::new();
    for (holder, entries) in inventory {
        push_lp(&mut buf, holder.ledger_key().as_bytes());
        push_list(&mut buf, "entries", entries);
    }
    buf
}

pub(super) fn own_bytes(own: &BTreeMap<ActionId, Vec<String>>) -> Vec<u8> {
    let mut buf = Vec::new();
    for (action, entries) in own {
        push_lp(&mut buf, action.as_str().as_bytes());
        push_list(&mut buf, "entries", entries);
    }
    buf
}

pub(super) fn ledger_bytes(entries: &BTreeMap<String, PreimageEntry<Vec<String>>>) -> Vec<u8> {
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
