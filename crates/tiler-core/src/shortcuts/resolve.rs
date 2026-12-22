//! Effective shortcut resolution: profile defaults, host capability, conflict
//! mode, primary-role mapping, user overrides, and injected host policy.
//!
//! Everything here is pure. The resolver consumes capabilities, static
//! conflicts, and live conflicts supplied by a host adapter; it never probes an
//! OS, writes a host shortcut, or turns a chord into a native input string. Host
//! identity and OS policy stay with the adapter; only portable types cross the
//! boundary.
//!
//! User overrides for supported actions are always preserved exactly, even
//! when the chord is OS-protected. Those cases surface a typed
//! [`HostConflict`] so the Apply layer can warn, request an explicit
//! confirmation, or refuse; resolution never rewrites that chord and never
//! applies a fallback to it.
//!
//! Under [`ConflictMode::KeepOs`], conflicting profile defaults are dropped
//! per chord (non-conflicting siblings survive) and only approved safe
//! fallbacks are considered. Fallback insertion happens after every action is
//! resolved, so a fallback can never displace an accepted default or an exact
//! user override because of action declaration order. A fallback target that is
//! claimed, reserved by the supplied host policy, or named by matching injected
//! live conflict evidence is skipped.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::{
    ActionId, Chord, ChordParseError, KeyCode, PhysicalChord, PhysicalModifiers,
    PrimaryModifierRole, ShortcutProfile, profile_defaults,
};

/// How profile defaults interact with known or live host OS bindings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ConflictMode {
    /// Match the reference profile and take over safe/reversible host
    /// conflicts, using explicit Apply where the host needs it.
    #[default]
    OverrideOs,
    /// Keep host OS bindings: drop conflicting defaults or use an approved
    /// safe fallback.
    KeepOs,
}

impl ConflictMode {
    /// Both modes in canonical storage order.
    pub const ALL: [Self; 2] = [Self::OverrideOs, Self::KeepOs];

    /// Canonical wire/config token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OverrideOs => "override-os",
            Self::KeepOs => "keep-os",
        }
    }

    /// Parse a canonical or legacy token. `authentic` maps to `OverrideOs`
    /// and `compatible` maps to `KeepOs` for persisted-state migration.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("override-os") || token.eq_ignore_ascii_case("authentic") {
            Some(Self::OverrideOs)
        } else if token.eq_ignore_ascii_case("keep-os") || token.eq_ignore_ascii_case("compatible")
        {
            Some(Self::KeepOs)
        } else {
            None
        }
    }
}

/// Sparse per-action user overrides layered over `(profile, conflict_mode)`:
/// - key absent: inherit the effective profile defaults;
/// - key present and empty: the action is explicitly disabled;
/// - key present and non-empty: the exact ordered custom chords.
pub type ShortcutOverrides = BTreeMap<ActionId, Vec<Chord>>;

/// Approved 0.1 host capability contract from `omnitiler-settings`.
///
/// This is the planned adapter interface, not a claim that every adapter is
/// wired in the current tree. Profile defaults and supported actions are
/// separate concepts: a host may support an action while deliberately leaving
/// it unbound until the user opts in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutHostCapabilities {
    pub supported_actions: BTreeSet<ActionId>,
    /// Supported actions that deliberately stay unbound until the user adds an
    /// explicit override.
    pub default_unbound_actions: BTreeSet<ActionId>,
    /// Allowed PrimaryModifierRole values; host policy may offer more than
    /// one.
    pub allowed_primary_roles: Vec<PrimaryModifierRole>,
    pub default_primary_role: PrimaryModifierRole,
    /// True if overriding host shortcuts requires explicit Apply/Confirm.
    pub requires_explicit_host_apply: bool,
    /// True if live OS conflict discovery is available.
    pub supports_live_conflict_probe: bool,
    /// True if the backend has reversible host mutations to restore.
    pub supports_uninstall_restore: bool,
}

impl ShortcutHostCapabilities {
    /// True when `action` is supported on this host.
    #[must_use]
    pub fn supports(&self, action: ActionId) -> bool {
        self.supported_actions.contains(&action)
    }
}

/// How severely a host conflict constrains taking a chord over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConflictSeverity {
    /// Can be cleanly overridden, non-destructively or via a reversible
    /// preimage.
    Overrideable,
    /// Overriding relocates the host holder to a known safe target.
    Relocatable,
    /// Positive live proof that interception containment is incomplete; never
    /// emitted from static policy.
    IncompleteContainment,
    /// OS-reserved lock chord requiring explicit opt-in.
    ///
    /// `KeepOs` drops the profile default; `OverrideOs` and explicit overrides
    /// may retain it as a candidate, never as permission to intercept. The
    /// host Apply layer must enforce the runtime opt-in required before arming
    /// it.
    UninterceptableOptIn,
    /// Cannot be safely cleared.
    Blocker,
}

/// How the user clears this conflict. Branch on this, never on the
/// presentation strings, to decide whether Restore helps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostConflictRemediation {
    /// Run Restore first, then Apply again: it reverts the host
    /// bindings OmniTiler still owns stripped and/or revokes the
    /// saved approvals (revocation alone, with no host writes, can be
    /// the whole remedy), after which the same Apply can proceed.
    RestoreFirst,
    /// The holder changed outside OmniTiler: return it to its original
    /// value first, then run Restore, then Apply again. Restore alone
    /// preserves the external edit, so it cannot clear this by itself.
    RestoreAfterExternalRevert,
    /// Restore does not clear this: change the chord (or, where the
    /// consequence says so, switch the OS-conflict mode).
    ChangeBinding,
}

/// One effective host conflict on an action's resolved chord.
///
/// The string fields are presentation payload from the host policy. Code must
/// branch on [`ConflictSeverity`], [`Self::safe_fallback`], and
/// [`Self::remediation`], never parse these strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConflict {
    pub action: ActionId,
    pub chord: Chord,
    pub severity: ConflictSeverity,
    /// Typed remedy for this conflict.
    pub remediation: HostConflictRemediation,
    /// Plain-English holder name.
    pub holder_label: String,
    /// Plain-English explanation of what overriding does.
    pub consequence: String,
    /// Optional approved safe fallback chord for UI/Apply reporting.
    ///
    /// Resolution substitutes fallbacks only from static approved host policy;
    /// a live conflict's fallback is advisory and is never applied blindly.
    pub safe_fallback: Option<Chord>,
    /// Optional OS Settings deep link.
    pub settings_uri: Option<String>,
}

impl HostConflict {
    /// True when this conflict must block Apply until the user changes the
    /// binding or the host state.
    #[must_use]
    pub fn is_blocker(&self) -> bool {
        self.severity == ConflictSeverity::Blocker
    }

    /// True when the apply preview should offer the Restore path for
    /// this conflict.
    #[must_use]
    pub fn offers_restore(&self) -> bool {
        matches!(
            self.remediation,
            HostConflictRemediation::RestoreFirst
                | HostConflictRemediation::RestoreAfterExternalRevert
        )
    }
}

/// Host conflict probe result for a resolved keymap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictReport {
    pub conflicts: Vec<HostConflict>,
    /// True if the live host query succeeded. False is reported honestly as
    /// unavailable, never as conflict-free.
    pub probe_complete: bool,
    pub unavailable_reason: Option<String>,
    /// Count of host shortcuts currently overridden in the durable preimage
    /// store.
    pub active_host_overrides: usize,
}

/// Effective bindings plus the typed conflicts that remain on them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedKeymap {
    pub profile: ShortcutProfile,
    pub conflict_mode: ConflictMode,
    pub primary_role: PrimaryModifierRole,
    /// Supported actions only. An action that is supported but unbound has an
    /// empty list; an unsupported action has no entry.
    pub bindings: BTreeMap<ActionId, Vec<Chord>>,
    /// Conflicts on chords that remain bound. Explicit overrides stay here
    /// even under `KeepOs`, so a user decision is never silently hidden.
    pub conflicts: Vec<HostConflict>,
}

impl ResolvedKeymap {
    /// Effective chords for `action`, or an empty slice when unbound or
    /// unsupported.
    #[must_use]
    pub fn chords(&self, action: ActionId) -> &[Chord] {
        self.bindings.get(&action).map_or(&[], Vec::as_slice)
    }

    /// Conflicts that must block Apply.
    pub fn blockers(&self) -> impl Iterator<Item = &HostConflict> {
        self.conflicts
            .iter()
            .filter(|conflict| conflict.is_blocker())
    }
}

/// Two or more effective bindings that map to the same physical chord.
///
/// `first_action == second_action` means one action lists the same chord more
/// than once. Bindings are compared after [`PrimaryModifierRole::resolve`], so
/// the check is over what the host input layer actually sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DuplicateConflict {
    pub first_action: ActionId,
    pub second_action: ActionId,
    /// The first occurrence, in catalog and chord order.
    pub chord: Chord,
    pub physical: PhysicalModifiers,
}

/// Find physical duplicate chords in `resolved`.
///
/// Both cross-action duplicates and a repeated chord inside one action are
/// reported. Results are deterministic: actions in [`ActionId`] order, then
/// chords in list order.
#[must_use]
pub fn detect_duplicates(resolved: &ResolvedKeymap) -> Vec<DuplicateConflict> {
    let mut first_seen: BTreeMap<(PhysicalModifiers, KeyCode), (ActionId, Chord)> = BTreeMap::new();
    let mut duplicates = Vec::new();

    for (&action, chords) in &resolved.bindings {
        for &chord in chords {
            let physical = resolved.primary_role.resolve(chord.modifiers);
            let key = (physical, chord.key);
            if let Some(&(first_action, first_chord)) = first_seen.get(&key) {
                duplicates.push(DuplicateConflict {
                    first_action,
                    second_action: action,
                    chord: first_chord,
                    physical,
                });
            } else {
                first_seen.insert(key, (action, chord));
            }
        }
    }

    duplicates
}

/// How a static host rule treats its physical chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepOsPolicy {
    /// Drop the default in KeepOs; keep it under OverrideOs with a warning.
    Drop,
    /// Never assign the chord from defaults; preserve explicit overrides with
    /// a warning/refusal.
    Unoverrideable,
    /// Keep the binding in both modes as an advisory conflict.
    Advisory,
}

/// One approved static host conflict supplied by a host adapter.
///
/// The chord is physical, so one rule set applies under every accepted
/// primary-role mapping. Presentation strings are host-supplied policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaticConflictRule {
    pub chord: PhysicalChord,
    pub policy: KeepOsPolicy,
    pub severity: ConflictSeverity,
    /// Approved replacement used only when this rule drops a default under
    /// [`ConflictMode::KeepOs`].
    pub fallback: Option<Chord>,
    pub holder_label: &'static str,
    pub consequence: &'static str,
    /// True when keeping the chord under `OverrideOs` (or as an explicit
    /// override) must surface a typed warning.
    pub warn_when_kept: bool,
}

/// Resolve a keymap for one profile, conflict mode, and primary role.
#[derive(Debug, Clone, Copy)]
pub struct ResolveRequest<'a> {
    pub capabilities: &'a ShortcutHostCapabilities,
    pub profile: ShortcutProfile,
    pub conflict_mode: ConflictMode,
    pub primary_role: PrimaryModifierRole,
    pub overrides: &'a ShortcutOverrides,
    /// Live conflict evidence from the host adapter; empty when unavailable.
    ///
    /// Only rows whose [`HostConflict::action`] matches the action under
    /// resolution affect it. Live evidence drops conflicting profile defaults
    /// under `KeepOs` and adds typed warnings on kept bindings. It never
    /// supplies a replacement chord: only static approved host policy can do
    /// that.
    pub live_conflicts: &'a [HostConflict],
    /// Static host policy for the active host, supplied by the adapter.
    pub static_conflicts: &'a [StaticConflictRule],
    /// Physical chords the host reserves as fallback targets.
    pub reserved_fallback_targets: &'a [PhysicalChord],
}

/// Resolution refusal caused by an inconsistent capability or override
/// request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// The role is not allowed by the supplied capabilities.
    UnsupportedPrimaryRole { role: PrimaryModifierRole },
    /// A user override chord violates the chord invariant.
    InvalidChord {
        action: ActionId,
        chord: Chord,
        reason: ChordParseError,
    },
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPrimaryRole { role } => write!(
                f,
                "primary modifier role '{}' is not allowed by the supplied capabilities",
                role.as_str()
            ),
            Self::InvalidChord {
                action,
                chord,
                reason,
            } => write!(
                f,
                "invalid override chord '{chord}' for action '{}': {reason}",
                action.as_str()
            ),
        }
    }
}

impl std::error::Error for ResolveError {}

/// Resolve the effective keymap.
///
/// The supplied capabilities decide which actions exist and which stay unbound
/// by default. Supplied static host policy decides which defaults are
/// OS-protected and which approved fallbacks exist. Live conflicts are
/// injected evidence and only affect defaults under `KeepOs`; on an explicit
/// override they add a typed warning and never change the chord list.
///
/// Every supplied override chord is validated before capability filtering, so
/// an invalid chord is refused even for an action the host does not support.
pub fn resolve_keymap(request: &ResolveRequest<'_>) -> Result<ResolvedKeymap, ResolveError> {
    validate_overrides(request.overrides)?;
    let role = request.primary_role;

    if !request.capabilities.allowed_primary_roles.contains(&role) {
        return Err(ResolveError::UnsupportedPrimaryRole { role });
    }

    let mut bindings: BTreeMap<ActionId, Vec<Chord>> = BTreeMap::new();
    let mut conflicts = Vec::new();
    let mut fallback_candidates: Vec<(ActionId, Chord)> = Vec::new();

    for action in ActionId::ALL {
        if !request.capabilities.supports(action) {
            continue;
        }

        if let Some(user_chords) = request.overrides.get(&action) {
            bindings.insert(action, user_chords.clone());
            for &chord in user_chords {
                collect_kept_warnings(
                    request.static_conflicts,
                    role,
                    &mut conflicts,
                    action,
                    chord,
                    request.live_conflicts,
                );
            }
            continue;
        }

        if request
            .capabilities
            .default_unbound_actions
            .contains(&action)
        {
            bindings.insert(action, Vec::new());
            continue;
        }

        let mut action_chords = Vec::new();
        for &chord in profile_defaults(request.profile, action) {
            let mut drop_default = false;
            let mut fallback = None;
            let mut warn_kept_rule = false;

            for rule in request.static_conflicts {
                if !rule_matches(role, chord, rule) {
                    continue;
                }
                match rule.policy {
                    KeepOsPolicy::Unoverrideable => {
                        // Never assign this chord from defaults. An explicit
                        // user override is preserved separately with a typed
                        // warning/refusal.
                        drop_default = true;
                    }
                    KeepOsPolicy::Drop => {
                        if request.conflict_mode == ConflictMode::KeepOs {
                            drop_default = true;
                            if fallback.is_none() {
                                fallback = rule.fallback;
                            }
                        } else if rule.warn_when_kept {
                            warn_kept_rule = true;
                        }
                    }
                    KeepOsPolicy::Advisory => {
                        if rule.warn_when_kept {
                            warn_kept_rule = true;
                        }
                    }
                }
            }

            let live_matched = request
                .live_conflicts
                .iter()
                .any(|conflict| live_matches(role, action, conflict, chord));
            if request.conflict_mode == ConflictMode::KeepOs && live_matched {
                drop_default = true;
            }

            if drop_default {
                if let Some(fallback_chord) = fallback {
                    fallback_candidates.push((action, fallback_chord));
                }
                continue;
            }

            action_chords.push(chord);
            if warn_kept_rule {
                for rule in request.static_conflicts {
                    if rule.warn_when_kept && rule_matches(role, chord, rule) {
                        push_conflict(&mut conflicts, host_conflict_from_rule(action, chord, rule));
                    }
                }
            }
            if request.conflict_mode == ConflictMode::OverrideOs && live_matched {
                for live in request.live_conflicts {
                    if live_matches(role, action, live, chord) {
                        push_live_conflict(&mut conflicts, action, chord, live);
                    }
                }
            }
        }

        bindings.insert(action, action_chords);
    }

    if !fallback_candidates.is_empty() {
        insert_approved_fallbacks(
            role,
            request.reserved_fallback_targets,
            request.live_conflicts,
            request.static_conflicts,
            &mut bindings,
            &mut conflicts,
            fallback_candidates,
        );
    }

    Ok(ResolvedKeymap {
        profile: request.profile,
        conflict_mode: request.conflict_mode,
        primary_role: role,
        bindings,
        conflicts,
    })
}

fn validate_overrides(overrides: &ShortcutOverrides) -> Result<(), ResolveError> {
    for (&action, chords) in overrides {
        for &chord in chords {
            chord
                .validate()
                .map_err(|reason| ResolveError::InvalidChord {
                    action,
                    chord,
                    reason,
                })?;
        }
    }
    Ok(())
}

fn collect_kept_warnings(
    static_conflicts: &[StaticConflictRule],
    role: PrimaryModifierRole,
    conflicts: &mut Vec<HostConflict>,
    action: ActionId,
    chord: Chord,
    live_conflicts: &[HostConflict],
) {
    for rule in static_conflicts {
        if rule.warn_when_kept && rule_matches(role, chord, rule) {
            push_conflict(conflicts, host_conflict_from_rule(action, chord, rule));
        }
    }
    for live in live_conflicts {
        if live_matches(role, action, live, chord) {
            push_live_conflict(conflicts, action, chord, live);
        }
    }
}

fn insert_approved_fallbacks(
    role: PrimaryModifierRole,
    reserved_targets: &[PhysicalChord],
    live_conflicts: &[HostConflict],
    static_conflicts: &[StaticConflictRule],
    bindings: &mut BTreeMap<ActionId, Vec<Chord>>,
    conflicts: &mut Vec<HostConflict>,
    fallback_candidates: Vec<(ActionId, Chord)>,
) {
    for (action, fallback) in fallback_candidates {
        if bindings
            .values()
            .flatten()
            .any(|existing| same_physical(role, *existing, fallback))
            || fallback_target_blocked(
                role,
                action,
                reserved_targets,
                static_conflicts,
                fallback,
                live_conflicts,
            )
        {
            continue;
        }
        let Some(chords) = bindings.get_mut(&action) else {
            continue;
        };
        chords.push(fallback);
        // A fallback may itself land on an advisory host rule; keep that
        // warning instead of silently arming the chord.
        collect_kept_warnings(
            static_conflicts,
            role,
            conflicts,
            action,
            fallback,
            live_conflicts,
        );
    }
}

fn fallback_target_blocked(
    role: PrimaryModifierRole,
    action: ActionId,
    reserved_targets: &[PhysicalChord],
    static_conflicts: &[StaticConflictRule],
    target: Chord,
    live_conflicts: &[HostConflict],
) -> bool {
    let physical = PhysicalChord {
        modifiers: role.resolve(target.modifiers),
        key: target.key,
    };
    if reserved_targets.contains(&physical) {
        return true;
    }
    if live_conflicts
        .iter()
        .any(|conflict| live_matches(role, action, conflict, target))
    {
        return true;
    }
    static_conflicts
        .iter()
        .any(|rule| rule.policy != KeepOsPolicy::Advisory && rule_matches(role, target, rule))
}

fn rule_matches(role: PrimaryModifierRole, chord: Chord, rule: &StaticConflictRule) -> bool {
    chord.key == rule.chord.key && role.resolve(chord.modifiers) == rule.chord.modifiers
}

fn live_matches(
    role: PrimaryModifierRole,
    action: ActionId,
    conflict: &HostConflict,
    chord: Chord,
) -> bool {
    conflict.action == action && same_physical(role, conflict.chord, chord)
}

fn same_physical(role: PrimaryModifierRole, left: Chord, right: Chord) -> bool {
    left.key == right.key && role.resolve(left.modifiers) == role.resolve(right.modifiers)
}

fn push_conflict(conflicts: &mut Vec<HostConflict>, conflict: HostConflict) {
    if !conflicts.contains(&conflict) {
        conflicts.push(conflict);
    }
}

fn push_live_conflict(
    conflicts: &mut Vec<HostConflict>,
    action: ActionId,
    chord: Chord,
    live: &HostConflict,
) {
    // `action` is already exact and `chord` is the resolved binding, so a
    // duplicate live row projects to an identical conflict. Compare before
    // cloning the presentation strings.
    let duplicate = conflicts.iter().any(|existing| {
        existing.action == action
            && existing.chord == chord
            && existing.severity == live.severity
            && existing.remediation == live.remediation
            && existing.holder_label == live.holder_label
            && existing.consequence == live.consequence
            && existing.safe_fallback == live.safe_fallback
            && existing.settings_uri == live.settings_uri
    });
    if !duplicate {
        conflicts.push(host_conflict_from_live(action, chord, live));
    }
}

fn host_conflict_from_rule(
    action: ActionId,
    chord: Chord,
    rule: &StaticConflictRule,
) -> HostConflict {
    HostConflict {
        action,
        chord,
        severity: rule.severity,
        remediation: HostConflictRemediation::ChangeBinding,
        holder_label: rule.holder_label.to_owned(),
        consequence: rule.consequence.to_owned(),
        safe_fallback: rule.fallback,
        settings_uri: None,
    }
}

fn host_conflict_from_live(action: ActionId, chord: Chord, live: &HostConflict) -> HostConflict {
    HostConflict {
        action,
        chord,
        severity: live.severity,
        remediation: live.remediation,
        holder_label: live.holder_label.clone(),
        consequence: live.consequence.clone(),
        safe_fallback: live.safe_fallback,
        settings_uri: live.settings_uri.clone(),
    }
}

#[cfg(test)]
#[path = "resolve_tests.rs"]
mod resolve_tests;
