//! Shared domain-scoped observation validation for typed layout operations.
//!
//! Callers enforce observation completeness and scope in their own refusal
//! order; these helpers check id shapes and retained window bindings.

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::WindowId;
use crate::session::{DomainKey, ObservedWindow};

use super::state::DomainLayout;

/// Reject empty homing ids or duplicate observed window ids.
pub(super) fn valid_observed_shapes(observed: &[ObservedWindow]) -> bool {
    let mut seen = BTreeSet::new();
    for entry in observed {
        if entry.window.0.is_empty() || entry.output.0.is_empty() || entry.workspace.0.is_empty() {
            return false;
        }
        if !seen.insert(entry.window.clone()) {
            return false;
        }
    }
    true
}

/// Domain-scoped observed/known binding with no admission: exact homing and
/// either strict exception flags or, with fixed-size admission enabled, only
/// the portable floating flag.
pub(super) fn domain_observed_known_match(
    key: &DomainKey,
    domain: &DomainLayout,
    observed: &[ObservedWindow],
    fixed_admission: bool,
) -> bool {
    domain_observed_known_match_except_fullscreen_origin(
        key,
        domain,
        observed,
        fixed_admission,
        None,
    )
}

pub(super) fn domain_observed_known_match_except_fullscreen_origin(
    key: &DomainKey,
    domain: &DomainLayout,
    observed: &[ObservedWindow],
    fixed_admission: bool,
    fullscreen_origin: Option<&WindowId>,
) -> bool {
    let by_id: BTreeMap<&WindowId, &ObservedWindow> =
        observed.iter().map(|w| (&w.window, w)).collect();
    for id in domain.leaves.keys() {
        let Some(entry) = by_id.get(id) else {
            return false;
        };
        if entry.output != key.output || entry.workspace != key.workspace {
            return false;
        }
        if fixed_admission {
            if entry.floating {
                return false;
            }
        } else if entry.flags().any() {
            return false;
        }
    }
    for (id, exception) in &domain.exceptions {
        let Some(entry) = by_id.get(id) else {
            return false;
        };
        if entry.output != key.output || entry.workspace != key.workspace {
            return false;
        }
        if fixed_admission {
            // A born-fullscreen origin has the floating placeholder but
            // truthful non-floating fullscreen observation. Focus may
            // leave that origin without treating it as a movable float.
            if entry.floating != exception.flags.floating
                && !(fullscreen_origin == Some(id) && entry.fullscreen && !entry.floating)
            {
                return false;
            }
        } else if entry.flags() != exception.flags {
            return false;
        }
    }
    true
}

/// Pointer-only observation binding tolerates overlay flags on tiled members
/// other than `subject`; `subject` itself must have no flags and exception
/// records must match their exact homing and flags.
pub(super) fn domain_pointer_observation_matches(
    key: &DomainKey,
    domain: &DomainLayout,
    observed: &[ObservedWindow],
    subject: &WindowId,
) -> bool {
    let by_id: BTreeMap<&WindowId, &ObservedWindow> =
        observed.iter().map(|w| (&w.window, w)).collect();
    for id in domain.leaves.keys() {
        let Some(entry) = by_id.get(id) else {
            return false;
        };
        if entry.output != key.output || entry.workspace != key.workspace {
            return false;
        }
        if id == subject && entry.flags().any() {
            return false;
        }
    }
    for (id, exception) in &domain.exceptions {
        let Some(entry) = by_id.get(id) else {
            return false;
        };
        if entry.output != key.output
            || entry.workspace != key.workspace
            || entry.flags() != exception.flags
        {
            return false;
        }
    }
    true
}
