//! Effective shortcut resolution: profile defaults, host capability, conflict
//! mode, primary-role mapping, and user overrides.
//!
//! Everything here is pure. The resolver consumes static host policy plus
//! conflicts injected by a host adapter; it never probes an OS, writes a host
//! shortcut, or turns a chord into a native input string. Host identity and the
//! primary modifier role are explicit inputs, never build-target conditionals.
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
//! claimed, reserved by the host, or named by injected live conflict evidence
//! is skipped.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::{
    ActionId, Chord, HostPlatform, KeyCode, ModifierMask, PhysicalModifiers, PrimaryModifierRole,
    ShortcutProfile, profile_defaults,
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
    /// Allowed PrimaryModifierRole values (only macOS offers more than one).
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
    /// Positive live proof of incomplete interception containment (Windows
    /// Xbox Game Bar / Xbox mode only; never emitted from static policy).
    IncompleteContainment,
    /// OS-reserved lock chord requiring explicit opt-in.
    ///
    /// `KeepOs` drops the profile default; `OverrideOs` and explicit overrides
    /// may retain it as a candidate, never as permission to intercept. The
    /// host Apply layer must enforce the runtime opt-in (`allow_win_l` on
    /// Windows) before arming it.
    UninterceptableOptIn,
    /// Cannot be safely cleared.
    Blocker,
}

/// One effective host conflict on an action's resolved chord.
///
/// The string fields are presentation payload from the host policy. Code must
/// branch on [`ConflictSeverity`] and [`Self::safe_fallback`], never parse
/// these strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConflict {
    pub action: ActionId,
    pub chord: Chord,
    pub severity: ConflictSeverity,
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
    pub host: HostPlatform,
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

/// Resolve a keymap for one host, profile, conflict mode, and primary role.
#[derive(Debug, Clone, Copy)]
pub struct ResolveRequest<'a> {
    pub host: HostPlatform,
    pub capabilities: &'a ShortcutHostCapabilities,
    pub profile: ShortcutProfile,
    pub conflict_mode: ConflictMode,
    pub primary_role: PrimaryModifierRole,
    pub overrides: &'a ShortcutOverrides,
    /// Live conflict evidence from the host adapter; empty when unavailable.
    ///
    /// Live evidence drops conflicting profile defaults under `KeepOs` and
    /// adds typed warnings on kept bindings. It never supplies a replacement
    /// chord: only static approved host policy can do that.
    pub live_conflicts: &'a [HostConflict],
}

/// Resolution refusal caused by an inconsistent host/role request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// The role is not allowed by both the supplied capabilities and the
    /// static host policy.
    UnsupportedPrimaryRole {
        host: HostPlatform,
        role: PrimaryModifierRole,
    },
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPrimaryRole { host, role } => write!(
                f,
                "primary modifier role '{}' is not allowed for host '{host:?}'",
                role.as_str()
            ),
        }
    }
}

impl std::error::Error for ResolveError {}

/// Resolve the effective keymap.
///
/// The supplied capabilities decide which actions exist. Static host policy
/// decides which defaults are OS-protected and which approved fallbacks exist.
/// Live conflicts are injected evidence and only affect defaults under
/// `KeepOs`; on an explicit override they add a typed warning and never change
/// the chord list.
pub fn resolve_keymap(request: &ResolveRequest<'_>) -> Result<ResolvedKeymap, ResolveError> {
    let host = request.host;
    let role = request.primary_role;

    if !request.capabilities.allowed_primary_roles.contains(&role)
        || !host_allowed_roles(host).contains(&role)
    {
        return Err(ResolveError::UnsupportedPrimaryRole { host, role });
    }

    let live_conflicts = request.live_conflicts;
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
                collect_kept_warnings(host, role, &mut conflicts, action, chord, live_conflicts);
            }
            continue;
        }

        if suppresses_profile_default(host, action) {
            bindings.insert(action, Vec::new());
            continue;
        }

        let mut action_chords = Vec::new();
        for &chord in profile_defaults(request.profile, action) {
            let mut drop_default = false;
            let mut fallback = None;
            let mut warn_kept_rule = false;

            for rule in static_conflicts_for(host, role) {
                if !same_physical(role, rule.chord, chord) {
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

            let live_matched = live_conflicts
                .iter()
                .any(|conflict| same_physical(role, conflict.chord, chord));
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
                for rule in static_conflicts_for(host, role) {
                    if rule.warn_when_kept && same_physical(role, rule.chord, chord) {
                        conflicts.push(host_conflict_from_rule(action, chord, rule));
                    }
                }
            }
            if request.conflict_mode == ConflictMode::OverrideOs && live_matched {
                for live in live_conflicts {
                    if same_physical(role, live.chord, chord) {
                        conflicts.push(host_conflict_from_live(action, chord, live));
                    }
                }
            }
        }

        bindings.insert(action, action_chords);
    }

    if !fallback_candidates.is_empty() {
        insert_approved_fallbacks(
            host,
            role,
            live_conflicts,
            &mut bindings,
            fallback_candidates,
        );
    }

    Ok(ResolvedKeymap {
        host,
        profile: request.profile,
        conflict_mode: request.conflict_mode,
        primary_role: role,
        bindings,
        conflicts,
    })
}

fn collect_kept_warnings(
    host: HostPlatform,
    role: PrimaryModifierRole,
    conflicts: &mut Vec<HostConflict>,
    action: ActionId,
    chord: Chord,
    live_conflicts: &[HostConflict],
) {
    for rule in static_conflicts_for(host, role) {
        if rule.warn_when_kept && same_physical(role, rule.chord, chord) {
            conflicts.push(host_conflict_from_rule(action, chord, rule));
        }
    }
    for live in live_conflicts {
        if same_physical(role, live.chord, chord) {
            conflicts.push(host_conflict_from_live(action, chord, live));
        }
    }
}

fn insert_approved_fallbacks(
    host: HostPlatform,
    role: PrimaryModifierRole,
    live_conflicts: &[HostConflict],
    bindings: &mut BTreeMap<ActionId, Vec<Chord>>,
    fallback_candidates: Vec<(ActionId, Chord)>,
) {
    for (action, fallback) in fallback_candidates {
        if bindings
            .values()
            .flatten()
            .any(|existing| same_physical(role, *existing, fallback))
            || fallback_target_blocked(host, role, fallback, live_conflicts)
        {
            continue;
        }
        if let Some(chords) = bindings.get_mut(&action) {
            chords.push(fallback);
        }
    }
}

fn fallback_target_blocked(
    host: HostPlatform,
    role: PrimaryModifierRole,
    target: Chord,
    live_conflicts: &[HostConflict],
) -> bool {
    if host == HostPlatform::Windows && is_reserved_windows_fallback_target(role, target) {
        return true;
    }
    if live_conflicts
        .iter()
        .any(|conflict| same_physical(role, conflict.chord, target))
    {
        return true;
    }
    static_conflicts_for(host, role).any(|rule| {
        rule.policy != KeepOsPolicy::Advisory && same_physical(role, rule.chord, target)
    })
}

fn is_reserved_windows_fallback_target(role: PrimaryModifierRole, target: Chord) -> bool {
    [
        chord_of(PC, KeyCode::ArrowLeft),
        chord_of(PC, KeyCode::ArrowRight),
        chord_of(PC, KeyCode::KeyD),
    ]
    .iter()
    .any(|reserved| same_physical(role, *reserved, target))
}

fn same_physical(role: PrimaryModifierRole, left: Chord, right: Chord) -> bool {
    left.key == right.key && role.resolve(left.modifiers) == role.resolve(right.modifiers)
}

fn host_conflict_from_rule(action: ActionId, chord: Chord, rule: &StaticConflict) -> HostConflict {
    HostConflict {
        action,
        chord,
        severity: rule.severity,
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
        holder_label: live.holder_label.clone(),
        consequence: live.consequence.clone(),
        safe_fallback: live.safe_fallback,
        settings_uri: live.settings_uri.clone(),
    }
}

// ---------------------------------------------------------------------------
// Approved host capability audit
// ---------------------------------------------------------------------------

/// Approved 0.1 target capability helper.
///
/// This documents the planned adapter contract. It does not assert that the
/// shipped macOS/GNOME adapters already wire every listed action.
#[must_use]
pub fn host_capabilities(host: HostPlatform) -> ShortcutHostCapabilities {
    let supported_actions = ActionId::ALL
        .into_iter()
        .filter(|&action| host_supports_action(host, action))
        .collect();

    ShortcutHostCapabilities {
        supported_actions,
        allowed_primary_roles: host_allowed_roles(host).to_vec(),
        default_primary_role: host_default_role(host),
        requires_explicit_host_apply: host != HostPlatform::Windows,
        supports_live_conflict_probe: host != HostPlatform::MacOs,
        // All four backends have reversible host mutations: KDE/GNOME/JSON
        // preimages, Windows session snap-back, macOS SkyLight preimages.
        supports_uninstall_restore: true,
    }
}

/// True when the approved 0.1 catalog supports `action` on `host`.
///
/// KDE and GNOME leave the two launcher actions host-gated in 0.1. Windows
/// supports the full catalog. macOS supports a strict subset; its launchers
/// are supported but unbound by default (see [`suppresses_profile_default`]).
#[must_use]
pub fn host_supports_action(host: HostPlatform, action: ActionId) -> bool {
    match host {
        HostPlatform::Kde | HostPlatform::Gnome => {
            !matches!(action, ActionId::LaunchBrowser | ActionId::LaunchTerminal)
        }
        HostPlatform::Windows => true,
        HostPlatform::MacOs => !matches!(
            action,
            ActionId::ToggleSticky
                | ActionId::ToggleFullscreen
                | ActionId::WorkspaceSendPrev
                | ActionId::WorkspaceSendNext
                | ActionId::WorkspaceStayTrailing
                | ActionId::WorkspaceStayPrev
                | ActionId::WorkspaceStayNext
                | ActionId::SendOutputLeft
                | ActionId::SendOutputDown
                | ActionId::SendOutputUp
                | ActionId::SendOutputRight
                | ActionId::SendOutputLeftStay
                | ActionId::SendOutputDownStay
                | ActionId::SendOutputUpStay
                | ActionId::SendOutputRightStay
                | ActionId::MigrateWorkspaceLeft
                | ActionId::MigrateWorkspaceDown
                | ActionId::MigrateWorkspaceUp
                | ActionId::MigrateWorkspaceRight
        ),
    }
}

/// True when `action` is supported but deliberately unbound by profile
/// defaults on `host`.
///
/// macOS launchers are configurable but unbound in both conflict modes; that
/// is a default decision, not a capability omission. Explicit user overrides
/// still resolve normally.
#[must_use]
pub fn suppresses_profile_default(host: HostPlatform, action: ActionId) -> bool {
    matches!(
        (host, action),
        (
            HostPlatform::MacOs,
            ActionId::LaunchBrowser | ActionId::LaunchTerminal
        )
    )
}

fn host_allowed_roles(host: HostPlatform) -> &'static [PrimaryModifierRole] {
    match host {
        HostPlatform::Kde | HostPlatform::Gnome | HostPlatform::Windows => SUPER_ONLY_ROLES,
        HostPlatform::MacOs => MACOS_ROLES,
    }
}

fn host_default_role(host: HostPlatform) -> PrimaryModifierRole {
    match host {
        HostPlatform::Kde | HostPlatform::Gnome | HostPlatform::Windows => {
            PrimaryModifierRole::Super
        }
        HostPlatform::MacOs => PrimaryModifierRole::Control,
    }
}

static SUPER_ONLY_ROLES: &[PrimaryModifierRole] = &[PrimaryModifierRole::Super];
static MACOS_ROLES: &[PrimaryModifierRole] = &[
    PrimaryModifierRole::Control,
    PrimaryModifierRole::Command,
    PrimaryModifierRole::Option,
];

// ---------------------------------------------------------------------------
// Static host conflict policy
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeepOsPolicy {
    /// Drop the default in KeepOs; keep it under OverrideOs with a warning.
    Drop,
    /// Never assign the chord from defaults; preserve explicit overrides with
    /// a warning/refusal.
    Unoverrideable,
    /// Keep the binding in both modes as an advisory conflict.
    Advisory,
}

#[derive(Debug, Clone, Copy)]
struct StaticConflict {
    chord: Chord,
    policy: KeepOsPolicy,
    severity: ConflictSeverity,
    fallback: Option<Chord>,
    holder_label: &'static str,
    consequence: &'static str,
    warn_when_kept: bool,
}

const TAKE_OVER_CONSEQUENCE: &str = "This host chord may be taken over while OmniTiler owns the binding, subject to the host Apply step.";
const RELOCATE_CONSEQUENCE: &str = "The host holder may be relocated through the approved Apply flow; preview makes no host change.";
const LOCK_BLOCKED_CONSEQUENCE: &str =
    "This lock chord is reserved by the host; OmniTiler does not replace the host holder.";
const LOCK_OPT_IN_CONSEQUENCE: &str = "This lock chord is reserved by the host. An explicit override stays pending until the host Apply layer confirms the experimental opt-in.";
const ADVISORY_CONSEQUENCE: &str = "Application-level shortcut; OmniTiler may take precedence while active, subject to the host Apply step.";

const P: ModifierMask = ModifierMask {
    primary: true,
    ctrl: false,
    alt: false,
    shift: false,
};
const PS: ModifierMask = ModifierMask {
    primary: true,
    ctrl: false,
    alt: false,
    shift: true,
};
const PC: ModifierMask = ModifierMask {
    primary: true,
    ctrl: true,
    alt: false,
    shift: false,
};
const PCS: ModifierMask = ModifierMask {
    primary: true,
    ctrl: true,
    alt: false,
    shift: true,
};
const PA: ModifierMask = ModifierMask {
    primary: true,
    ctrl: false,
    alt: true,
    shift: false,
};

const fn chord_of(modifiers: ModifierMask, key: KeyCode) -> Chord {
    Chord { modifiers, key }
}

const fn drop_rule(chord: Chord, holder_label: &'static str) -> StaticConflict {
    StaticConflict {
        chord,
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::Overrideable,
        fallback: None,
        holder_label,
        consequence: TAKE_OVER_CONSEQUENCE,
        warn_when_kept: true,
    }
}

const fn relocatable_rule(chord: Chord, holder_label: &'static str) -> StaticConflict {
    StaticConflict {
        chord,
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::Relocatable,
        fallback: None,
        holder_label,
        consequence: RELOCATE_CONSEQUENCE,
        warn_when_kept: true,
    }
}

const fn fallback_rule(
    chord: Chord,
    holder_label: &'static str,
    fallback: Chord,
) -> StaticConflict {
    StaticConflict {
        chord,
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::Overrideable,
        fallback: Some(fallback),
        holder_label,
        consequence: TAKE_OVER_CONSEQUENCE,
        warn_when_kept: true,
    }
}

/// Xbox static policy exists only so `KeepOs` can apply approved fallbacks.
/// Its warning is positive-only, so static policy never produces
/// `IncompleteContainment` or any Xbox warning.
const fn positive_only_fallback_rule(
    chord: Chord,
    holder_label: &'static str,
    fallback: Chord,
) -> StaticConflict {
    StaticConflict {
        chord,
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::Overrideable,
        fallback: Some(fallback),
        holder_label,
        consequence: "Xbox capture containment is unproven without positive evidence.",
        warn_when_kept: false,
    }
}

const fn blocker_rule(chord: Chord, holder_label: &'static str) -> StaticConflict {
    StaticConflict {
        chord,
        policy: KeepOsPolicy::Unoverrideable,
        severity: ConflictSeverity::Blocker,
        fallback: None,
        holder_label,
        consequence: LOCK_BLOCKED_CONSEQUENCE,
        warn_when_kept: true,
    }
}

const fn opt_in_rule(chord: Chord, holder_label: &'static str) -> StaticConflict {
    StaticConflict {
        chord,
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::UninterceptableOptIn,
        fallback: None,
        holder_label,
        consequence: LOCK_OPT_IN_CONSEQUENCE,
        warn_when_kept: true,
    }
}

const fn advisory_rule(chord: Chord, holder_label: &'static str) -> StaticConflict {
    StaticConflict {
        chord,
        policy: KeepOsPolicy::Advisory,
        severity: ConflictSeverity::Overrideable,
        fallback: None,
        holder_label,
        consequence: ADVISORY_CONSEQUENCE,
        warn_when_kept: true,
    }
}

macro_rules! drop_keys {
    ($mask:expr, $holder:literal; $($key:ident),+ $(,)?) => {
        [$(drop_rule(chord_of($mask, KeyCode::$key), $holder)),+]
    };
}

fn static_conflict_groups(
    host: HostPlatform,
    role: PrimaryModifierRole,
) -> &'static [&'static [StaticConflict]] {
    match (host, role) {
        (HostPlatform::Kde, PrimaryModifierRole::Super) => KDE_CONFLICT_GROUPS,
        (HostPlatform::Gnome, PrimaryModifierRole::Super) => GNOME_CONFLICT_GROUPS,
        (HostPlatform::Windows, PrimaryModifierRole::Super) => WINDOWS_CONFLICT_GROUPS,
        (HostPlatform::MacOs, PrimaryModifierRole::Control) => MACOS_CONTROL_CONFLICT_GROUPS,
        (HostPlatform::MacOs, PrimaryModifierRole::Command) => MACOS_COMMAND_CONFLICT_GROUPS,
        (HostPlatform::MacOs, PrimaryModifierRole::Option) => &[],
        // Rejected before resolution by role validation; kept explicit so a
        // future host/role must state its policy instead of inheriting one.
        _ => &[],
    }
}

fn static_conflicts_for(
    host: HostPlatform,
    role: PrimaryModifierRole,
) -> impl Iterator<Item = &'static StaticConflict> {
    static_conflict_groups(host, role).iter().copied().flatten()
}

static KDE_CONFLICT_GROUPS: &[&[StaticConflict]] = &[
    &[relocatable_rule(
        chord_of(P, KeyCode::KeyL),
        "KDE Lock Session",
    )],
    &[drop_rule(chord_of(P, KeyCode::KeyG), "KDE Grid View")],
    &drop_keys!(P, "KDE Quick Tile"; ArrowLeft, ArrowDown, ArrowUp, ArrowRight),
    &[
        drop_rule(chord_of(PS, KeyCode::ArrowLeft), "KDE Previous Screen"),
        drop_rule(chord_of(PS, KeyCode::ArrowRight), "KDE Next Screen"),
        drop_rule(chord_of(PA, KeyCode::KeyK), "KDE Keyboard Layout Switcher"),
        drop_rule(chord_of(PA, KeyCode::KeyL), "KDE Keyboard Layout Switcher"),
    ],
    &drop_keys!(PA, "KDE Window Switcher"; ArrowLeft, ArrowDown, ArrowUp, ArrowRight),
    &drop_keys!(PC, "KDE Desktop Navigation"; ArrowLeft, ArrowDown, ArrowUp, ArrowRight),
    &drop_keys!(PCS, "KDE Desktop Move"; ArrowLeft, ArrowDown, ArrowUp, ArrowRight),
    &[
        drop_rule(chord_of(P, KeyCode::KeyV), "KDE Clipboard"),
        drop_rule(chord_of(P, KeyCode::KeyE), "KDE File Manager"),
        drop_rule(chord_of(P, KeyCode::KeyQ), "KDE Activities"),
    ],
];

static GNOME_CONFLICT_GROUPS: &[&[StaticConflict]] = &[
    &[blocker_rule(
        chord_of(P, KeyCode::KeyL),
        "GNOME Lock Screen",
    )],
    &[
        drop_rule(chord_of(P, KeyCode::KeyH), "GNOME Minimize"),
        drop_rule(chord_of(P, KeyCode::KeyM), "GNOME Message Tray"),
        drop_rule(chord_of(P, KeyCode::KeyV), "GNOME Message Tray"),
    ],
    &drop_keys!(P, "GNOME Window Tiling"; ArrowLeft, ArrowDown, ArrowUp, ArrowRight),
    &drop_keys!(PS, "GNOME Move to Monitor"; ArrowLeft, ArrowDown, ArrowUp, ArrowRight),
    &[drop_rule(
        chord_of(PS, KeyCode::Space),
        "GNOME Input Source",
    )],
    &drop_keys!(P, "GNOME Application Switch"; Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9),
];

static WINDOWS_CONFLICT_GROUPS: &[&[StaticConflict]] = &[
    &[
        drop_rule(chord_of(P, KeyCode::KeyH), "Windows Voice Typing"),
        drop_rule(chord_of(P, KeyCode::KeyJ), "Windows System Shortcut"),
        drop_rule(chord_of(P, KeyCode::KeyK), "Windows System Shortcut"),
        opt_in_rule(chord_of(P, KeyCode::KeyL), "Windows Lock Screen"),
        drop_rule(chord_of(P, KeyCode::KeyM), "Windows Minimize All"),
        drop_rule(chord_of(P, KeyCode::KeyO), "Windows Orientation Lock"),
        drop_rule(chord_of(P, KeyCode::KeyY), "Windows System Shortcut"),
        drop_rule(chord_of(P, KeyCode::KeyB), "Windows Notification Area"),
        drop_rule(chord_of(P, KeyCode::KeyT), "Windows Taskbar"),
    ],
    &drop_keys!(P, "Windows Snap"; ArrowLeft, ArrowDown, ArrowUp, ArrowRight),
    &drop_keys!(PS, "Windows Move to Monitor"; ArrowLeft, ArrowDown, ArrowUp, ArrowRight),
    &drop_keys!(P, "Windows Taskbar"; Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, Digit0),
    &drop_keys!(PS, "Windows New Instance"; Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, Digit0),
    &[
        drop_rule(chord_of(PC, KeyCode::ArrowLeft), "Windows Virtual Desktop"),
        drop_rule(chord_of(PC, KeyCode::ArrowRight), "Windows Virtual Desktop"),
        positive_only_fallback_rule(
            chord_of(P, KeyCode::KeyG),
            "Xbox Game Bar",
            chord_of(PC, KeyCode::KeyG),
        ),
        positive_only_fallback_rule(
            chord_of(P, KeyCode::F11),
            "Xbox Mode",
            chord_of(PC, KeyCode::F11),
        ),
        fallback_rule(
            chord_of(P, KeyCode::KeyV),
            "Windows Clipboard History",
            chord_of(PC, KeyCode::KeyV),
        ),
        fallback_rule(
            chord_of(P, KeyCode::KeyF),
            "Windows Feedback Hub",
            chord_of(PC, KeyCode::KeyF),
        ),
        fallback_rule(
            chord_of(P, KeyCode::KeyE),
            "Windows File Explorer",
            chord_of(PC, KeyCode::KeyE),
        ),
        fallback_rule(
            chord_of(P, KeyCode::KeyQ),
            "Windows Search",
            chord_of(PC, KeyCode::KeyQ),
        ),
        fallback_rule(
            chord_of(PS, KeyCode::Space),
            "Windows Input Language",
            chord_of(PCS, KeyCode::Space),
        ),
    ],
];

static MACOS_CONTROL_CONFLICT_GROUPS: &[&[StaticConflict]] = &[
    &drop_keys!(P, "macOS Mission Control"; ArrowLeft, ArrowDown, ArrowUp, ArrowRight),
    &drop_keys!(P, "macOS Desktop Shortcut"; Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, Digit0),
];

static MACOS_COMMAND_CONFLICT_GROUPS: &[&[StaticConflict]] = &[&[
    advisory_rule(chord_of(P, KeyCode::KeyQ), "macOS Application Shortcuts"),
    advisory_rule(chord_of(P, KeyCode::KeyH), "macOS Application Shortcuts"),
    advisory_rule(chord_of(P, KeyCode::KeyM), "macOS Application Shortcuts"),
]];

#[cfg(test)]
#[path = "resolve_tests.rs"]
mod resolve_tests;
