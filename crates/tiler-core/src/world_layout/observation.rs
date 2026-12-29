//! Shared domain-scoped observation validation for typed layout operations.
//!
//! Callers enforce observation completeness and scope in their own refusal
//! order; these helpers check id shapes and retained window bindings.

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::WindowId;
use crate::session::{DomainKey, ObservedWindow};

use super::state::{DomainException, DomainLayout};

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

/// Whether `entry` truthfully shows the born-fullscreen hold carried by
/// `exception`: the retained floating placeholder against a non-floating
/// fullscreen observation (maximized/sticky tolerated, matching the old
/// focus comparison; the provenance mint itself remains non-sticky).
/// Gated on the record's internal provenance, never inferred from the
/// observation alone, so a genuine float observed non-floating
/// fullscreen still mismatches. Bystander/focus binding only; subject
/// eligibility uses [`born_fullscreen_subject_observation_matches`].
pub(super) fn born_fullscreen_observation_matches(
    exception: &DomainException,
    entry: &ObservedWindow,
) -> bool {
    exception.born_fullscreen_hold && !entry.floating && entry.fullscreen
}

/// Subject-send eligibility for a born hold: same truthful observation,
/// additionally requiring non-maximized and non-sticky (unchanged
/// published behaviour).
pub(super) fn born_fullscreen_subject_observation_matches(
    exception: &DomainException,
    entry: &ObservedWindow,
) -> bool {
    born_fullscreen_observation_matches(exception, entry) && !entry.maximized && !entry.sticky
}

/// Whether an observed entry binds a retained exception record. With
/// fixed-size admission only the portable floating flag binds; otherwise
/// flags bind exactly. A born-fullscreen hold additionally binds its
/// truthful non-floating fullscreen observation in both modes.
pub(super) fn exception_observation_matches(
    exception: &DomainException,
    entry: &ObservedWindow,
    fixed_admission: bool,
) -> bool {
    if fixed_admission {
        entry.floating == exception.flags.floating
            || born_fullscreen_observation_matches(exception, entry)
    } else {
        entry.flags() == exception.flags || born_fullscreen_observation_matches(exception, entry)
    }
}

/// Bystander binding: the base [`exception_observation_matches`], plus a
/// truthful non-floating fullscreen observation for a retained capacity
/// float in `domain`. Homing is checked by callers.
pub(super) fn bystander_exception_observation_matches(
    exception: &DomainException,
    entry: &ObservedWindow,
    fixed_admission: bool,
    domain: &DomainLayout,
) -> bool {
    exception_observation_matches(exception, entry, fixed_admission)
        || (!entry.floating && entry.fullscreen && domain.capacity_floats.contains(&entry.window))
}

/// Domain-scoped observed/known binding with no admission: exact homing and
/// either strict exception flags or, with fixed-size admission enabled, only
/// the portable floating flag. A retained capacity float additionally binds
/// its truthful non-floating fullscreen observation.
pub(super) fn domain_observed_known_match(
    key: &DomainKey,
    domain: &DomainLayout,
    observed: &[ObservedWindow],
    fixed_admission: bool,
) -> bool {
    let by_id: BTreeMap<&WindowId, &ObservedWindow> =
        observed.iter().map(|w| (&w.window, w)).collect();
    for id in domain.leaves.keys() {
        if domain.suppressed_leaves.contains(id) {
            continue;
        }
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
        if entry.output != key.output
            || entry.workspace != key.workspace
            || !bystander_exception_observation_matches(exception, entry, fixed_admission, domain)
        {
            return false;
        }
    }
    true
}

/// Pointer-only observation binding tolerates overlay flags on tiled members
/// other than `subject`; `subject` itself must have no flags and exception
/// records must match their exact homing and flags (a born-fullscreen hold
/// or a retained capacity float additionally binds its truthful
/// non-floating fullscreen observation).
pub(super) fn domain_pointer_observation_matches(
    key: &DomainKey,
    domain: &DomainLayout,
    observed: &[ObservedWindow],
    subject: &WindowId,
) -> bool {
    let by_id: BTreeMap<&WindowId, &ObservedWindow> =
        observed.iter().map(|w| (&w.window, w)).collect();
    for id in domain.leaves.keys() {
        if domain.suppressed_leaves.contains(id) {
            continue;
        }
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
            || !bystander_exception_observation_matches(exception, entry, false, domain)
        {
            return false;
        }
    }
    true
}
