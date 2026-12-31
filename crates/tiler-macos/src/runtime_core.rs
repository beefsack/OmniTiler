#![forbid(unsafe_code)]

//! Phase 1 core adapter: pure retained observation state plus the shared
//! wire-flag normalization. No threads, locks, or sinks: owners in
//! [`crate::runtime_thread`] own these values and drive them; reports are
//! built by [`crate::world_builder`] over this retained truth.

use std::collections::{BTreeMap, BTreeSet};

use tiler_core::{
    directional::{OutputId, WindowId, WorkspaceId},
    geometry::Rect,
    session::{DomainKey, OutputDomain},
    size_hints::WindowSizeHints,
    world_report::{NativeWorkspaceFact, VisibilityFact, WindowFact},
};

use crate::runtime_types::{
    CgAliveDetail, NativeContext, ObservedWindow, PHASE1_GAP, ScopedWindowMeta, parse_window_id,
    window_id,
};

// -- Engine retained state -----------------------------------------------------

/// Core-session lifetime for one observed window, read from the last
/// applied world reply's desired rows by lifetime (never an adapter map).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg(test)]
pub(crate) struct KnownState {
    pub exception: bool,
    /// Session holds a floating placement for this window (intentional
    /// ToggleFloat or lifecycle-admitted float). Born-fullscreen holds and
    /// fresh-admitted floats carry no placement — this is what lets the
    /// wire echo tell a user float (persist) from a hold exit (tile).
    pub placed: bool,
}

/// Wire flags for one observed window: the truthful classifier facts plus
/// the intentional-float echo over core-session lifetime. Fullscreen and
/// hints always ride truthfully and are NOT decided here.
///
/// - Born fullscreen arrives truthfully with no synthetic floating: the
///   core holds first-seen fullscreen windows slotless itself (D5), and a
///   retained fullscreen transition keeps its reserved slot in plan truth
///   with no geometry writes. The adapter keeps no slot, member, or
///   lifetime maps for this decision.
/// - Retained intentional floats with a session placement
///   re-assert across observations: macOS has no AX-level float state, so
///   without this echo the next converge would read the floated window as
///   tiled and revert the exception (KWin/Windows parity, where the
///   compositor reports the float natively). Placement-less holds (born
///   fullscreen, fresh-admitted floats) still report truthfully, so hold
///   exits tile. Never gains provenance: `fixed_auto` is always false, the
///   core owns the automatic marker from admission hints.
/// - Classified floats ride truthfully; first-sight fixed hints ride as
///   plain tiles on the wire and the core admits them automatic (D1/D8).
#[must_use]
#[cfg(test)]
pub(crate) fn normalize_wire_flags(
    floating_cls: bool,
    fullscreen: bool,
    known: &KnownState,
) -> (bool, bool) {
    if known.exception && !fullscreen && !floating_cls && known.placed {
        return (true, false);
    }
    (floating_cls, false)
}

pub(crate) struct RetainedApp {
    pub(crate) generation: u64,
    pub(crate) seq_last: u64,
    pub(crate) cmd_counter: u64,
    pub(crate) windows: Vec<ObservedWindow>,
    pub(crate) focused_wid: Option<u32>,
    /// Authoritative per-PID native roster: every known window id plus its
    /// latest plain facts. Only this PID's accepted covering snapshot,
    /// explicit close, terminate, or relaunch updates it. Refused or
    /// non-covering reads keep prior identity. `windows` above is a derived
    /// projection of homed members, never a second policy owner.
    pub(crate) roster: BTreeMap<u32, RosterEntry>,
    /// Per-app incomplete hold: true while the last read for this PID was
    /// refused or non-covering. Cleared only by the same PID's fresh
    /// covering read, never by unrelated PIDs or the session gap flag.
    pub(crate) roster_incomplete: bool,
    /// Diagnostic real cause for the hold (classifier token or read cause).
    pub(crate) roster_cause: String,
}

/// One roster row: latest plain facts for a known window id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RosterEntry {
    pub(crate) observed: Option<ObservedWindow>,
    /// Normalized membership: exactly one observed SID homed in the current
    /// context, else empty (unknown). Multi-Space, empty, and unhomed all
    /// map to unknown, never a guessed home.
    pub(crate) spaces: Vec<u64>,
    /// Exact singleton fullscreen SID from this lifetime's covering snapshot.
    /// Reuse only against the same topology revision and complete roster.
    pub(crate) detached_membership: Option<(u64, u64)>,
    pub(crate) fullscreen_meta: bool,
    pub(crate) minimized_meta: bool,
    pub(crate) hidden_meta: bool,
    /// Classifier exclusion cause when omitted (minimized/hidden sources
    /// mint minimized lifetimes; other causes hold without homing).
    pub(crate) excluded: Option<crate::classifier::ExcludeReason>,
    /// Raw neutral facts for v4 core classification (never policy echoes,
    /// never inferred from the disposition): raw `AXRole`, raw `AXModal`,
    /// raw `AXSize` settability, raw `kCGWindowLayer`, owner bundle ID, and
    /// neutral activation policy. `None` is honest unknown.
    pub(crate) role: Option<String>,
    pub(crate) subrole: Option<String>,
    pub(crate) modal: Option<bool>,
    pub(crate) resizable: Option<bool>,
    pub(crate) layer: Option<i32>,
    pub(crate) app_id: Option<String>,
    pub(crate) activation_policy: Option<tiler_core::world_report::ActivationPolicy>,
}

impl RosterEntry {
    /// Neutral raw facts for one roster row, keyed lookup for the v4
    /// report builder. Minimized/hidden-app exclusions carry their
    /// retained raw legs (never a fabricated row: only actually read legs,
    /// null when unknown); all other exclusions carry no facts (omission).
    /// Unobserved rows carry whatever raw legs are known.
    pub(crate) fn raw_facts(&self) -> crate::runtime_types::WindowRawFacts {
        use crate::classifier::ExcludeReason;
        match self.excluded {
            Some(ExcludeReason::Minimized | ExcludeReason::HiddenApp) => {
                crate::runtime_types::WindowRawFacts {
                    role: self.role.clone(),
                    subrole: self.subrole.clone(),
                    modal: self.modal,
                    resizable: self.resizable,
                    layer: self.layer,
                    app_id: self.app_id.clone(),
                    activation_policy: self.activation_policy,
                    host_hidden: Some(self.hidden_meta),
                    fullscreen: Some(self.fullscreen_meta),
                }
            }
            Some(_) => crate::runtime_types::WindowRawFacts::default(),
            None => crate::runtime_types::WindowRawFacts {
                role: self.role.clone(),
                subrole: self.subrole.clone(),
                modal: self.modal,
                resizable: self.resizable,
                layer: self.layer,
                app_id: self.app_id.clone(),
                activation_policy: self.activation_policy,
                host_hidden: Some(self.hidden_meta),
                fullscreen: Some(self.fullscreen_meta),
            },
        }
    }
}

/// Native-mode explicit minimized lifetime from classifier exclusions,
/// keyed by runtime window id (`"<pid>_<wid>"`). Refreshed per scoped
/// observation from last-known homing; reported as an explicit hidden-lane
/// [`WindowFact`] (never silent absence, never inferred close).
/// `minimized` is the truthful `AXMinimized` leg and `host_hidden` the
/// truthful owner-hidden leg (a hidden-app row reads `minimized: false`,
/// `host_hidden: true` — never a hidden-equals-minimized echo). The
/// remaining raw legs ride as actually read (null when unknown; never a
/// default role, never a policy classification). `maximized`/`sticky`
/// stay null per contract in the emitted fact. Replaces the retired
/// shared `MinimizedEntry`: the minimized home is native vocabulary
/// (output plus native Space id); the core derives the logical homing
/// from its own adoption mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MinimizedRecord {
    pub window: WindowId,
    pub output: OutputId,
    pub workspace: WorkspaceId,
    pub sticky: bool,
    pub minimized: bool,
    pub host_hidden: bool,
    pub fullscreen: bool,
    pub process_id: Option<String>,
    pub role: Option<String>,
    pub subrole: Option<String>,
    pub modal: Option<bool>,
    pub resizable: Option<bool>,
    pub layer: Option<i32>,
    pub app_id: Option<String>,
    pub activation_policy: Option<tiler_core::world_report::ActivationPolicy>,
}

#[derive(Default)]
pub(crate) struct RetainedCore {
    pub(crate) apps: BTreeMap<u32, RetainedApp>,
    /// Observed focus truth: set/cleared only by typed AX observations,
    /// never by plans. A dispatched (planned) focus that is dropped or never
    /// observed must not advance this; input acts on this subject.
    pub(crate) observed_focus: Option<WindowId>,
    /// Foreground provenance for the v4 `foregroundKnown` bit: true only on
    /// proven bound agreement (focused route) or genuine windowless (NoValue
    /// on both legs with stable frontmost). Unsupported/unreadable/stale/
    /// foreign/missing-membership stays false (unknown) with empty focus.
    /// `false` always pairs with empty focus; non-empty focus always pairs
    /// with true (see the world-runtime producer).
    pub(crate) observed_focus_known: bool,
    /// PID whose proven-windowless read established a known-none
    /// (`observed_focus` empty + known): that frontmost app had no
    /// focused window at proof time. Only meaningful for known-none;
    /// a later bind may claim known-none only when the live frontmost
    /// still names this PID (mismatch reads as unknown).
    pub(crate) observed_focus_proving_pid: Option<u32>,
    pub(crate) focus_seq: u64,
    /// Native-mode window→domain homing, keyed by runtime window id
    /// (`"<pid>_<wid>"`). Refreshed on every scoped observation (members
    /// only) and pruned per reporting PID, so input subjects always resolve
    /// against current homing — never a stale domain.
    pub(crate) window_domains: BTreeMap<String, DomainKey>,
    /// Native-mode topology revision of the last dispatched report (`0`
    /// until the first). Fences drag-drop press revisions against
    /// mid-gesture resnapshots.
    pub(crate) native_revision: u64,
    /// Native-mode known domains (key plus authoritative bounds) for the
    /// read-only occupancy grouping and minimized-home validity. Refreshed
    /// from the dispatch context on every world report.
    pub(crate) known_domains: BTreeMap<DomainKey, OutputDomain>,
    /// Native-mode explicit minimized lifetimes from classifier exclusions,
    /// keyed by runtime window id (`"<pid>_<wid>"`). Refreshed per scoped
    /// observation from last-known homing; reported as explicit world
    /// minimized entries (never silent absence, never inferred close).
    pub(crate) minimized: BTreeMap<String, MinimizedRecord>,
    /// Keyboard-resize repeat cursor (Windows `ResizeRepeat` parity,
    /// macOS-local): the press index for the next resize dispatch. Key-up
    /// never resets it — like KDE/Windows, only a focused-window, direction,
    /// or mode mismatch restarts the shared 12/14/16/18/20px schedule (see
    /// [`resize_repeat_next`]). No fingerprint input, matching the Windows
    /// rows (an own-write fingerprint reset would restart the mandated
    /// schedule after the first press; external drift fails closed at the
    /// Engine and the next press restarts).
    pub(crate) resize_repeat: Option<ResizeRepeat>,
}

/// Exact KDE `requestResize` / Windows `ResizeRepeat` repeat tracker
/// (portable pure step, macOS-local copy — no shared helper exists in
/// `tiler-core`, and the Windows rows are local too): the press index for
/// one keyboard-resize dispatch plus the stored repeat state for the next
/// press. Continues only when the focused window, direction, and mode all
/// match the stored press; any focus/direction/mode change restarts at 0.
/// Wire tokens throughout (`left`/`right`/`up`/`down`,
/// `outwards`/`inwards`) so the engine dispatcher shares this exact rule
/// with no duplication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResizeRepeat {
    pub focused: String,
    pub direction: String,
    pub mode: String,
    pub next: u32,
}

/// Next keyboard-resize press index plus the stored state for the following
/// press. See [`ResizeRepeat`] for the exact continuation rule.
#[must_use]
pub(crate) fn resize_repeat_next(
    prev: Option<ResizeRepeat>,
    focused: &str,
    direction: &str,
    mode: &str,
) -> (u32, ResizeRepeat) {
    if let Some(state) = prev
        && state.focused == focused
        && state.direction == direction
        && state.mode == mode
    {
        let index = state.next;
        return (
            index,
            ResizeRepeat {
                focused: state.focused,
                direction: state.direction,
                mode: state.mode,
                next: index.saturating_add(1),
            },
        );
    }
    (
        0,
        ResizeRepeat {
            focused: focused.to_owned(),
            direction: direction.to_owned(),
            mode: mode.to_owned(),
            next: 1,
        },
    )
}

/// Clear observed focus when it points into `pid` (authoritative loss:
/// terminate, relaunch, or an observation that no longer reports it).
/// A clearing loss is unknown-empty: the provenance bit clears with it.
/// A non-clearing call (focus elsewhere or already empty) leaves provenance
/// untouched so a background unknown never clobbers proven truth.
pub(crate) fn clear_focus_into(retained: &mut RetainedCore, pid: u32) {
    let inside = retained
        .observed_focus
        .as_ref()
        .and_then(|w| parse_window_id(&w.0))
        .is_some_and(|(fpid, _)| fpid == pid);
    if inside {
        retained.observed_focus = None;
        retained.observed_focus_known = false;
        retained.observed_focus_proving_pid = None;
    }
}

impl RetainedCore {
    /// Whether the retained focus provenance may be claimed as known
    /// against a live frontmost PID. A bound focus claims known on its
    /// own provenance bit. Known-none additionally requires the proving
    /// PID to still be the frontmost: a proof made under app P never
    /// binds as known-none while app Q is frontmost (mismatch is
    /// unknown, never a guessed baseline).
    pub(crate) fn observed_focus_known_for(&self, frontmost_pid: Option<u32>) -> bool {
        if self.observed_focus.is_some() {
            return self.observed_focus_known;
        }
        self.observed_focus_known
            && frontmost_pid.is_some()
            && self.observed_focus_proving_pid == frontmost_pid
    }
}

/// Adapter-side core-delivery lifetime memory for wire-flag
/// normalization: the last applied world reply's desired rows by lifetime.
/// A live reply lookup, never a durable host table: rebuilt from each
/// applied reply, empty before the first. No native-to-logical home map:
/// it existed only for the retired born-hold member/slot derivation.
#[derive(Debug, Clone, Default)]
pub(crate) struct LifetimeMemory {
    pub rows: BTreeMap<String, tiler_core::world_report::WindowDesire>,
}

impl LifetimeMemory {
    pub(crate) fn empty() -> Self {
        Self::default()
    }

    /// Rebuild from one applied reply: desired rows by lifetime.
    pub(crate) fn from_reply(reply: &tiler_core::world_report::WorldReplyV4) -> Self {
        let mut memory = Self::default();
        for row in &reply.windows {
            memory.rows.insert(row.lifetime.0.clone(), row.clone());
        }
        memory
    }
}

/// Build one truthful v4 [`WindowFact`] for a live homed member.
///
/// Contract (world-contract M4/W3): macOS declares `maximize=false` and
/// `nativeSticky=false`, so `maximized`/`sticky` stay null (non-null is a
/// conflicting-fact row hold). Fullscreen rides truthfully, minimized rides
/// explicitly, hints ride truthfully, native workspace carries the
/// host-owned Space id, output/rect ride when known. Supported neutral facts
/// (`role`/`appId`/`processId`/`modal`/`resizable`/`activationPolicy`/`layer`)
/// ride raw from the native readers (null only when honestly unknown; never
/// a policy echo, never inferred from legacy classification). Every other
/// fact stays null per the `unavailable_facts` declaration (including
/// `class`/`title`, which have no truthful macOS source here).
#[allow(clippy::too_many_arguments)]
fn v4_fact(
    window: WindowId,
    output: Option<OutputId>,
    rect: Option<Rect>,
    fullscreen: Option<bool>,
    minimized: Option<bool>,
    hints: Option<WindowSizeHints>,
    native_workspace: NativeWorkspaceFact,
    process_id: Option<String>,
    raw: &crate::runtime_types::WindowRawFacts,
) -> WindowFact {
    WindowFact {
        window,
        output,
        rect,
        fullscreen,
        maximized: None,
        sticky: None,
        minimized,
        hints,
        native_workspace,
        host_hidden: raw.host_hidden,
        privileged: None,
        managed: None,
        accepts_input: None,
        activation_inhibited: None,
        tool_window: None,
        owned: None,
        transient: None,
        modal: raw.modal,
        resizable: raw.resizable,
        above: None,
        below: None,
        owner: None,
        parent: None,
        role: raw.role.clone(),
        app_id: raw.app_id.clone(),
        executable: None,
        process_id,
        class: None,
        title: None,
        window_type: crate::runtime_types::normalize_window_type(
            raw.role.as_deref(),
            raw.subrole.as_deref(),
        ),
        activation_policy: raw.activation_policy,
        layer: raw.layer,
        shell_surface: None,
        fullscreen_owner: None,
        fullscreen_exitable: None,
        suppression_available: None,
        visibility: VisibilityFact {
            visible: None,
            suppression_owned: None,
        },
        detached_surface: None,
        home_seed: None,
    }
}

/// Collect one app's retained windows into v4 [`WindowFact`] rows for a
/// single native domain. Fullscreen and hints ride truthfully; maximized
/// and sticky stay null per contract (M4/W3). Native workspace carries the
/// host-owned Space id; logical receipts stay unknown (the core derives
/// logical homing from its own adoption mapping over `native_workspace`).
/// `raw_of` resolves the neutral raw facts per runtime window id
/// (`"<pid>_<wid>"`); missing entries mean unknown (null, never a default).
pub(crate) fn collect_window_facts(
    facts: &mut Vec<WindowFact>,
    pid: u32,
    observed: &[ObservedWindow],
    domain: &DomainKey,
    _memory: &LifetimeMemory,
    raw_of: &dyn Fn(&str) -> crate::runtime_types::WindowRawFacts,
) {
    for w in observed {
        let id = window_id(pid, w.wid);
        let rect = Rect {
            x: w.x,
            y: w.y,
            w: w.w,
            h: w.h,
        };
        let raw = raw_of(&id);
        // The existing fullscreen fact is the presentation projection:
        // raw AX fullscreen OR the retained derived borderless protection.
        // Native Space/exit authority reads the raw AX leg elsewhere and
        // is never manufactured from this map.
        let fullscreen = w.fullscreen || raw.fullscreen.unwrap_or(false);
        facts.push(v4_fact(
            WindowId(id),
            Some(domain.output.clone()),
            Some(rect),
            Some(fullscreen),
            Some(false),
            Some(w.hints),
            NativeWorkspaceFact::Value(domain.workspace.0.clone()),
            Some(pid.to_string()),
            &raw,
        ));
    }
}

/// One explicit hidden-lane [`WindowFact`]: no frame, minimized/hidden
/// homing, the native Space as capability-gated membership evidence, no
/// logical receipt. Never silent absence, never an inferred close.
/// `minimized`/`host_hidden` ride the truthful native legs (a hidden-app
/// row reads `minimized: false`, `host_hidden: true`); the remaining raw
/// legs ride as actually read (null when unknown). `maximized`/`sticky`
/// stay null per contract.
pub(crate) fn minimized_fact(entry: &MinimizedRecord) -> WindowFact {
    v4_fact(
        entry.window.clone(),
        Some(entry.output.clone()),
        None,
        Some(entry.fullscreen),
        Some(entry.minimized),
        Some(WindowSizeHints::none()),
        NativeWorkspaceFact::Value(entry.workspace.0.clone()),
        entry.process_id.clone(),
        &crate::runtime_types::WindowRawFacts {
            role: entry.role.clone(),
            subrole: entry.subrole.clone(),
            modal: entry.modal,
            resizable: entry.resizable,
            layer: entry.layer,
            app_id: entry.app_id.clone(),
            activation_policy: entry.activation_policy,
            host_hidden: Some(entry.host_hidden),
            fullscreen: Some(entry.fullscreen),
        },
    )
}

/// Native-mode member partition for one scoped observation: each observed
/// window homes to exactly one context domain by live Space membership —
/// never by geometry. A window is a member iff its membership is exactly
/// `[space]` for some retained domain (proven user, current or hidden, or
/// homed-but-unreadable and hidden);
/// sticky, other-Space, unknown (empty/unreadable), metadataless, and
/// non-user-Space windows omit with a count (never a close report).
/// Current members actuate; hidden members reconcile without frames or
/// focus so their layouts survive manual native switches. When several
/// domains share one Space (unified span or mid-transition duplicates),
/// membership alone cannot home: the observed rect arbitrates by greatest
/// integer overlap with a unique-maximum rule (ties, zero overlap, and
/// degenerate rects omit).
/// Returns per-domain member windows plus the omitted count.
pub(crate) fn partition_scoped_members(
    windows: &[ObservedWindow],
    meta: &[ScopedWindowMeta],
    ctx: &NativeContext,
) -> (BTreeMap<DomainKey, Vec<ObservedWindow>>, usize) {
    let spaces_of = |wid: u32| {
        meta.iter()
            .find(|m| m.wid == wid)
            .map(|m| m.spaces.as_slice())
            .unwrap_or(&[])
    };
    let mut members: BTreeMap<DomainKey, Vec<ObservedWindow>> = BTreeMap::new();
    let mut omitted = 0usize;
    for w in windows {
        let spaces = spaces_of(w.wid);
        let homed = if spaces.len() == 1 {
            let current = spaces[0];
            let candidates: Vec<&crate::runtime_types::NativeDomain> =
                ctx.domains.iter().filter(|d| d.space == current).collect();
            match candidates.len() {
                0 => None,
                1 => Some(candidates[0]),
                _ => arbitrate_shared_domain(w, &candidates),
            }
        } else {
            None
        };
        match homed {
            Some(domain) => {
                members
                    .entry(DomainKey {
                        output: domain.output.clone(),
                        workspace: domain.workspace.clone(),
                    })
                    .or_default()
                    .push(*w);
            }
            None => omitted += 1,
        }
    }
    (members, omitted)
}

/// Greatest-overlap arbitration for a window whose current Space is homed
/// by several domains: the observed integer rect must overlap exactly one
/// candidate work area strictly more than every other (ties and zero
/// overlap omit — homing unprovable, never guessed).
fn arbitrate_shared_domain<'a>(
    w: &ObservedWindow,
    candidates: &[&'a crate::runtime_types::NativeDomain],
) -> Option<&'a crate::runtime_types::NativeDomain> {
    if w.w <= 0 || w.h <= 0 {
        return None;
    }
    let (ax0, ay0, ax1, ay1) = (
        i64::from(w.x),
        i64::from(w.y),
        i64::from(w.x) + i64::from(w.w),
        i64::from(w.y) + i64::from(w.h),
    );
    let area = |r: &Rect| {
        let (bx0, by0, bx1, by1) = (
            i64::from(r.x),
            i64::from(r.y),
            i64::from(r.x) + i64::from(r.w),
            i64::from(r.y) + i64::from(r.h),
        );
        ((ax1.min(bx1) - ax0.max(bx0)).max(0)) * ((ay1.min(by1) - ay0.max(by0)).max(0))
    };
    let mut best: Option<(&crate::runtime_types::NativeDomain, i64)> = None;
    let mut tied = false;
    for &domain in candidates {
        let overlap = area(&domain.visible);
        match best {
            None => best = Some((domain, overlap)),
            Some((_, top)) if overlap > top => {
                best = Some((domain, overlap));
                tied = false;
            }
            Some((_, top)) if overlap == top => {
                tied = true;
            }
            _ => {}
        }
    }
    match best {
        Some((domain, top)) if top > 0 && !tied => Some(domain),
        _ => None,
    }
}

/// Native-mode member windows for one domain across ALL retained apps:
/// every retained window currently homed to `key`. Observations arrive
/// per app, but each domain event must converge the complete domain
/// membership — otherwise convergence would read a partial observation as
/// mass removal.
pub(crate) fn domain_member_apps(
    retained: &RetainedCore,
    key: &DomainKey,
) -> Vec<(u32, Vec<ObservedWindow>)> {
    let mut out = Vec::new();
    for (pid, app) in &retained.apps {
        let members: Vec<ObservedWindow> = app
            .windows
            .iter()
            .filter(|w| {
                retained
                    .window_domains
                    .get(&window_id(*pid, w.wid))
                    .is_some_and(|k| k == key)
            })
            .copied()
            .collect();
        if !members.is_empty() {
            out.push((*pid, members));
        }
    }
    out
}

/// Read-only retained occupancy grouping for the menu-bar indicator: every
/// known domain (current and hidden alike, via `known_domains` so
/// memberless domains ride with empty membership) mapped to its
/// exactly-homed retained `(pid, wid)` members, sorted and deduplicated.
/// Pure over retained state — the caller joins workspace keys and current
/// flags from the shared context and proves completeness via the context
/// revision. No titles, no bundles, no paths.
pub(crate) fn retained_occupancy(retained: &RetainedCore) -> BTreeMap<DomainKey, Vec<(u32, u32)>> {
    let mut out: BTreeMap<DomainKey, Vec<(u32, u32)>> = BTreeMap::new();
    for key in retained.known_domains.keys() {
        out.entry(key.clone()).or_default();
    }
    for (pid, app) in &retained.apps {
        for w in &app.windows {
            let id = window_id(*pid, w.wid);
            if let Some(key) = retained.window_domains.get(&id) {
                out.entry(key.clone()).or_default().push((*pid, w.wid));
            }
        }
    }
    for members in out.values_mut() {
        members.sort();
        members.dedup();
    }
    out
}

/// Drop every window→domain mapping for one PID (terminate/relaunch).
/// Domain events converge full retained membership, so a dead lifetime's
/// mappings must go before planning — otherwise the closed windows would
/// ride as members instead of closes.
pub(crate) fn forget_app_members(retained: &mut RetainedCore, pid: u32) {
    let prefix = format!("{pid}_");
    retained
        .window_domains
        .retain(|id, _| !id.starts_with(&prefix));
}

/// Current engine-managed facts for one runtime window identity
/// (`"<pid>_<wid>"`): the admission-pinned app-lifetime generation, the
/// homing source domain plus whether it is currently actuated, the retained
/// fullscreen flags (raw, plus derived borderless presentation), the
/// classifier-exclusion minimized lifetime, and the retained topology
/// revision the homing was derived under. Published from
/// engine-owned [`RetainedCore`] on the engine thread only — the single
/// managed-window authority for both admission pins and per-edge fresh
/// proof. Native OS reads (SLS membership, AX state, focus oracles, hit
/// tests) supplement these facts on the effect owner but never replace
/// them: an engine-unknown, removed, excluded, or drifted subject refuses
/// even when every native leg still matches. `None` when the window is
/// unknown to retained state (never guessed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineManagedFacts {
    pub generation: u64,
    pub source: DomainKey,
    pub source_current: bool,
    pub fullscreen: bool,
    /// Retained derived borderless protection: presentation inference
    /// (`fullscreen_meta`) with the raw leg excluded. Drag-authorize only.
    pub borderless_protected: bool,
    pub minimized: bool,
    pub revision: u64,
}

/// Discriminated engine-facts read for the dedicated effect owner: the
/// proof verdict is identical for the last two (`None` evidence,
/// `UnknownManaged` refusal, zero posts), but the blind root names which
/// one collapsed. `Managed` carries fresh engine authority;
/// `Unmanaged` is a proven engine reply that the subject is no longer
/// managed (removed, excluded, unhomed — retained truth, never a guess);
/// `NoReply` is an unproven read (the bounded query elapsed, the inbox
/// closed, or the engine is down — never a managed verdict). Callers must
/// never substitute admission pins, static scope, or native membership on
/// either refusal — both refuse without actuation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineFactsRead {
    Managed(EngineManagedFacts),
    Unmanaged,
    NoReply,
}

impl RetainedCore {
    /// Publish the current managed facts for one subject window, joined
    /// against one native context: generation, homing source, current
    /// actuation, retained raw fullscreen, retained derived borderless
    /// protection, classifier-excluded minimized lifetime, and the
    /// retained revision. The caller supplies the context
    /// the engine currently holds (same-thread read); a missing context
    /// withholds actuation (never guessed current).
    pub fn engine_managed_facts_for(
        &self,
        window: &str,
        ctx: Option<&NativeContext>,
    ) -> Option<EngineManagedFacts> {
        let (pid, wid) = parse_window_id(window)?;
        let app = self.apps.get(&pid)?;
        let source = self.window_domains.get(window)?.clone();
        let fullscreen = app.windows.iter().any(|w| w.wid == wid && w.fullscreen);
        // Retained presentation (`fullscreen_meta`) minus the raw leg;
        // no new inference here.
        let borderless_protected = !fullscreen
            && app
                .roster
                .get(&wid)
                .is_some_and(|entry| entry.fullscreen_meta);
        let minimized = self.minimized.contains_key(window);
        let source_current = ctx.is_some_and(|c| c.is_current(&source));
        Some(EngineManagedFacts {
            generation: app.generation,
            source,
            source_current,
            fullscreen,
            borderless_protected,
            minimized,
            revision: self.native_revision,
        })
    }
}
/// Normalize membership to the actual single observed SID homed in the
/// current context, else unknown (empty). Multi-Space, empty, and unhomed
/// SIDs all map to unknown, never a guessed home. Sticky needs positive
/// all-Spaces proof (unavailable), so multi-Space never mints sticky.
pub(crate) fn normalize_roster_spaces(spaces: &[u64], ctx: &NativeContext) -> Vec<u64> {
    if spaces.len() != 1 {
        return Vec::new();
    }
    let sid = spaces[0];
    if ctx.domains.iter().any(|d| d.space == sid) {
        vec![sid]
    } else {
        Vec::new()
    }
}

/// Mark one PID's roster incomplete with the real cause. Prior identity is
/// kept; only the same PID's fresh covering read clears it. Other PIDs and
/// the session gap flag never clear it.
pub(crate) fn mark_roster_incomplete(retained: &mut RetainedCore, pid: u32, cause: &str) {
    if let Some(app) = retained.apps.get_mut(&pid) {
        app.roster_incomplete = true;
        app.roster_cause = cause.to_owned();
    }
}

/// Ground an unknown-home window to its genuinely observed output: the
/// unique maximum integer overlap of its fresh frame against each output's
/// observed FULL display rectangle. Ties, zero overlap, degenerate frames,
/// and missing geometry all return None (unresolvable, never guessed).
/// Multi-display ties never pick first; outside frames never attach.
pub(crate) fn ground_unknown_output(
    observed: &ObservedWindow,
    ctx: &NativeContext,
) -> Option<OutputId> {
    if observed.w <= 0 || observed.h <= 0 {
        return None;
    }
    let mut bounds: BTreeMap<String, Rect> = BTreeMap::new();
    let mut order: Vec<OutputId> = Vec::new();
    for domain in &ctx.domains {
        if bounds.contains_key(&domain.output.0) {
            continue;
        }
        bounds.insert(domain.output.0.clone(), domain.bounds);
        order.push(domain.output.clone());
    }
    let (ax0, ay0, ax1, ay1) = (
        i64::from(observed.x),
        i64::from(observed.y),
        i64::from(observed.x) + i64::from(observed.w),
        i64::from(observed.y) + i64::from(observed.h),
    );
    let mut best: Option<(OutputId, i64)> = None;
    let mut tied = false;
    for output in &order {
        let Some(r) = bounds.get(&output.0) else {
            continue;
        };
        let (bx0, by0, bx1, by1) = (
            i64::from(r.x),
            i64::from(r.y),
            i64::from(r.x) + i64::from(r.w),
            i64::from(r.y) + i64::from(r.h),
        );
        let overlap =
            ((ax1.min(bx1) - ax0.max(bx0)).max(0)) * ((ay1.min(by1) - ay0.max(by0)).max(0));
        match &best {
            None => best = Some((output.clone(), overlap)),
            Some((_, top)) if overlap > *top => {
                best = Some((output.clone(), overlap));
                tied = false;
            }
            Some((_, top)) if overlap == *top => {
                tied = true;
            }
            _ => {}
        }
    }
    match best {
        Some((output, top)) if top > 0 && !tied => Some(output),
        _ => None,
    }
}

/// Re-audit one PID roster hold after homing. Only genuinely
/// unrepresentable rows hold: live rows with no frame or with a frame no
/// single FULL output uniquely owns, and minimized-source exclusions
/// (Minimized/HiddenApp) with no minimized record to represent them. A
/// stale prior frame behind any classifier exclusion never reports as a
/// live fact (the unknown derivation skips excluded rows); selected
/// non-minimized exclusions (own bundle, accessory/prohibited policy,
/// nonordinary layer, unknown role) keep baseline omission semantics and
/// hold nothing, since those IDs were never live or reportable. Only the
/// owning PID is audited; other PIDs never clear it.
pub(crate) fn audit_roster_hold(
    retained: &mut RetainedCore,
    pid: u32,
    ctx: &NativeContext,
    detached_enabled: bool,
) {
    use crate::classifier::ExcludeReason;
    let Some(app) = retained.apps.get(&pid) else {
        return;
    };
    let mut unrepresentable: Option<String> = None;
    for (wid, entry) in &app.roster {
        let id = window_id(pid, *wid);
        if retained.window_domains.contains_key(&id) {
            continue;
        }
        if let Some(reason) = entry.excluded {
            // Represented minimized lifetimes ride their record, not a
            // hold. Deliberate hidden/minimized holds persist without one.
            // All other exclusions were never reportable: retain the ID
            // mechanically for closes, hold nothing.
            if retained.minimized.contains_key(&id) {
                continue;
            }
            if matches!(reason, ExcludeReason::Minimized | ExcludeReason::HiddenApp) {
                unrepresentable = Some(reason.log_token().to_owned());
                break;
            }
            continue;
        }
        match entry.observed {
            None => {
                unrepresentable = Some("unknown-no-frame".to_owned());
                break;
            }
            Some(obs) => {
                if detached_enabled
                    && obs.fullscreen
                    && let Some((revision, sid)) = entry.detached_membership
                    && revision == ctx.revision
                    && ctx.detached_owner(sid).is_some()
                {
                    continue;
                }
                if ground_unknown_output(&obs, ctx).is_none() {
                    unrepresentable = Some("unknown-output-ungrounded".to_owned());
                    break;
                }
            }
        }
    }
    if let (Some(cause), Some(app)) = (unrepresentable, retained.apps.get_mut(&pid)) {
        app.roster_incomplete = true;
        app.roster_cause = cause;
    }
}

/// True when a snapshot is covering: it lists at least one live window or
/// one exclusion. A successful but empty snapshot (hidden-Space blindness)
/// is non-covering: it retains lifetimes and fences incomplete.
pub(crate) fn snapshot_is_covering(windows_empty: bool, excluded_nonzero: bool) -> bool {
    !windows_empty || excluded_nonzero
}

/// Prune one PID's current-homed roster ids under a non-covering (empty)
/// snapshot, fenced by the fresh CG liveness oracle. Only a fresh complete
/// oracle proving absence prunes (authoritative loss for exactly this
/// lifetime); a CG-alive id retains (window-server truth beats AX
/// blindness even on the current domain) and a CG-unreadable snapshot
/// prunes nothing (unknown, never guessed absence). Hidden and unknown
/// homes never prune here (only covering snapshots prune those). Returns
/// the flat close ids pruned. Pure over retained state plus the snapshot
/// oracle; callers stage the returned ids and mark the hold.
pub(crate) fn prune_current_homed_with_oracle(
    retained: &mut RetainedCore,
    pid: u32,
    snapshot: &crate::runtime_types::ScopedBackendSnapshot,
    ctx: &NativeContext,
) -> Vec<WindowId> {
    use std::collections::BTreeSet;
    let cg_alive: BTreeSet<u32> = snapshot.cg_owner_wids.iter().copied().collect();
    let mut pruned: Vec<WindowId> = Vec::new();
    if let Some(app) = retained.apps.get_mut(&pid) {
        let current_homed: Vec<u32> = app
            .roster
            .keys()
            .copied()
            .filter(|wid| {
                let id = window_id(pid, *wid);
                retained
                    .window_domains
                    .get(&id)
                    .is_some_and(|key| ctx.is_current(key))
            })
            .collect();
        for wid in current_homed {
            if snapshot.cg_complete {
                if cg_alive.contains(&wid) {
                    continue;
                }
            } else {
                continue;
            }
            app.roster.remove(&wid);
            pruned.push(WindowId(window_id(pid, wid)));
        }
    }
    pruned.sort_by(|a, b| a.0.cmp(&b.0));
    pruned
}

/// Apply one accepted covering snapshot to a PID roster. Returns the flat
/// close ids proven gone by actual covering absence: previously known
/// roster ids now in neither windows nor exclusions AND (fresh complete
/// CG oracle) absent from this PID's window-server inventory. A CG-alive
/// absent id is retained with a hold (never an explicit close); a CG
/// unreadable absent id is retained with a hold (unknown, never guessed
/// absence). Clears the incomplete hold only when nothing needed it.
/// A live row refreshes detached membership only when fresh exact
/// singleton SLS membership, current topology, complete CG ownership,
/// and both live AX fullscreen facts agree.
/// Callers must fence generation and sequence before calling.
pub(crate) fn apply_roster_covering(
    retained: &mut RetainedCore,
    pid: u32,
    snapshot: &crate::runtime_types::ScopedBackendSnapshot,
    ctx: &NativeContext,
) -> Vec<WindowId> {
    use std::collections::BTreeSet;
    let live: BTreeSet<u32> = snapshot.windows.iter().map(|w| w.wid).collect();
    let excluded: BTreeSet<u32> = snapshot.excluded_reasons.iter().map(|o| o.wid).collect();
    let cg_alive: BTreeSet<u32> = snapshot.cg_owner_wids.iter().copied().collect();
    let mut closed: Vec<WindowId> = Vec::new();
    let mut oracle_hold: Option<String> = None;
    if let Some(app) = retained.apps.get_mut(&pid) {
        let known: Vec<u32> = app.roster.keys().copied().collect();
        for wid in known {
            if !live.contains(&wid) && !excluded.contains(&wid) {
                if snapshot.cg_complete {
                    if cg_alive.contains(&wid) {
                        // Window-server truth: still alive despite AX
                        // absence (hidden-Space blindness). Retain.
                        if oracle_hold.is_none() {
                            oracle_hold = Some("cg-alive".to_owned());
                        }
                        continue;
                    }
                } else {
                    // Unreadable oracle proves nothing: retain unknown.
                    if oracle_hold.is_none() {
                        oracle_hold = Some("cg-unreadable".to_owned());
                    }
                    continue;
                }
                app.roster.remove(&wid);
                closed.push(WindowId(window_id(pid, wid)));
            }
        }
        let meta_of = |wid: u32| {
            snapshot
                .meta
                .iter()
                .find(|m| m.wid == wid)
                .map(|m| m.spaces.as_slice())
                .unwrap_or(&[])
        };
        for w in &snapshot.windows {
            let raw = meta_of(w.wid);
            let norm = normalize_roster_spaces(raw, ctx);
            let meta = snapshot.meta.iter().find(|m| m.wid == w.wid);
            // A fresh singleton SLS membership must agree with both live AX
            // fullscreen facts before it can refresh a detached stamp.
            let detached = match raw {
                [sid]
                    if snapshot.cg_complete
                        && cg_alive.contains(&w.wid)
                        && snapshot.revision == ctx.revision
                        && ctx.detached_owner(*sid).is_some()
                        && w.fullscreen
                        && meta.is_some_and(|m| m.fullscreen) =>
                {
                    Some(*sid)
                }
                _ => None,
            };
            app.roster.insert(
                w.wid,
                RosterEntry {
                    observed: Some(*w),
                    spaces: norm,
                    detached_membership: detached.map(|sid| (snapshot.revision, sid)),
                    fullscreen_meta: meta.is_some_and(|m| m.fullscreen),
                    minimized_meta: meta.is_some_and(|m| m.minimized),
                    hidden_meta: meta.is_some_and(|m| m.hidden),
                    excluded: None,
                    // Raw neutral facts ride the roster for the v4 report
                    // (never policy echoes, null when unknown).
                    role: meta.and_then(|m| m.role.clone()),
                    subrole: meta.and_then(|m| m.subrole.clone()),
                    modal: meta.and_then(|m| m.modal),
                    resizable: meta.and_then(|m| m.resizable),
                    layer: meta.and_then(|m| m.layer),
                    app_id: meta.and_then(|m| m.app_id.clone()),
                    activation_policy: meta.and_then(|m| m.activation_policy),
                },
            );
        }
        for o in &snapshot.excluded_reasons {
            use crate::classifier::ExcludeReason;
            let meta = snapshot.meta.iter().find(|m| m.wid == o.wid);
            let minimized_source = matches!(
                o.reason,
                ExcludeReason::Minimized | ExcludeReason::HiddenApp
            );
            let entry = app.roster.entry(o.wid).or_insert(RosterEntry {
                observed: None,
                spaces: Vec::new(),
                detached_membership: None,
                fullscreen_meta: false,
                minimized_meta: false,
                hidden_meta: false,
                excluded: Some(o.reason),
                role: None,
                subrole: None,
                modal: None,
                resizable: None,
                layer: None,
                app_id: None,
                activation_policy: None,
            });
            entry.excluded = Some(o.reason);
            entry.detached_membership = None;
            if minimized_source {
                // Minimized/hidden-app exclusions retain their truthful
                // show-state and actually read raw legs (null when unknown)
                // for the hidden-lane report. Unknown detail in a
                // hand-built snapshot (no meta row) falls back to the
                // reason-derived show-state with null raw legs — never a
                // fabricated role or policy. All other exclusions stay
                // fact-free (omission, never a fabricated row).
                entry.fullscreen_meta = meta.is_some_and(|m| m.fullscreen);
                entry.minimized_meta = meta
                    .map(|m| m.minimized)
                    .unwrap_or(o.reason == ExcludeReason::Minimized);
                entry.hidden_meta = meta
                    .map(|m| m.hidden)
                    .unwrap_or(o.reason == ExcludeReason::HiddenApp);
                entry.role = meta.and_then(|m| m.role.clone());
                entry.subrole = meta.and_then(|m| m.subrole.clone());
                entry.modal = meta.and_then(|m| m.modal);
                entry.resizable = meta.and_then(|m| m.resizable);
                entry.layer = meta.and_then(|m| m.layer);
                entry.app_id = meta.and_then(|m| m.app_id.clone());
                entry.activation_policy = meta.and_then(|m| m.activation_policy);
            } else {
                entry.minimized_meta = false;
                entry.hidden_meta = false;
                // Excluded rows carry no classification facts (omission, never
                // a fabricated row).
                entry.role = None;
                entry.subrole = None;
                entry.modal = None;
                entry.resizable = None;
                entry.layer = None;
                entry.app_id = None;
                entry.activation_policy = None;
            }
        }
        // Roster entries excluded then live again clear the exclusion.
        for wid in &live {
            if let Some(entry) = app.roster.get_mut(wid) {
                entry.excluded = None;
            }
        }
        if let Some(cause) = oracle_hold {
            app.roster_incomplete = true;
            app.roster_cause = cause;
        } else {
            app.roster_incomplete = false;
            app.roster_cause.clear();
        }
    }
    closed.sort_by(|a, b| a.0.cmp(&b.0));
    closed
}

/// Record one scoped observation's homing: insert this PID's member
/// mappings and prune this PID's mappings for windows no longer homed
/// anywhere (authoritative loss for exactly this lifetime — other PIDs are
/// untouched, so concurrent apps never invalidate each other).
pub(crate) fn note_scoped_members(
    retained: &mut RetainedCore,
    pid: u32,
    members: &BTreeMap<DomainKey, Vec<ObservedWindow>>,
) {
    let prefix = format!("{pid}_");
    retained
        .window_domains
        .retain(|id, _| !id.starts_with(&prefix));
    for (key, windows) in members {
        for w in windows {
            retained
                .window_domains
                .insert(window_id(pid, w.wid), key.clone());
        }
    }
}

/// Blind-hidden preservation for a non-covering (empty) snapshot: the
/// production rows this PID retains from still-known non-current domains.
/// Classifier-excluded rows never preserve (minimized/hidden sources ride
/// the minimized path). Any wid with fresh CG-alive evidence never
/// preserves its stale home: the fresh read either re-homes hidden in
/// [`rehydrate_cg_alive`] or contradicts the old receipt (current target,
/// ambiguous, unreadable, unhomed, degenerate, shared-output), so the old
/// receipt cannot be preserved as truth. Callers merge the returned rows
/// into the partition map before [`note_scoped_members`]; the rehydrate
/// step drops same-wid stale mappings for contradicted details.
pub(crate) fn preserve_non_covering_hidden(
    retained: &RetainedCore,
    pid: u32,
    snapshot: &crate::runtime_types::ScopedBackendSnapshot,
    ctx: &NativeContext,
) -> Vec<(DomainKey, ObservedWindow)> {
    let mut preserved: Vec<(DomainKey, ObservedWindow)> = Vec::new();
    let Some(app) = retained.apps.get(&pid) else {
        return preserved;
    };
    for (wid, entry) in &app.roster {
        if entry.excluded.is_some() {
            continue;
        }
        let Some(obs) = entry.observed else {
            continue;
        };
        if snapshot.windows.iter().any(|w| w.wid == *wid) {
            continue;
        }
        if snapshot.cg_alive.iter().any(|d| d.wid == *wid) {
            continue;
        }
        let id = window_id(pid, *wid);
        let Some(key) = retained.window_domains.get(&id) else {
            continue;
        };
        if ctx.is_current(key) {
            continue;
        }
        let known = ctx
            .domains
            .iter()
            .any(|d| d.output == key.output && d.workspace == key.workspace);
        if !known {
            continue;
        }
        preserved.push((key.clone(), obs));
    }
    preserved
}

/// Re-home AX-absent CG-alive windows on fresh native facts, grounded
/// NON-CURRENT only: for each [`CgAliveDetail`] of exactly this PID's
/// snapshot, a detail re-homes only on an exact fresh singleton SLS
/// membership homing a hidden (non-current) domain in the current context
/// plus fresh non-degenerate CG frame evidence. A singleton homing the
/// current domain never re-homes here — current membership requires fresh
/// AX/classifier state before writes (hide/minimize/exclusion may change
/// during AX blindness; CG onscreen cannot disambiguate). Such a
/// current-target detail drops its stale home and stays held pending AX.
/// Multi-Space, empty (unreadable), unhomed, degenerate-frame, missing-entry,
/// and shared-SID multi-output details all hold unknown, never a guessed home.
/// With detached capability, an exact fresh fullscreen SID can refresh the
/// same already-witnessed detached lifetime without giving it a Desktop home.
/// An AX-omitted lifetime may also carry the exact retained-anchor read
/// outcome: a positive fullscreen/not-minimized proof parks it on that typed
/// detached surface even before any earlier fullscreen witness, refreshes
/// the report's fullscreen fact from that actual read (never from stale
/// metadata), and never grants a Desktop home; a refused attempt fails closed
/// with the hold intact. A detail with no attempted read keeps the old
/// same-SID rules.
/// Shared SIDs never arbitrate on the stale retained rect. Only retained live roster rows
/// re-home (classifier-excluded rows never do; minimized/hidden sources
/// ride the minimized path); hidden/minimized flags are never refreshed
/// here — the roster keeps its retained truth. Geometry reuses the retained
/// observed frame (last AX truth, possibly stale within the Space); the CG
/// frame is liveness evidence only, never a fabricated AX read. PID/WID
/// matching is by this PID's roster (the caller fences generation/sequence
/// exactly like [`apply_roster_covering`], and a relaunch clears the
/// roster, so a stale lifetime never re-homes). Any detail that fails to
/// re-home drops the stale mapping for that wid (fresh facts contradict
/// the old receipt, so it cannot be preserved as truth). Returns the extra
/// member windows per domain for the caller to merge into the partition
/// map before [`note_scoped_members`]. Clears the `cg-alive` /
/// `cg-unreadable` / `blank-hidden` hold when the complete oracle leaves
/// every retained absent roster row freshly grounded; genuinely unknown or
/// uncertain roster details keep the hold. Roster-unknown CG-owned wids
/// (auxiliary app windows AX never enumerates) can never fence it: only
/// roster-known lifetimes are ever held or closed.
pub(crate) fn rehydrate_cg_alive(
    retained: &mut RetainedCore,
    pid: u32,
    snapshot: &crate::runtime_types::ScopedBackendSnapshot,
    ctx: &NativeContext,
    detached_enabled: bool,
) -> BTreeMap<DomainKey, Vec<ObservedWindow>> {
    let mut extra: BTreeMap<DomainKey, Vec<ObservedWindow>> = BTreeMap::new();
    // Decide under shared borrows; mutate below (one roster row at most
    // per detail: details are sorted-unique by wid from the builder).
    // Fresh evidence always overwrites: `window_domains` still holds the
    // PREVIOUS snapshot's homing here (the prune in `note_scoped_members`
    // runs later), so a skip-if-homed would keep a stale home — an outside
    // move is proven only by the fresh SLS read below, never the last
    // membership merely because CG is still alive.
    let mut rehomed: Vec<(u32, u64, DomainKey, ObservedWindow)> = Vec::new();
    let mut parked = BTreeMap::new();
    let mut contradicted: Vec<u32> = Vec::new();
    {
        let Some(app) = retained.apps.get(&pid) else {
            return extra;
        };
        for detail in &snapshot.cg_alive {
            let detail: &CgAliveDetail = detail;
            let Some(entry) = app.roster.get(&detail.wid) else {
                continue;
            };
            if entry.excluded.is_some() {
                continue;
            }
            let Some(obs) = entry.observed else {
                continue;
            };
            let (Some(sid), true) = (detail.singleton(), detail.frame_live()) else {
                contradicted.push(detail.wid);
                continue;
            };
            use crate::runtime_types::RetainedFullscreenRead::{NotAttempted, Proved};
            let proved = detail.retained == Proved;
            let already_parked = detail.retained == NotAttempted
                && obs.fullscreen
                && entry
                    .detached_membership
                    .is_some_and(|(_, prior)| prior == sid);
            if detached_enabled
                && snapshot.revision == ctx.revision
                && snapshot.cg_complete
                && (proved || already_parked)
                && ctx.detached_owner(sid).is_some()
            {
                parked.insert(detail.wid, (sid, proved));
                contradicted.push(detail.wid);
                continue;
            }
            // A failed or ungrounded anchor read cannot grant a Desktop home.
            if detail.retained != NotAttempted {
                contradicted.push(detail.wid);
                continue;
            }
            let candidates: Vec<&crate::runtime_types::NativeDomain> =
                ctx.domains.iter().filter(|d| d.space == sid).collect();
            // Never guess across outputs: a SID homed by several domains
            // holds until fresh AX proof, even when the stale retained rect
            // overlaps one work area. New CG-coordinate semantics are out
            // of scope for this recovery.
            if candidates.len() != 1 {
                contradicted.push(detail.wid);
                continue;
            }
            let domain = candidates[0];
            let key = DomainKey {
                output: domain.output.clone(),
                workspace: domain.workspace.clone(),
            };
            // Current-domain recovery needs fresh AX/classifier state:
            // promoting an AX-absent window to an actuating domain on
            // CG/SLS alone could authorize writes for a hidden/minimized/
            // excluded window. Drop the stale home and hold pending AX.
            if ctx.is_current(&key) {
                contradicted.push(detail.wid);
                continue;
            }
            rehomed.push((detail.wid, sid, key, obs));
        }
    }
    for (wid, sid, key, obs) in &rehomed {
        if let Some(app) = retained.apps.get_mut(&pid)
            && let Some(entry) = app.roster.get_mut(wid)
        {
            entry.spaces = vec![*sid];
        }
        retained
            .window_domains
            .insert(window_id(pid, *wid), key.clone());
        extra.entry(key.clone()).or_default().push(*obs);
    }
    // Fresh contradiction drops the stale receipt: the old home is no
    // longer truth once fresh SLS/CG fails to confirm it (current target,
    // ambiguous, unreadable, unhomed, degenerate, or shared-output).
    for wid in &contradicted {
        if let Some(app) = retained.apps.get_mut(&pid)
            && let Some(entry) = app.roster.get_mut(wid)
        {
            entry.spaces.clear();
        }
        retained.window_domains.remove(&window_id(pid, *wid));
    }
    // The oracle hold lifts only when every ROSTER-KNOWN absent row is
    // freshly grounded, as a hidden Desktop member or an exact parked
    // detached lifetime. Roster-unknown CG-owned wids (AppKit/winit auxiliary
    // windows AX never enumerates) are never retained lifetimes — no path
    // holds or closes them (see `apply_roster_covering`, which scopes its
    // hold and close checks to `app.roster`) — so they must not fence this
    // hold. Anything else keeps it (including `blank-hidden` from the
    // non-covering path: a fully re-homed hidden scope is covering truth
    // for this PID, while a contradicted or merely preserved row is not).
    // Decided from this call's success set (never the still-stale homing
    // map, whose prune runs later in `note_scoped_members`).
    if let Some(app) = retained.apps.get_mut(&pid) {
        let recovering = snapshot.cg_complete
            && matches!(
                app.roster_cause.as_str(),
                "cg-alive" | "cg-unreadable" | "blank-hidden"
            );
        if !detached_enabled && !recovering {
            return extra;
        }
        let live: BTreeSet<_> = snapshot.windows.iter().map(|w| w.wid).collect();
        let excluded: BTreeSet<_> = snapshot.excluded_reasons.iter().map(|o| o.wid).collect();
        if detached_enabled {
            for (&wid, entry) in &mut app.roster {
                if !live.contains(&wid) {
                    let proof = parked.get(&wid);
                    entry.detached_membership = proof.map(|&(sid, _)| (ctx.revision, sid));
                    if proof.is_some_and(|&(_, proved)| proved) {
                        // Report fullscreen only from the actual matching
                        // positive retained read; geometry keeps the
                        // retained last AX truth (never fabricated).
                        if let Some(obs) = entry.observed.as_mut() {
                            obs.fullscreen = true;
                        }
                        entry.fullscreen_meta = true;
                    }
                }
            }
        }
        if recovering {
            let homed: BTreeSet<_> = rehomed.iter().map(|(wid, _, _, _)| *wid).collect();
            let pending = app.roster.keys().any(|wid| {
                !live.contains(wid)
                    && !excluded.contains(wid)
                    && !homed.contains(wid)
                    && !parked.contains_key(wid)
            });
            if !pending {
                app.roster_incomplete = false;
                app.roster_cause.clear();
            }
        }
    }
    extra
}

/// Exact accepted CG-alive held WIDs for one PID after an accepted
/// covering read has been fully applied (covering prune, CG-alive
/// re-homing/parking, homing, and the hold audit — callers invoke this
/// last, on post-acceptance retained state). A wid is held exactly
/// when every one of these holds: it is a retained roster lifetime
/// with a live observed frame and no classifier exclusion; the
/// accepted snapshot is covering and complete-oracle (CG-unreadable
/// and non-covering reads arm nothing, preserving their
/// hidden/unknown rules) and lists the wid as owned while listing it
/// in neither live windows nor exclusions; fresh re-homing did not
/// home it (healthy hidden members are homed, never held); and it is
/// not a healthy parked detached lifetime (detached membership at the
/// current revision, stamped by `rehydrate_cg_alive` for parked rows
/// only). Roster-unknown CG-owned wids (AX-never-enumerated app
/// chrome) are not roster lifetimes and never appear. Sorted by wid.
/// This is the sole arming predicate for bounded close recovery: when
/// it returns empty there is no hold to recover.
pub(crate) fn cg_held_wids(
    retained: &RetainedCore,
    pid: u32,
    snapshot: &crate::runtime_types::ScopedBackendSnapshot,
    ctx: &NativeContext,
    detached_enabled: bool,
) -> Vec<u32> {
    if !snapshot.cg_complete
        || !snapshot_is_covering(snapshot.windows.is_empty(), snapshot.excluded > 0)
    {
        return Vec::new();
    }
    let Some(app) = retained.apps.get(&pid) else {
        return Vec::new();
    };
    // Hot-path gate: a complete roster (the normal snapshot) returns
    // before any scan or allocation. Gated on `roster_incomplete`
    // itself, never the cause string: `audit_roster_hold` may have
    // overwritten `cg-alive` with an unrelated unrepresentable row,
    // and that must not lose an exact CG-held WID.
    if !app.roster_incomplete {
        return Vec::new();
    }
    app.roster
        .keys()
        .copied()
        .filter(|wid| wid_is_cg_held(retained, pid, snapshot, ctx, detached_enabled, *wid))
        .collect()
}

/// Continuing held WIDs after an authoritative NON-covering acceptance
/// (complete oracle only; callers gate `snapshot.cg_complete`):
/// previously published held WIDs (`previous`, sorted) that this
/// acceptance still holds under the same per-WID predicate as
/// [`cg_held_wids`]. WIDs this acceptance removed (pruned) or grounded
/// (homed/parked) drop out — disarming exactly them — while WIDs still
/// held keep their identity in the published set, so the owner's
/// per-WID attempt budget for a continuing hold is preserved, never
/// reset. WIDs not in `previous` never appear: a non-covering read
/// arms nothing new. Sorted by wid (previous order preserved).
pub(crate) fn cg_held_wids_continuing(
    retained: &RetainedCore,
    pid: u32,
    snapshot: &crate::runtime_types::ScopedBackendSnapshot,
    ctx: &NativeContext,
    detached_enabled: bool,
    previous: &[u32],
) -> Vec<u32> {
    debug_assert!(snapshot.cg_complete);
    previous
        .iter()
        .copied()
        .filter(|wid| wid_is_cg_held(retained, pid, snapshot, ctx, detached_enabled, *wid))
        .collect()
}

/// Per-WID CG-held predicate shared by [`cg_held_wids`] and
/// [`cg_held_wids_continuing`]: retained roster lifetime with a live
/// observed frame and no exclusion, AX-absent (neither live nor
/// excluded in the accepted snapshot) yet CG-owned there, not homed
/// by fresh re-homing/member partition, and not a healthy parked
/// detached lifetime at the current revision. Linear scans over the
/// snapshot slices (bounded by the window inventory): no sets are
/// built on any path.
fn wid_is_cg_held(
    retained: &RetainedCore,
    pid: u32,
    snapshot: &crate::runtime_types::ScopedBackendSnapshot,
    ctx: &NativeContext,
    detached_enabled: bool,
    wid: u32,
) -> bool {
    let Some(app) = retained.apps.get(&pid) else {
        return false;
    };
    let Some(entry) = app.roster.get(&wid) else {
        return false;
    };
    if entry.excluded.is_some() || entry.observed.is_none() {
        return false;
    }
    if snapshot.windows.iter().any(|w| w.wid == wid)
        || snapshot.excluded_reasons.iter().any(|o| o.wid == wid)
        || !snapshot.cg_owner_wids.contains(&wid)
    {
        return false;
    }
    if retained.window_domains.contains_key(&window_id(pid, wid)) {
        return false;
    }
    if detached_enabled
        && entry
            .detached_membership
            .is_some_and(|(revision, _sid)| revision == ctx.revision)
    {
        return false;
    }
    true
}

/// Record synthetic (metadataless) homing: every retained window of one
/// PID belongs to the skeleton domain. Legacy observations carry no Space
/// membership, so without this the world builder could not home, focus,
/// or close a single synthetic window.
pub(crate) fn note_synthetic_homing(
    retained: &mut RetainedCore,
    pid: u32,
    windows: &[ObservedWindow],
) {
    use tiler_core::directional::{OutputId, WorkspaceId};
    let mut members: BTreeMap<DomainKey, Vec<ObservedWindow>> = BTreeMap::new();
    members.insert(
        DomainKey {
            output: OutputId(crate::runtime_types::PHASE1_OUTPUT.to_owned()),
            workspace: WorkspaceId(crate::runtime_types::PHASE1_WORKSPACE.to_owned()),
        },
        windows.to_vec(),
    );
    note_scoped_members(retained, pid, &members);
}

/// Refresh retained dispatch context from the report's native context:
/// known domains (key plus authoritative work-area bounds) for the
/// read-only occupancy grouping and minimized-home validity, plus the
/// topology revision fencing drag-drop press revisions. Called on every
/// world dispatch (observations, inputs, terminates) so teardown paths
/// converge too. Returns true when the revision is newly adopted (the
/// caller logs the convergence evidence).
pub(crate) fn note_dispatch_context(retained: &mut RetainedCore, ctx: &NativeContext) -> bool {
    let adopted = ctx.revision != retained.native_revision;
    retained.known_domains.clear();
    for domain in &ctx.domains {
        retained.known_domains.insert(
            DomainKey {
                output: domain.output.clone(),
                workspace: domain.workspace.clone(),
            },
            OutputDomain {
                id: domain.output.clone(),
                workspace: domain.workspace.clone(),
                // Keys drive occupancy and home validity; bounds ride the
                // authoritative work area for inspection honesty.
                bounds: domain.visible,
                gap: PHASE1_GAP,
                adjacent: BTreeMap::new(),
            },
        );
    }
    retained.native_revision = ctx.revision;
    adopted
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiler_core::size_hints::WindowSizeHints;

    fn known(exception: bool) -> KnownState {
        KnownState {
            exception,
            placed: false,
        }
    }

    fn placed(exception: bool) -> KnownState {
        KnownState {
            exception,
            placed: true,
        }
    }

    #[test]
    fn wire_flags_report_fullscreen_truthfully_first_sight() {
        let unknown = KnownState::default();
        // Born fullscreen: truthful, never synthetic, never automatic. The
        // core holds first-seen fullscreen slotless itself (D5); the
        // overlay fact rides alongside for the engine write fence.
        assert_eq!(normalize_wire_flags(false, true, &unknown), (false, false));
        // Born dialog+fullscreen keeps its classifier float state.
        assert_eq!(normalize_wire_flags(true, true, &unknown), (true, false));
        // First-sight fixed rides plain on the wire: the core admits the
        // automatic float from hints (D1/D8), never the adapter echo.
        assert_eq!(normalize_wire_flags(false, false, &unknown), (false, false));
        // Classified floats ride truthfully, never gaining provenance.
        assert_eq!(normalize_wire_flags(true, false, &unknown), (true, false));
    }

    #[test]
    fn wire_flags_keep_retained_shapes_truthful() {
        // Retained tile going fullscreen: truthful, slot kept core-side.
        assert_eq!(
            normalize_wire_flags(false, true, &known(true)),
            (false, false)
        );
        // Pinned tile reporting fixed hints: stays plain (D2/D3).
        assert_eq!(
            normalize_wire_flags(false, false, &known(true)),
            (false, false)
        );
        // Still-held arrival keeps reporting truthfully while fullscreen:
        // the core keeps the held exception (fixed admission pins the
        // fullscreen observation to the exception), no synthetic echo.
        assert_eq!(
            normalize_wire_flags(false, true, &known(true)),
            (false, false)
        );
        // Retained dialog+fullscreen stays a truthful overlay exception.
        assert_eq!(
            normalize_wire_flags(true, true, &known(true)),
            (true, false)
        );
    }

    #[test]
    fn wire_flags_retain_intentional_floats_across_observations() {
        // Live defect (scoped float never stuck): macOS has no AX-level
        // float state, so a session-floated window still classifies as
        // non-floating. Without this echo the next converge reads it as
        // tiled and reverts the exception (~90 ms live: one sibling
        // expansion frame, then reconcile back to halves). A retained
        // intentional (non-fullscreen) exception WITH a
        // session placement must re-assert floating on the wire, always
        // without automatic provenance. A
        // placement-less hold (born fullscreen exit, fresh-admitted float)
        // still reports truthfully so the hold exit tiles.
        let intentional = placed(true);
        assert_eq!(
            normalize_wire_flags(false, false, &intentional),
            (true, false)
        );
        // Placement-less exceptions (hold exits) tile.
        let hold_exit = known(true);
        assert_eq!(
            normalize_wire_flags(false, false, &hold_exit),
            (false, false)
        );
        // Classified float state still rides truthfully for unknowns, and
        // ordinary retained tiles stay plain.
        let unknown = KnownState::default();
        assert_eq!(normalize_wire_flags(true, false, &unknown), (true, false));
        assert_eq!(
            normalize_wire_flags(false, false, &known(false)),
            (false, false)
        );
    }

    #[test]
    fn resize_repeat_continues_only_on_focus_direction_mode_match() {
        // Exact Windows `resize_repeat_next` parity: first press is index
        // 0 (the shared 12px step), continuation bumps the stored next,
        // and any focus/direction/mode change restarts at 0.
        let (first, state) = resize_repeat_next(None, "1001_1", "right", "outwards");
        assert_eq!(first, 0);
        assert_eq!(state.next, 1);
        let (second, state) = resize_repeat_next(Some(state), "1001_1", "right", "outwards");
        assert_eq!(second, 1);
        assert_eq!(state.next, 2);
        // Mismatches restart; key-up never enters (no reset input here).
        for (focused, direction, mode) in [
            ("1001_2", "right", "outwards"),
            ("1001_1", "left", "outwards"),
            ("1001_1", "right", "inwards"),
        ] {
            let (index, next) = resize_repeat_next(Some(state.clone()), focused, direction, mode);
            assert_eq!(index, 0, "{focused}/{direction}/{mode} restarts");
            assert_eq!(next.next, 1);
        }
        // Saturation: the index never wraps on long holds (the core caps
        // the pixel step at 20px downstream).
        let mut state = ResizeRepeat {
            focused: "1001_1".to_owned(),
            direction: "right".to_owned(),
            mode: "outwards".to_owned(),
            next: u32::MAX,
        };
        let (index, next) = resize_repeat_next(Some(state.clone()), "1001_1", "right", "outwards");
        assert_eq!(index, u32::MAX);
        assert_eq!(next.next, u32::MAX);
        state.next = 41;
        let (index, _) = resize_repeat_next(Some(state), "1001_1", "right", "outwards");
        assert_eq!(index, 41);
    }

    // -- Native member partition -------------------------------------------------

    use crate::runtime_types::{NativeContext, NativeDomain, ScopedWindowMeta};
    use tiler_core::directional::{OutputId, WorkspaceId};

    fn native_ctx() -> NativeContext {
        NativeContext {
            revision: 7,
            domains: vec![
                NativeDomain {
                    cg_id: 1,
                    uuid: Some("uuid-1".to_owned()),
                    output: OutputId("macos-display-1".to_owned()),
                    workspace: WorkspaceId("space-11".to_owned()),
                    space: 11,
                    current: true,
                    readable: true,
                    bounds: Rect {
                        x: 0,
                        y: 0,
                        w: 1440,
                        h: 900,
                    },
                    visible: Rect {
                        x: 0,
                        y: 0,
                        w: 1440,
                        h: 900,
                    },
                },
                NativeDomain {
                    cg_id: 2,
                    uuid: Some("uuid-2".to_owned()),
                    output: OutputId("macos-display-2".to_owned()),
                    workspace: WorkspaceId("space-21".to_owned()),
                    space: 21,
                    current: true,
                    readable: true,
                    bounds: Rect {
                        x: 1440,
                        y: 0,
                        w: 1440,
                        h: 900,
                    },
                    visible: Rect {
                        x: 1440,
                        y: 0,
                        w: 1440,
                        h: 900,
                    },
                },
            ],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        }
    }

    fn observed(wid: u32, x: i32, y: i32, w: i32, h: i32) -> ObservedWindow {
        ObservedWindow {
            wid,
            x,
            y,
            w,
            h,
            floating: false,
            fullscreen: false,
            hints: WindowSizeHints::none(),
        }
    }

    fn meta(wid: u32, spaces: &[u64]) -> ScopedWindowMeta {
        ScopedWindowMeta {
            wid,
            spaces: spaces.to_vec(),
            fullscreen: false,
            minimized: false,
            hidden: false,

            role: None,

            subrole: None,
            modal: None,
            resizable: None,
            layer: None,
            app_id: None,
            activation_policy: None,
        }
    }

    fn retained_with(
        apps: &[(u32, Vec<ObservedWindow>)],
        homing: &[(&str, DomainKey)],
        known: &[DomainKey],
    ) -> RetainedCore {
        let mut retained = RetainedCore::default();
        for (pid, windows) in apps {
            retained.apps.insert(
                *pid,
                RetainedApp {
                    generation: 1,
                    seq_last: 1,
                    cmd_counter: 0,
                    windows: windows.clone(),
                    focused_wid: None,
                    roster: std::collections::BTreeMap::new(),
                    roster_incomplete: false,
                    roster_cause: String::new(),
                },
            );
        }
        for (id, key) in homing {
            retained
                .window_domains
                .insert((*id).to_owned(), (*key).clone());
        }
        for key in known {
            retained.known_domains.insert(
                key.clone(),
                OutputDomain {
                    id: key.output.clone(),
                    workspace: key.workspace.clone(),
                    bounds: Rect {
                        x: 0,
                        y: 0,
                        w: 1,
                        h: 1,
                    },
                    gap: 0,
                    adjacent: BTreeMap::new(),
                },
            );
        }
        retained
    }

    #[test]
    fn retained_occupancy_groups_current_and_hidden_members() {
        use tiler_core::directional::OutputId;
        let d1 = DomainKey {
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("space-11".to_owned()),
        };
        let d2 = DomainKey {
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("space-12".to_owned()),
        };
        let d3 = DomainKey {
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("space-13".to_owned()),
        };
        let retained = retained_with(
            &[
                (
                    100,
                    vec![observed(1, 10, 10, 100, 100), observed(2, 10, 10, 50, 50)],
                ),
                (200, vec![observed(5, 10, 10, 100, 100)]),
                // PID 300 reports a window with no homing: unmapped, never
                // a member anywhere.
                (300, vec![observed(9, 10, 10, 100, 100)]),
            ],
            &[
                ("100_1", d1.clone()),
                ("100_2", d1.clone()),
                ("200_5", d2.clone()),
            ],
            &[d1.clone(), d2.clone(), d3.clone()],
        );
        let grouped = retained_occupancy(&retained);
        // Every known domain rides — including the memberless one (the
        // caller proves emptiness via the context revision, never here).
        assert_eq!(grouped.get(&d1), Some(&vec![(100, 1), (100, 2)]));
        assert_eq!(grouped.get(&d2), Some(&vec![(200, 5)]));
        assert_eq!(grouped.get(&d3), Some(&vec![]));
        assert_eq!(grouped.len(), 3, "no unmapped window invents a domain");
    }

    #[test]
    fn partition_homes_by_membership_never_geometry() {
        let ctx = native_ctx();
        // Geometry sits inside display 1's area for every window: only
        // membership decides (a geometry reader would home all three to
        // display 1).
        let windows = vec![
            observed(1, 10, 10, 100, 100),
            observed(2, 10, 10, 100, 100),
            observed(3, 10, 10, 100, 100),
            observed(4, 10, 10, 100, 100),
            observed(5, 10, 10, 100, 100),
        ];
        let meta = vec![
            meta(1, &[11]),
            meta(2, &[21]),
            meta(3, &[99]),
            meta(4, &[11, 21]),
            meta(5, &[]),
        ];
        let (members, omitted) = partition_scoped_members(&windows, &meta, &ctx);
        assert_eq!(omitted, 3, "other/sticky/unknown omit");
        assert_eq!(members.len(), 2);
        let d1 = DomainKey {
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("space-11".to_owned()),
        };
        let d2 = DomainKey {
            output: OutputId("macos-display-2".to_owned()),
            workspace: WorkspaceId("space-21".to_owned()),
        };
        assert_eq!(
            members
                .get(&d1)
                .map(|w| w.iter().map(|w| w.wid).collect::<Vec<_>>()),
            Some(vec![1])
        );
        assert_eq!(
            members
                .get(&d2)
                .map(|w| w.iter().map(|w| w.wid).collect::<Vec<_>>()),
            Some(vec![2])
        );
    }

    #[test]
    fn partition_metadataless_windows_omit() {
        // No metadata entry at all: unknown home, omitted (never guessed
        // into a domain from geometry).
        let ctx = native_ctx();
        let windows = vec![observed(9, 10, 10, 100, 100)];
        let (members, omitted) = partition_scoped_members(&windows, &[], &ctx);
        assert!(members.is_empty());
        assert_eq!(omitted, 1);
    }

    #[test]
    fn partition_shared_space_arbitrates_by_overlap() {
        // Both domains home the same current Space: the observed rect
        // picks the unique overlap winner; ties and misses omit.
        let mut ctx = native_ctx();
        ctx.domains[1].space = 11;
        ctx.domains[1].workspace = WorkspaceId("space-11".to_owned());
        let windows = vec![
            observed(1, 100, 100, 200, 200),
            observed(2, 1500, 100, 200, 200),
            observed(3, 1340, 100, 200, 200),
            observed(4, 5000, 5000, 10, 10),
        ];
        let meta = vec![
            meta(1, &[11]),
            meta(2, &[11]),
            meta(3, &[11]),
            meta(4, &[11]),
        ];
        let (members, omitted) = partition_scoped_members(&windows, &meta, &ctx);
        let d1 = DomainKey {
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("space-11".to_owned()),
        };
        let d2 = DomainKey {
            output: OutputId("macos-display-2".to_owned()),
            workspace: WorkspaceId("space-11".to_owned()),
        };
        let wids = |key: &DomainKey| {
            members
                .get(key)
                .map(|w| w.iter().map(|w| w.wid).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        assert_eq!(wids(&d1), vec![1]);
        assert_eq!(wids(&d2), vec![2]);
        // Window 3 straddles the seam exactly (100px each side): tie omits.
        // Window 4 overlaps nothing: omits.
        assert_eq!(omitted, 2);
    }

    #[test]
    fn excluded_minimized_and_hidden_rows_retain_truthful_raw_facts() {
        use crate::classifier::ExcludeReason;
        use crate::runtime_types::ScopedBackendSnapshot;
        let ctx = native_ctx();
        let mut retained = RetainedCore::default();
        retained.apps.insert(
            1001,
            RetainedApp {
                generation: 1,
                seq_last: 1,
                cmd_counter: 0,
                windows: Vec::new(),
                focused_wid: None,
                roster: std::collections::BTreeMap::new(),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        let meta_row = |wid: u32, minimized: bool, hidden: bool| ScopedWindowMeta {
            wid,
            spaces: Vec::new(),
            fullscreen: false,
            minimized,
            hidden,
            role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
            subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
            modal: Some(false),
            resizable: Some(true),
            layer: Some(0),
            app_id: Some("com.example.app".to_owned()),
            activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
        };
        let snapshot = ScopedBackendSnapshot {
            windows: Vec::new(),
            focused_wid: None,
            focus_cg_owned: false,
            focus_evidence: None,
            sys_focus: None,
            global_focus: None,
            meta: vec![meta_row(1, true, false), meta_row(2, false, true)],
            excluded: 3,
            excluded_reasons: vec![
                crate::runtime_types::ExcludedOmission {
                    wid: 1,
                    reason: ExcludeReason::Minimized,
                },
                crate::runtime_types::ExcludedOmission {
                    wid: 2,
                    reason: ExcludeReason::HiddenApp,
                },
                crate::runtime_types::ExcludedOmission {
                    wid: 3,
                    reason: ExcludeReason::OwnBundle,
                },
            ],
            cg_complete: true,
            cg_owner_wids: Vec::new(),
            cg_alive: Vec::new(),
            revision: 7,
        };
        let closed = apply_roster_covering(&mut retained, 1001, &snapshot, &ctx);
        assert!(closed.is_empty(), "exclusions never mint closes");
        let app = retained
            .apps
            .get(&1001)
            .expect("covering snapshot owns roster");
        let min = app.roster.get(&1).expect("minimized row retained");
        assert!(min.minimized_meta);
        assert!(!min.hidden_meta);
        let hid = app.roster.get(&2).expect("hidden-app row retained");
        assert!(!hid.minimized_meta);
        assert!(hid.hidden_meta);
        for (wid, entry) in [(1u32, min), (2u32, hid)] {
            let raw = entry.raw_facts();
            assert_eq!(
                raw.role.as_deref(),
                Some(crate::classifier::ROLE_WINDOW),
                "wid {wid} keeps its read role"
            );
            assert_eq!(raw.layer, Some(0), "wid {wid} keeps its read layer");
            assert_eq!(
                raw.app_id.as_deref(),
                Some("com.example.app"),
                "wid {wid} keeps its owner bundle"
            );
            assert_eq!(
                raw.activation_policy,
                Some(tiler_core::world_report::ActivationPolicy::Regular),
                "wid {wid} keeps its neutral policy"
            );
        }
        assert_eq!(
            min.raw_facts().host_hidden,
            Some(false),
            "genuinely minimized is not host-hidden"
        );
        assert_eq!(
            hid.raw_facts().host_hidden,
            Some(true),
            "hidden-app reads host-hidden"
        );
        let own = app.roster.get(&3).expect("own-bundle row retained");
        assert_eq!(
            own.raw_facts(),
            crate::runtime_types::WindowRawFacts::default(),
            "policy/own exclusions stay fact-free"
        );
    }

    #[test]
    fn member_mapping_tracks_and_prunes_per_pid() {
        let mut retained = RetainedCore::default();
        let d1 = DomainKey {
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("space-11".to_owned()),
        };
        let d2 = DomainKey {
            output: OutputId("macos-display-2".to_owned()),
            workspace: WorkspaceId("space-21".to_owned()),
        };
        let mut members: BTreeMap<DomainKey, Vec<ObservedWindow>> = BTreeMap::new();
        members.insert(d1.clone(), vec![observed(1, 0, 0, 10, 10)]);
        members.insert(d2.clone(), vec![observed(2, 0, 0, 10, 10)]);
        // Retained app windows ride alongside the mapping (the engine
        // stores member windows per app; the mapping homes them).
        retained.apps.insert(
            1001,
            RetainedApp {
                generation: 1,
                seq_last: 1,
                cmd_counter: 0,
                windows: vec![observed(1, 0, 0, 10, 10), observed(2, 0, 0, 10, 10)],
                focused_wid: None,
                roster: std::collections::BTreeMap::new(),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        note_scoped_members(&mut retained, 1001, &members);
        assert_eq!(
            domain_member_apps(&retained, &d1),
            vec![(1001, vec![observed(1, 0, 0, 10, 10)])]
        );
        // A new observation for the same PID replaces its mappings (window
        // 1 authoritative loss) without touching other PIDs.
        retained
            .window_domains
            .insert("1002_9".to_owned(), d2.clone());
        let mut next: BTreeMap<DomainKey, Vec<ObservedWindow>> = BTreeMap::new();
        next.insert(d2.clone(), vec![observed(2, 0, 0, 10, 10)]);
        note_scoped_members(&mut retained, 1001, &next);
        assert!(domain_member_apps(&retained, &d1).is_empty());
        assert_eq!(
            retained.window_domains.get("1002_9"),
            Some(&d2),
            "other PIDs survive a PID-local re-home"
        );
        // Terminate prunes the whole PID.
        forget_app_members(&mut retained, 1001);
        assert!(!retained.window_domains.contains_key("1001_2"));
        assert!(retained.window_domains.contains_key("1002_9"));
    }

    #[test]
    fn managed_facts_publish_generation_source_fullscreen_and_derived_borderless() {
        // The narrow managed publication: generation, homing source,
        // current actuation, retained fullscreen, classifier-excluded
        // minimized lifetime, and the retained revision — never cached
        // topology or dispatch-time re-sampling. Unknown windows refuse
        // (never guessed).
        let mut retained = RetainedCore {
            native_revision: 9,
            ..RetainedCore::default()
        };
        let d1 = DomainKey {
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("space-11".to_owned()),
        };
        let plain = observed(1, 0, 0, 10, 10);
        let mut full = observed(2, 0, 0, 10, 10);
        full.fullscreen = true;
        let derived = observed(3, 0, 0, 10, 10);
        retained.apps.insert(
            1001,
            RetainedApp {
                generation: 7,
                seq_last: 1,
                cmd_counter: 0,
                windows: vec![plain, full, derived],
                focused_wid: None,
                // Window 3's presentation fact is fullscreen (derived
                // borderless) while its raw observed leg stays false.
                roster: BTreeMap::from([(
                    3,
                    RosterEntry {
                        observed: Some(derived),
                        spaces: vec![11],
                        detached_membership: None,
                        fullscreen_meta: true,
                        minimized_meta: false,
                        hidden_meta: false,
                        excluded: None,
                        role: None,
                        subrole: None,
                        modal: None,
                        resizable: None,
                        layer: None,
                        app_id: None,
                        activation_policy: None,
                    },
                )]),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        let mut members: BTreeMap<DomainKey, Vec<ObservedWindow>> = BTreeMap::new();
        members.insert(
            d1.clone(),
            vec![
                observed(1, 0, 0, 10, 10),
                observed(2, 0, 0, 10, 10),
                derived,
            ],
        );
        note_scoped_members(&mut retained, 1001, &members);
        // Classifier-excluded minimized lifetime for window 1 only.
        retained.minimized.insert(
            "1001_1".to_owned(),
            MinimizedRecord {
                window: WindowId("1001_1".to_owned()),
                output: OutputId("macos-display-1".to_owned()),
                workspace: WorkspaceId("space-11".to_owned()),
                sticky: false,
                minimized: true,
                host_hidden: false,
                fullscreen: false,
                process_id: None,
                role: None,
                subrole: None,
                modal: None,
                resizable: None,
                layer: None,
                app_id: None,
                activation_policy: None,
            },
        );
        let ctx = native_ctx();
        let facts = retained
            .engine_managed_facts_for("1001_1", Some(&ctx))
            .expect("homed window publishes");
        assert_eq!(facts.generation, 7);
        assert_eq!(facts.source, d1);
        assert!(facts.source_current, "homed current domain actuates");
        assert!(!facts.fullscreen);
        assert!(!facts.borderless_protected);
        assert!(facts.minimized, "classifier exclusion publishes");
        assert_eq!(facts.revision, 9);
        let full_facts = retained
            .engine_managed_facts_for("1001_2", Some(&ctx))
            .expect("homed window publishes");
        assert!(full_facts.fullscreen);
        assert!(
            !full_facts.borderless_protected,
            "raw fullscreen is not derived protection"
        );
        assert!(!full_facts.minimized);
        let derived_facts = retained
            .engine_managed_facts_for("1001_3", Some(&ctx))
            .expect("homed window publishes");
        assert!(!derived_facts.fullscreen, "raw leg stays false");
        assert!(derived_facts.borderless_protected);
        assert!(!derived_facts.minimized);
        // A missing context withholds actuation without losing identity.
        let no_ctx = retained
            .engine_managed_facts_for("1001_1", None)
            .expect("identity still publishes");
        assert!(!no_ctx.source_current);
        // Unhomed, unknown-PID, and unparsable windows publish nothing.
        assert!(
            retained
                .engine_managed_facts_for("1001_9", Some(&ctx))
                .is_none()
        );
        assert!(
            retained
                .engine_managed_facts_for("9999_1", Some(&ctx))
                .is_none()
        );
        assert!(
            retained
                .engine_managed_facts_for("not-a-window", Some(&ctx))
                .is_none()
        );
    }

    #[test]
    fn cg_held_wids_exact_covering_hold_then_fresh_disappearance_prunes() {
        use crate::runtime_types::{CgAliveDetail, RetainedFullscreenRead, ScopedBackendSnapshot};
        fn live_entry(wid: u32) -> RosterEntry {
            RosterEntry {
                observed: Some(observed(wid, 0, 0, 100, 100)),
                spaces: Vec::new(),
                detached_membership: None,
                fullscreen_meta: false,
                minimized_meta: false,
                hidden_meta: false,
                excluded: None,
                role: None,
                subrole: None,
                modal: None,
                resizable: None,
                layer: None,
                app_id: None,
                activation_policy: None,
            }
        }
        fn covering_snapshot(
            cg_owner_wids: Vec<u32>,
            cg_alive: Vec<CgAliveDetail>,
        ) -> ScopedBackendSnapshot {
            ScopedBackendSnapshot {
                windows: vec![observed(8, 0, 0, 100, 100)],
                focused_wid: None,
                focus_cg_owned: false,
                focus_evidence: None,
                sys_focus: None,
                global_focus: None,
                meta: vec![meta(8, &[11])],
                excluded: 0,
                excluded_reasons: Vec::new(),
                cg_complete: true,
                cg_owner_wids,
                cg_alive,
                revision: 7,
            }
        }
        let ctx = native_ctx();
        let d1 = DomainKey {
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("space-11".to_owned()),
        };
        let mut retained = RetainedCore::default();
        retained.apps.insert(
            1001,
            RetainedApp {
                generation: 1,
                seq_last: 1,
                cmd_counter: 0,
                windows: Vec::new(),
                focused_wid: None,
                roster: BTreeMap::from([(7, live_entry(7))]),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        retained.window_domains.insert("1001_7".to_owned(), d1);
        // Covering read: sibling 8 live, managed 7 AX-absent but CG-owned
        // (plus AX-never-enumerated chrome 99). 7 is the exact held wid.
        let snap = covering_snapshot(
            vec![7, 8, 99],
            vec![CgAliveDetail {
                wid: 7,
                spaces: vec![11],
                layer: 0,
                onscreen: true,
                bounds: Some((0, 0, 100, 100)),
                retained: RetainedFullscreenRead::NotAttempted,
            }],
        );
        let closed = apply_roster_covering(&mut retained, 1001, &snap, &ctx);
        assert!(closed.is_empty(), "cg-alive wid is retained, never closed");
        assert_eq!(
            retained.apps.get(&1001).expect("app").roster_cause,
            "cg-alive"
        );
        let extra = rehydrate_cg_alive(&mut retained, 1001, &snap, &ctx, true);
        let (mut members, _) = partition_scoped_members(&snap.windows, &snap.meta, &ctx);
        for (key, windows) in extra {
            members.entry(key).or_default().extend(windows);
        }
        note_scoped_members(&mut retained, 1001, &members);
        let held = cg_held_wids(&retained, 1001, &snap, &ctx, true);
        assert_eq!(
            held,
            vec![7],
            "exact held wid only; chrome 99 and live sibling 8 never arm"
        );
        // One timeline, held at t=0: the production scheduler arms the
        // exact held set from this acceptance. Fake-CG probe at +50
        // still lists 7 (spent, next wait 100); probe at +150 no longer
        // lists it — disappearance decision at 150 ms, far before the
        // ordinary AX backstop — then the fresh snapshot below prunes.
        {
            use crate::native_tile_backend::{
                CloseRecoveryAction, CloseRecoveryOutcome, CloseRecoveryScheduler,
            };
            let mut sched = CloseRecoveryScheduler::default();
            sched.sync(&held, 0);
            assert_eq!(sched.next_deadline_ms(false), Some(50));
            assert_eq!(
                sched.due_action(50, false, false),
                CloseRecoveryAction::QueryCg(vec![7])
            );
            assert_eq!(
                sched.record_cg_query(50, &[7], true, &[7, 8, 99]),
                CloseRecoveryOutcome::StillOwned
            );
            assert_eq!(sched.next_deadline_ms(false), Some(150));
            assert_eq!(
                sched.due_action(150, false, false),
                CloseRecoveryAction::QueryCg(vec![7])
            );
            assert_eq!(
                sched.record_cg_query(150, &[7], true, &[8, 99]),
                CloseRecoveryOutcome::Disappeared(vec![7]),
                "first actual CG disappearance decides snapshot-now at 150 ms"
            );
            assert_eq!(sched.next_deadline_ms(false), None);
        }
        // First actual disappearance: a fresh covering snapshot (sibling
        // remains) with a complete oracle not listing 7 prunes it at once.
        let gone = covering_snapshot(vec![8], Vec::new());
        let closed = apply_roster_covering(&mut retained, 1001, &gone, &ctx);
        assert_eq!(closed, vec![WindowId("1001_7".to_owned())]);
        let app = retained.apps.get(&1001).expect("app");
        assert!(!app.roster.contains_key(&7), "disappeared wid removed");
        assert!(
            app.roster.contains_key(&8),
            "sibling remains (covering reflow)"
        );
        assert_eq!(
            cg_held_wids(&retained, 1001, &gone, &ctx, true),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn cg_held_wids_continuing_non_covering_disarms_removed_keeps_budget() {
        use crate::runtime_types::ScopedBackendSnapshot;
        fn live_entry(wid: u32) -> RosterEntry {
            RosterEntry {
                observed: Some(observed(wid, 0, 0, 100, 100)),
                spaces: Vec::new(),
                detached_membership: None,
                fullscreen_meta: false,
                minimized_meta: false,
                hidden_meta: false,
                excluded: None,
                role: None,
                subrole: None,
                modal: None,
                resizable: None,
                layer: None,
                app_id: None,
                activation_policy: None,
            }
        }
        fn blank_snapshot(cg_owner_wids: Vec<u32>) -> ScopedBackendSnapshot {
            ScopedBackendSnapshot {
                windows: Vec::new(),
                focused_wid: None,
                focus_cg_owned: false,
                focus_evidence: None,
                sys_focus: None,
                global_focus: None,
                meta: Vec::new(),
                excluded: 0,
                excluded_reasons: Vec::new(),
                cg_complete: true,
                cg_owner_wids,
                cg_alive: Vec::new(),
                revision: 7,
            }
        }
        let ctx = native_ctx();
        let blank = blank_snapshot(vec![7, 8]);
        let mut retained = RetainedCore::default();
        retained.apps.insert(
            1001,
            RetainedApp {
                generation: 1,
                seq_last: 1,
                cmd_counter: 0,
                windows: Vec::new(),
                focused_wid: None,
                roster: BTreeMap::from([(7, live_entry(7)), (8, live_entry(8))]),
                roster_incomplete: true,
                roster_cause: "blank-hidden".to_owned(),
            },
        );
        // Still held after the non-covering read: identity preserved
        // (the owner's per-WID budget survives), never newly armed.
        assert_eq!(
            cg_held_wids_continuing(&retained, 1001, &blank, &ctx, true, &[7, 8]),
            vec![7, 8]
        );
        assert!(
            cg_held_wids_continuing(&retained, 1001, &blank, &ctx, true, &[9]).is_empty(),
            "non-covering intersection never arms a wid outside the previous set"
        );
        // Authoritative removal: prune 8 from the roster (as the
        // non-covering current-homed prune does) — 8 disarms, 7 stays.
        retained.apps.get_mut(&1001).expect("app").roster.remove(&8);
        assert_eq!(
            cg_held_wids_continuing(&retained, 1001, &blank, &ctx, true, &[7, 8]),
            vec![7],
            "removed lifetime disarms without touching the continuing budget"
        );
        // Grounding: homing 7 (fresh member) also drops it.
        retained.window_domains.insert(
            "1001_7".to_owned(),
            DomainKey {
                output: OutputId("macos-display-1".to_owned()),
                workspace: WorkspaceId("space-11".to_owned()),
            },
        );
        assert!(cg_held_wids_continuing(&retained, 1001, &blank, &ctx, true, &[7]).is_empty());
    }

    #[test]
    fn cg_held_wids_noise_never_arms() {
        use crate::classifier::ExcludeReason;
        use crate::runtime_types::{
            CgAliveDetail, ExcludedOmission, RetainedFullscreenRead, ScopedBackendSnapshot,
        };
        fn entry(wid: u32) -> RosterEntry {
            RosterEntry {
                observed: Some(observed(wid, 0, 0, 100, 100)),
                spaces: Vec::new(),
                detached_membership: None,
                fullscreen_meta: false,
                minimized_meta: false,
                hidden_meta: false,
                excluded: None,
                role: None,
                subrole: None,
                modal: None,
                resizable: None,
                layer: None,
                app_id: None,
                activation_policy: None,
            }
        }
        fn retained_with_roster(roster: BTreeMap<u32, RosterEntry>) -> RetainedCore {
            let mut retained = RetainedCore::default();
            retained.apps.insert(
                1001,
                RetainedApp {
                    generation: 1,
                    seq_last: 1,
                    cmd_counter: 0,
                    windows: Vec::new(),
                    focused_wid: None,
                    roster,
                    roster_incomplete: true,
                    roster_cause: "cg-alive".to_owned(),
                },
            );
            retained
        }
        fn snap(
            windows: Vec<ObservedWindow>,
            excluded_reasons: Vec<ExcludedOmission>,
            cg_complete: bool,
            cg_owner_wids: Vec<u32>,
            cg_alive: Vec<CgAliveDetail>,
        ) -> ScopedBackendSnapshot {
            let meta_rows: Vec<_> = windows.iter().map(|w| meta(w.wid, &[11])).collect();
            ScopedBackendSnapshot {
                windows,
                focused_wid: None,
                focus_cg_owned: false,
                focus_evidence: None,
                sys_focus: None,
                global_focus: None,
                meta: meta_rows,
                excluded: excluded_reasons.len(),
                excluded_reasons,
                cg_complete,
                cg_owner_wids,
                cg_alive,
                revision: 7,
            }
        }
        let ctx = native_ctx();
        // CG-unreadable initial state: unknown oracle arms nothing.
        let retained = retained_with_roster(BTreeMap::from([(7, entry(7))]));
        let unreadable = snap(
            vec![observed(8, 0, 0, 100, 100)],
            Vec::new(),
            false,
            Vec::new(),
            Vec::new(),
        );
        assert!(cg_held_wids(&retained, 1001, &unreadable, &ctx, true).is_empty());
        // Non-covering empty read: hidden/unknown rules preserved, no arm.
        let blank = snap(Vec::new(), Vec::new(), true, vec![7], Vec::new());
        assert!(cg_held_wids(&retained, 1001, &blank, &ctx, true).is_empty());
        // Minimized-excluded lifetime rides its record, never arms.
        let mut min_entry = entry(7);
        min_entry.excluded = Some(ExcludeReason::Minimized);
        let retained_min = retained_with_roster(BTreeMap::from([(7, min_entry)]));
        let minimized = snap(
            vec![observed(8, 0, 0, 100, 100)],
            vec![ExcludedOmission {
                wid: 7,
                reason: ExcludeReason::Minimized,
            }],
            true,
            vec![7, 8],
            Vec::new(),
        );
        assert!(cg_held_wids(&retained_min, 1001, &minimized, &ctx, true).is_empty());

        // Healthy hidden rehome and healthy parked lifetimes never arm.
        let detail = |wid: u32, sid: u64| CgAliveDetail {
            wid,
            spaces: vec![sid],
            layer: 0,
            onscreen: true,
            bounds: Some((0, 0, 100, 100)),
            retained: RetainedFullscreenRead::NotAttempted,
        };
        // Hidden: singleton homing a non-current domain re-homes in rehydrate.
        let mut hidden_ctx = native_ctx();
        hidden_ctx.domains[1].current = false;
        let mut hidden_retained = retained_with_roster(BTreeMap::from([(7, entry(7))]));
        let hidden_snap = snap(
            vec![observed(8, 0, 0, 100, 100)],
            Vec::new(),
            true,
            vec![7, 8],
            vec![detail(7, 21)],
        );
        let _ = apply_roster_covering(&mut hidden_retained, 1001, &hidden_snap, &hidden_ctx);
        let extra = rehydrate_cg_alive(&mut hidden_retained, 1001, &hidden_snap, &hidden_ctx, true);
        assert!(!extra.is_empty(), "hidden wid really re-homed");
        let (mut members, _) =
            partition_scoped_members(&hidden_snap.windows, &hidden_snap.meta, &hidden_ctx);
        for (key, windows) in extra {
            members.entry(key).or_default().extend(windows);
        }
        note_scoped_members(&mut hidden_retained, 1001, &members);
        assert!(
            cg_held_wids(&hidden_retained, 1001, &hidden_snap, &hidden_ctx, true).is_empty(),
            "healthy hidden lifetime does not arm"
        );
        // Parked: exact detached singleton already witnessed parks the wid.
        let mut parked_ctx = native_ctx();
        parked_ctx.detached_spaces.insert(55, (1, false));
        let mut parked_obs = observed(7, 0, 0, 100, 100);
        parked_obs.fullscreen = true;
        let mut parked_entry = entry(7);
        parked_entry.observed = Some(parked_obs);
        parked_entry.detached_membership = Some((7, 55));
        let mut parked_retained = retained_with_roster(BTreeMap::from([(7, parked_entry)]));
        let parked_snap = snap(
            vec![observed(8, 0, 0, 100, 100)],
            Vec::new(),
            true,
            vec![7, 8],
            vec![detail(7, 55)],
        );
        let _ = apply_roster_covering(&mut parked_retained, 1001, &parked_snap, &parked_ctx);
        let _ = rehydrate_cg_alive(&mut parked_retained, 1001, &parked_snap, &parked_ctx, true);
        assert_eq!(
            parked_retained
                .apps
                .get(&1001)
                .expect("app")
                .roster
                .get(&7)
                .expect("parked")
                .detached_membership,
            Some((7, 55)),
            "parked path really taken"
        );
        let (members, _) =
            partition_scoped_members(&parked_snap.windows, &parked_snap.meta, &parked_ctx);
        note_scoped_members(&mut parked_retained, 1001, &members);
        assert!(
            cg_held_wids(&parked_retained, 1001, &parked_snap, &parked_ctx, true).is_empty(),
            "healthy parked lifetime does not arm"
        );
    }
}
