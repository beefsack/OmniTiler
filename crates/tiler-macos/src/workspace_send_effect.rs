#![forbid(unsafe_code)]

//! Scoped managed-send identity, fresh proof, and serialized effect handoff
//! (armed for numbered send-follow 1..9; trailing send-0, stays, relative
//! sends, and outputs stay refused).
//!
//! Nothing here arms a send or enables a holder. This module is the proven
//! seam the live native backend
//! ([`crate::workspace_send_native::LiveManagedSendBackend`]) runs on the
//! dedicated effect owner:
//!
//! - [`ManagedSendTarget`]: the admission-pinned identity. Private fields
//!   (PID, WID, app-lifetime generation, source domain, target SID,
//!   topology revision, operation identity) are bound once at admission
//!   from retained engine truth — never re-sampled at dispatch — and read
//!   only through getters. A replacement focus window or a relaunched PID
//!   lifetime can never substitute through this type.
//! - [`prove_managed_send`]: the pure fresh-proof verdict over
//!   [`SendFreshEvidence`]. Scope/current membership, ordinary visible
//!   non-fullscreen state, unchanged lifetime/topology, pinned source
//!   homing, fresh focus naming the exact target with SLPS/direct-AX/
//!   NSWorkspace agreement, fresh CG ownership/geometry, and both
//!   positional AX and WindowServer hits at the grab point must all name
//!   the pinned target. Unknown, unreadable, stale, or disagreeing
//!   evidence refuses — including a pure focus swap that leaves the pinned
//!   subject otherwise managed and readable. Sequential proof is not an
//!   atomic OS transaction: the future owner repeats the applicable fresh
//!   proof immediately before each actuation edge.
//! - [`SendEffectHandoff`]: the serialized single-flight lane between the
//!   engine (nonblocking [`SendEffectHandoff::submit`]), one dedicated
//!   effect owner (blocking take/prove/act/finish off the engine, AppKit,
//!   and per-app observation owners), and the main thread (nonblocking
//!   [`SendEffectHandoff::poll_completion_for`]). Requests and completions
//!   fence on the same operation identity plus lifetime generation and
//!   topology revision; stale results drop counted without replay.
//!   Cancellation is a request-to-stop ([`SendEffectHandoff::cancel`]):
//!   pending and completed requests drop, an inflight one stays busy and
//!   flagged until its terminal completion or a shutdown
//!   [`SendEffectHandoff::release`] after the owner thread has exited.
//!
//! Native integration: the dedicated owner thread runs current
//! engine-managed facts plus fresh create/use/drop AX reads plus the
//! bounded [`crate::space_drag_transfer::run_drag_leg`] drag there,
//! calling [`prove_managed_send`] before each actuation edge. Pending
//! key-up and mouse-up release edges bypass fresh target gates
//! (release-first executor guarantee — release never re-proves, it always
//! releases).
//! Only submission and completion observation run on the main thread, never
//! AX waits or native settlement. No periodic AX proof query is added by
//! this lane: one submission proves once per edge on the owner thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tiler_core::directional::OutputId;
use tiler_core::session::DomainKey;
use tiler_core::world_report::FrameSetter;

use crate::runtime_types::{ClaimedSelect, parse_window_id};

/// Admission-pinned managed-send target: the only window a live send may
/// grab. All fields are private so admission pins them once and every
/// later reader compares against the same pins - no replacement focus
/// window, no relaunched lifetime, no moved source domain. The `follow`
/// intent rides pinned too (stays return the view to the pinned source).
/// Stay-only source pins (`source_sid`, `source_focus`) travel here so the
/// single-flight owner routes without re-sampling; explicit
/// [`ManagedSendTarget::bind_stay`] sets them for offline tests, and
/// `from_claim` converts only admission-pinned core-proven stay fallbacks
/// (resident or proven-empty, never unknown).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedSendTarget {
    pid: u32,
    wid: u32,
    window: String,
    app_generation: u64,
    source: DomainKey,
    target_sid: u64,
    revision: u64,
    operation_id: String,
    follow: bool,
    source_sid: Option<u64>,
    source_focus: Option<String>,
}

impl ManagedSendTarget {
    /// Pin a target from explicit admission-time truth. Refuses empty or
    /// zero identities rather than guessing. Follow targets carry no stay
    /// pins; stay targets pin them through [`ManagedSendTarget::bind_stay`]
    /// or [`ManagedSendTarget::from_claim`].
    pub fn bind(
        pid: u32,
        wid: u32,
        app_generation: u64,
        source: DomainKey,
        target_sid: u64,
        revision: u64,
        operation_id: &str,
    ) -> Result<Self, String> {
        Self::bind_inner(
            pid,
            wid,
            app_generation,
            source,
            target_sid,
            revision,
            operation_id,
            true,
            None,
            None,
        )
    }

    /// Pin a stay target: the follow intent is false and the return leg
    /// selects back to exactly `source_sid` with the `source_focus`
    /// fallback (`None` is an empty source and makes no focus claim).
    /// Refuses zero SIDs instead of guessing.
    #[allow(clippy::too_many_arguments)]
    pub fn bind_stay(
        pid: u32,
        wid: u32,
        app_generation: u64,
        source: DomainKey,
        target_sid: u64,
        revision: u64,
        operation_id: &str,
        source_sid: u64,
        source_focus: Option<&str>,
    ) -> Result<Self, String> {
        if source_sid == 0 {
            return Err("send target unpinned: zero source SID; refusing".to_owned());
        }
        Self::bind_inner(
            pid,
            wid,
            app_generation,
            source,
            target_sid,
            revision,
            operation_id,
            false,
            Some(source_sid),
            source_focus.map(str::to_owned),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_inner(
        pid: u32,
        wid: u32,
        app_generation: u64,
        source: DomainKey,
        target_sid: u64,
        revision: u64,
        operation_id: &str,
        follow: bool,
        source_sid: Option<u64>,
        source_focus: Option<String>,
    ) -> Result<Self, String> {
        if pid == 0 || wid == 0 {
            return Err("send target unpinned: zero PID/WID; refusing".to_owned());
        }
        if target_sid == 0 {
            return Err("send target unpinned: zero target SID; refusing".to_owned());
        }
        if operation_id.is_empty() {
            return Err("send target unpinned: empty operation identity; refusing".to_owned());
        }
        Ok(Self {
            window: format!("{pid}_{wid}"),
            pid,
            wid,
            app_generation,
            source,
            target_sid,
            revision,
            operation_id: operation_id.to_owned(),
            follow,
            source_sid,
            source_focus,
        })
    }

    /// Rebuild the pinned target from an admitted claim. Every admission
    /// pin must be present and consistent (subject parses to the pinned
    /// PID/WID, generation and source domain pinned at admission, the
    /// reply-bound target SID, revision bound at admission, operation
    /// identity minted): a claim without bound pins - e.g. a generation
    /// sampled later at dispatch or an unbound trailing target with no
    /// creation desire (known send-target-unknown) - refuses here instead
    /// of actuating. The target SID is the reply-bound live binding (never
    /// an input-ordinal pin): the owner converts it to the current live
    /// Desktop-N chord ordinal at dispatch and refuses when the bound SID
    /// left the live row. The follow intent rides from the
    /// claim action. Stay claims pin the return-leg focus fallback from
    /// admission: the engine pins the core-proven post-send source-MRU
    /// resident (or a proven-empty source) after dispatch and before the
    /// claim store, so this path only converts trustworthy pins and never
    /// synthesizes one. An unknown stay fallback refuses; `None` binds only
    /// on proven-empty, never as a mover/global/target default. Explicit
    /// stay targets remain constructible through
    /// [`ManagedSendTarget::bind_stay`] with caller-supplied pins for
    /// offline tests.
    pub fn from_claim(claim: &ClaimedSelect) -> Result<Self, String> {
        let follow = match &claim.action {
            crate::runtime_types::InputSemanticAction::WorkspaceSend { follow, .. } => *follow,
            _ => true,
        };
        let subject = claim.send_subject.as_deref().ok_or_else(|| {
            "send target unpinned: claim carries no subject window; refusing".to_owned()
        })?;
        let (pid, wid) = parse_window_id(subject).ok_or_else(|| {
            format!("send target unpinned: subject {subject:?} unparsable; refusing")
        })?;
        let app_generation = claim.send_generation.ok_or_else(|| {
            "send target unpinned: claim carries no app generation; refusing".to_owned()
        })?;
        let source = claim.send_source.clone().ok_or_else(|| {
            "send target unpinned: claim carries no source domain; refusing".to_owned()
        })?;
        let target_sid = claim.expected_sid.ok_or_else(|| {
            "send target unpinned: claim carries no target SID; refusing".to_owned()
        })?;
        let revision = claim.topology_revision.ok_or_else(|| {
            "send target unpinned: claim carries no topology revision; refusing".to_owned()
        })?;
        let operation_id = claim.operation_id.as_deref().ok_or_else(|| {
            "send target unpinned: claim carries no operation identity; refusing".to_owned()
        })?;
        if !follow {
            // The subject moves to the target on a stay, so it can never
            // serve as the source fallback: reusing it would fake the pin
            // and hold on every resident source.
            let source_sid = claim.send_source_sid.ok_or_else(|| {
                "send target unpinned: stay source focus unknown; refusing".to_owned()
            })?;
            if source_sid == 0 {
                return Err("send target unpinned: stay source focus unknown; refusing".to_owned());
            }
            let source_focus: Option<String> = match (
                claim.send_source_focus.as_deref(),
                claim.send_source_focus_empty,
            ) {
                // A focus pin plus the proven-empty flag contradicts itself:
                // a claimed resident and a claimed empty source cannot both
                // be true, so the pin is unproven and refuses.
                (Some(_), true) => {
                    return Err(
                        "send target unpinned: stay source focus unknown; refusing".to_owned()
                    );
                }
                (Some(focus), false) => {
                    if focus == subject {
                        return Err(
                            "send target unpinned: stay source focus unknown; refusing".to_owned()
                        );
                    }
                    if parse_window_id(focus).is_none() {
                        return Err(
                            "send target unpinned: stay source focus unknown; refusing".to_owned()
                        );
                    }
                    Some(focus.to_owned())
                }
                (None, true) => None,
                (None, false) => {
                    return Err(
                        "send target unpinned: stay source focus unknown; refusing".to_owned()
                    );
                }
            };
            let target = Self::bind_inner(
                pid,
                wid,
                app_generation,
                source,
                target_sid,
                revision,
                operation_id,
                follow,
                Some(source_sid),
                source_focus,
            )?;
            if target.window != subject {
                return Err(format!(
                    "send target unpinned: subject {subject:?} mismatches pinned PID/WID; refusing"
                ));
            }
            return Ok(target);
        }
        let target = Self::bind_inner(
            pid,
            wid,
            app_generation,
            source,
            target_sid,
            revision,
            operation_id,
            follow,
            None,
            None,
        )?;
        if target.window != subject {
            return Err(format!(
                "send target unpinned: subject {subject:?} mismatches pinned PID/WID; refusing"
            ));
        }
        Ok(target)
    }

    /// Pinned subject PID.
    #[must_use]
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    /// Pinned subject window ID.
    #[must_use]
    pub const fn wid(&self) -> u32 {
        self.wid
    }

    /// Pinned `"<pid>_<wid>"` subject identity.
    #[must_use]
    pub fn window(&self) -> &str {
        &self.window
    }

    /// Admission-pinned app-lifetime generation (PID-reuse fence).
    #[must_use]
    pub const fn app_generation(&self) -> u64 {
        self.app_generation
    }

    /// Admission-pinned source domain homing the subject.
    #[must_use]
    pub fn source(&self) -> &DomainKey {
        &self.source
    }

    /// Admission-bound target SID.
    #[must_use]
    pub const fn target_sid(&self) -> u64 {
        self.target_sid
    }

    /// Admission-bound topology revision.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Pinned request/operation identity (`op-<command_seq>`).
    #[must_use]
    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }

    /// Pinned follow intent: true follows the mover, false stays on the
    /// source (the return leg selects back to [`ManagedSendTarget::source_sid`]).
    #[must_use]
    pub const fn follow(&self) -> bool {
        self.follow
    }

    /// Stay-only admission-pinned source SID (`None` for follows).
    #[must_use]
    pub const fn source_sid(&self) -> Option<u64> {
        self.source_sid
    }

    /// Stay-only return-leg focus fallback (`None` for follows and for
    /// empty sources, which make no focus claim).
    #[must_use]
    pub fn source_focus(&self) -> Option<&str> {
        self.source_focus.as_deref()
    }
}

/// Fresh evidence for one [`prove_managed_send`] verdict. Every leg is a
/// single fresh read on the future effect-owner thread (never a poll, never
/// cached): `None` means unknown/unreadable and always refuses.
#[derive(Debug, Clone, PartialEq)]
pub struct SendFreshEvidence {
    /// Subject still homed to a currently-actuated managed domain.
    pub managed_current: Option<bool>,
    /// Subject currently reads native fullscreen (a fullscreen app owns
    /// its Space — never dragged).
    pub fullscreen: Option<bool>,
    /// Retained derived borderless protection (presentation only; the
    /// raw leg above stays the native authority). The drag authorize
    /// path folds `true` into `fullscreen`; bridged proof ignores it.
    pub borderless_protected: bool,
    /// Subject currently reads AX minimized (a minimized window has no
    /// input-reaching titlebar — never dragged).
    pub minimized: Option<bool>,
    /// Fresh lifetime generation for the subject PID.
    pub live_generation: Option<u64>,
    /// Fresh topology revision. Always required: an unknown or
    /// unreadable revision refuses (no select-backend-style skip leg for
    /// product send proof).
    pub live_revision: Option<u64>,
    /// Fresh domain homing the subject window.
    pub live_source: Option<DomainKey>,
    /// Pinned source domain still currently actuated.
    pub source_current: Option<bool>,
    /// Fresh observed focus window (`"<pid>_<wid>"`).
    pub focused_window: Option<String>,
    /// Fresh SLPS/direct-AX/NSWorkspace focus agreement on the target.
    pub focus_agrees: Option<bool>,
    /// Fresh CG ownership/geometry names the pinned target.
    pub geometry_ok: Option<bool>,
    /// Backend-selected fresh grab point where both hit-tests were taken.
    /// `None` (or non-finite) refuses: a permit can never bind a point the
    /// proof did not cover.
    pub grab_point: Option<(f64, f64)>,
    /// Fresh positional AX hit-test window at the grab point.
    pub ax_hit: Option<String>,
    /// Fresh WindowServer hit-test window at the grab point.
    pub ws_hit: Option<String>,
}

/// One fresh-proof refusal: which leg failed. Unknown/unreadable legs
/// refuse exactly like mismatches — never guessed, never retried here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendProofRefusal {
    UnknownManaged,
    NotManaged,
    UnknownFullscreen,
    Fullscreen,
    UnknownMinimized,
    Minimized,
    UnknownGeneration,
    GenerationMismatch,
    UnknownRevision,
    RevisionDrift,
    UnknownSource,
    SourceMoved,
    UnknownSourceCurrent,
    SourceHidden,
    UnknownFocus,
    FocusMismatch,
    UnknownAgreement,
    FocusDisagree,
    UnknownGeometry,
    GeometryMismatch,
    UnknownGrabPoint,
    UnknownAxHit,
    AxMismatch,
    UnknownWsHit,
    WsMismatch,
}

impl SendProofRefusal {
    /// Stable log token for the refusing leg.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::UnknownManaged => "refused-send-unknown-managed",
            Self::NotManaged => "refused-send-not-managed",
            Self::UnknownFullscreen => "refused-send-unknown-fullscreen",
            Self::Fullscreen => "refused-send-fullscreen",
            Self::UnknownMinimized => "refused-send-unknown-minimized",
            Self::Minimized => "refused-send-minimized",
            Self::UnknownGeneration => "refused-send-unknown-generation",
            Self::GenerationMismatch => "refused-send-stale-lifetime",
            Self::UnknownRevision => "refused-send-unknown-revision",
            Self::RevisionDrift => "refused-send-revision-drift",
            Self::UnknownSource => "refused-send-unknown-source",
            Self::SourceMoved => "refused-send-source-moved",
            Self::UnknownSourceCurrent => "refused-send-unknown-source-current",
            Self::SourceHidden => "refused-send-source-hidden",
            Self::UnknownFocus => "refused-send-unknown-focus",
            Self::FocusMismatch => "refused-send-focus-mismatch",
            Self::UnknownAgreement => "refused-send-unknown-agreement",
            Self::FocusDisagree => "refused-send-focus-disagree",
            Self::UnknownGeometry => "refused-send-unknown-geometry",
            Self::GeometryMismatch => "refused-send-geometry-mismatch",
            Self::UnknownGrabPoint => "refused-send-unknown-grab-point",
            Self::UnknownAxHit => "refused-send-unknown-ax-hit",
            Self::AxMismatch => "refused-send-ax-mismatch",
            Self::UnknownWsHit => "refused-send-unknown-ws-hit",
            Self::WsMismatch => "refused-send-ws-mismatch",
        }
    }
}

/// Blind-evidence root: which single unreadable read collapsed one
/// [`SendFreshEvidence`] to unknown. Diagnostic only — the proof verdict
/// stays [`SendProofRefusal::UnknownManaged`] for every root, so managed
/// proof, permits, and refusal behavior never change. Token-only (never
/// window content, never posted values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlindRoot {
    /// Proven engine reply that the subject is no longer managed
    /// (removed, excluded, or unhomed retained truth — never a guess).
    EngineFactsUnmanaged,
    /// Unproven engine read: the bounded query elapsed, the inbox closed,
    /// or the engine was down. Never a managed verdict — refuses without
    /// actuation, never an admission-pin substitute.
    EngineFactsNoReply,
    /// The joined fresh topology (display legs plus SLS rows) unreadable.
    Topology,
    /// The fresh SLS Space membership for the subject unreadable.
    Membership,
}

impl BlindRoot {
    /// Stable log token for the blind root.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::EngineFactsUnmanaged => "engine-facts-unmanaged",
            Self::EngineFactsNoReply => "engine-facts-noreply",
            Self::Topology => "topology",
            Self::Membership => "membership",
        }
    }
}

/// Pure fresh-proof verdict for one pinned target: every leg must name the
/// pinned target, or the send refuses without actuation and without replay.
/// A pure focus swap — the subject still managed and readable while focus
/// names another window — refuses at [`SendProofRefusal::FocusMismatch`].
pub fn prove_managed_send(
    target: &ManagedSendTarget,
    fresh: &SendFreshEvidence,
) -> Result<(), SendProofRefusal> {
    match fresh.managed_current {
        None => return Err(SendProofRefusal::UnknownManaged),
        Some(false) => return Err(SendProofRefusal::NotManaged),
        Some(true) => {}
    }
    match fresh.fullscreen {
        None => return Err(SendProofRefusal::UnknownFullscreen),
        Some(true) => return Err(SendProofRefusal::Fullscreen),
        Some(false) => {}
    }
    match fresh.minimized {
        None => return Err(SendProofRefusal::UnknownMinimized),
        Some(true) => return Err(SendProofRefusal::Minimized),
        Some(false) => {}
    }
    match fresh.live_generation {
        None => return Err(SendProofRefusal::UnknownGeneration),
        Some(generation) if generation != target.app_generation => {
            return Err(SendProofRefusal::GenerationMismatch);
        }
        Some(_) => {}
    }
    match fresh.live_revision {
        None => return Err(SendProofRefusal::UnknownRevision),
        Some(live) if live != target.revision => {
            return Err(SendProofRefusal::RevisionDrift);
        }
        Some(_) => {}
    }
    match fresh.live_source.as_ref() {
        None => return Err(SendProofRefusal::UnknownSource),
        Some(source) if *source != target.source => {
            return Err(SendProofRefusal::SourceMoved);
        }
        Some(_) => {}
    }
    match fresh.source_current {
        None => return Err(SendProofRefusal::UnknownSourceCurrent),
        Some(false) => return Err(SendProofRefusal::SourceHidden),
        Some(true) => {}
    }
    match fresh.focused_window.as_deref() {
        None => return Err(SendProofRefusal::UnknownFocus),
        Some(focused) if focused != target.window => {
            return Err(SendProofRefusal::FocusMismatch);
        }
        Some(_) => {}
    }
    match fresh.focus_agrees {
        None => return Err(SendProofRefusal::UnknownAgreement),
        Some(false) => return Err(SendProofRefusal::FocusDisagree),
        Some(true) => {}
    }
    match fresh.geometry_ok {
        None => return Err(SendProofRefusal::UnknownGeometry),
        Some(false) => return Err(SendProofRefusal::GeometryMismatch),
        Some(true) => {}
    }
    match fresh.grab_point {
        Some((x, y)) if x.is_finite() && y.is_finite() => {}
        _ => return Err(SendProofRefusal::UnknownGrabPoint),
    }
    match fresh.ax_hit.as_deref() {
        None => return Err(SendProofRefusal::UnknownAxHit),
        Some(hit) if hit != target.window => return Err(SendProofRefusal::AxMismatch),
        Some(_) => {}
    }
    match fresh.ws_hit.as_deref() {
        None => return Err(SendProofRefusal::UnknownWsHit),
        Some(hit) if hit != target.window => return Err(SendProofRefusal::WsMismatch),
        Some(_) => {}
    }
    Ok(())
}

/// Proven outcome carried by one effect completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendEffectOutcome {
    Applied,
    RefusedProven,
    PossiblyExecuted,
}

/// Fresh no-call observation captured when the display gate refuses a
/// managed send before any input: the exact admission-pinned subject
/// (window identity plus lifetime generation) still names exactly one
/// native Space, and that Space is the admission-pinned source Space on
/// the pinned source output's exact fresh row. It is never a native call
/// receipt, never a destination claim, and deliberately carries no
/// topology revision (the display race that triggered the refusal may
/// itself move it). `None` from a backend means unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerRefusalObservation {
    /// Exact pinned `"<pid>_<wid>"` subject identity.
    pub window: String,
    /// Fresh engine lifetime generation, equal to the pinned generation.
    pub app_generation: u64,
    /// The subject's sole fresh native Space ID.
    pub space: u64,
    /// The pinned source output that exact fresh rows attribute it to.
    pub output: OutputId,
}

impl OwnerRefusalObservation {
    /// Adapter-boundary fence: only the exact admission-pinned window,
    /// lifetime, source Space, and source output count as this refusal's
    /// proof. A previous operation's subject, a relaunched lifetime, a
    /// destination (or foreign) output, or a zero Space stays unknown.
    fn proves(&self, target: &ManagedSendTarget) -> bool {
        self.space != 0
            && self.window == target.window()
            && self.app_generation == target.app_generation()
            && crate::topology::workspace_key(self.space) == target.source().workspace.0
            && self.output == target.source().output
    }
}

/// Distinguishable pre-call display-gate refusal carried from the effect
/// boundary through completion and drain: the gate refused before any
/// native post, so there is no called member row and no follow View row
/// to stage. `Observed` carries the exact pinned-source proof and stages
/// exactly one dedicated no-call member row naming that proved home;
/// `Unknown` is the same zero-call refusal with unreadable/ambiguous
/// proof and stages nothing. Neither is a native call receipt nor a
/// destination claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreCallDisplayRefusal {
    Observed(OwnerRefusalObservation),
    Unknown,
}

impl PreCallDisplayRefusal {
    /// Adapter-boundary constructor: fence a backend observation against
    /// exactly the pinned target. A stale/foreign/unreadable observation
    /// stays the distinguishable `Unknown` refusal, never a guessed proof.
    #[must_use]
    pub(crate) fn from_observation(
        observation: Option<OwnerRefusalObservation>,
        target: &ManagedSendTarget,
    ) -> Self {
        match observation.filter(|observation| observation.proves(target)) {
            Some(observation) => Self::Observed(observation),
            None => Self::Unknown,
        }
    }
}

/// One effect-owner completion for a submitted target: fenced by the same
/// operation identity plus lifetime generation, topology revision, and
/// follow intent. A completion naming another operation, lifetime,
/// revision, or intent is stale - dropped counted, never replayed.
/// Trailing requests additionally carry their exact-append proof (the
/// engine-minted token paired with the owner-verified native rows) so the
/// main thread reports the binding back without re-reading topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendCompletion {
    pub operation_id: String,
    pub app_generation: u64,
    pub revision: u64,
    pub follow: bool,
    /// Raw native setter disposition captured by the owner at the actual
    /// write boundary (`Accepted` = actuating write reported success even
    /// when arrival is unproven; `Refused` = nothing posted before the
    /// refusal; `Threw` = a native post errored or the dispatch only
    /// partially completed). The core stages this verbatim; it is never
    /// derived from the arrival outcome.
    pub setter: FrameSetter,
    pub outcome: SendEffectOutcome,
    /// Distinguishable pre-call display-gate refusal (`Some` only when the
    /// effect refused at the display gate before any post). The tile
    /// suppresses the legacy called member and follow-view receipts for
    /// this zero-call case; `Observed` instead stages one dedicated
    /// no-call member receipt carrying its typed pinned-source home,
    /// while `Unknown` stages no feedback at all.
    pub display_refusal: Option<PreCallDisplayRefusal>,
    /// Whether the follow destination selector actually actuated during
    /// this effect (bridged: a selector post/press inside the destination
    /// select; drag: the Desktop-N chord fired). A bridged dispatch that
    /// moved the window but never reached the selector (cancel or refusal
    /// before the destination select) carries `false` with an `Accepted`
    /// member setter: the member row stands, but no follow view row may
    /// be staged from it.
    pub view_called: bool,
    pub trailing: Option<TrailingCompletionProof>,
    /// Genuine pre-write window homing read around the dispatch (`Some`
    /// only when the owner's membership read named exactly one nonzero
    /// Space; `None` is unreadable/empty/multi-Space/zero — ambiguous,
    /// never guessed). Refusal proof needs this unchanged and readable.
    pub pre_member: Option<u64>,
    /// Drain-verified arrival Space (`Some` only when the owner proved
    /// exact arrival there; `None` otherwise - never guessed).
    pub post_member: Option<u64>,
    /// Genuine pre-write view-current read around the dispatch (`None`
    /// when unreadable). Follow views carry these; stays ignore the view
    /// legs.
    pub pre_view: Option<u64>,
    /// Genuine post-actuation view-current read (`None` when unreadable).
    pub post_view: Option<u64>,
}

/// Exact-append proof carried by one trailing completion: the owner's
/// verified bound target plus the runtime-created SID when an append ran
/// (`None` on reuse). The main thread adopts `created` into lifecycle
/// ownership on every proof-bearing completion (token or not: the Space
/// persists either way) and stages `creation` as the raw native creation
/// attempt under the desire's identity so the core binds the appended
/// native. Reuse carries neither; tokenless appends carry creation — their
/// transfers settle on the target alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrailingCompletionProof {
    pub target_sid: u64,
    pub revision: u64,
    pub created: Option<u64>,
    /// Raw native creation receipt for the desire-gated append: the exact
    /// desire identity, the genuine native orders around the owner's single
    /// append, the verified created SID, and the original dispatch stamp.
    /// `None` on reuse or when the claim carried no creation desire (the
    /// engine issued none). Never guessed, never a before-echo: `order_after`
    /// is the owner's verified post-append row.
    pub creation: Option<crate::workspace_select::CreationReport>,
}

/// Owner-side trailing preparation pins: the main-thread-published
/// plain-data display legs (never an AppKit read on the owner) plus the
/// capability flag, plus whether an explicit backing desire requires
/// exactly one append. The owner ensures the send target natively
/// (reuse proven-empty last, else exactly one append — or exactly one
/// append unconditionally under an explicit desire) and fences the
/// post-preparation revision per edge - an own-append revision move is
/// carried explicitly, never bypassed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrailingPrepPins {
    pub display_index: usize,
    pub pinned_cgid: u32,
    pub pinned_uuid: String,
    pub trailing_enabled: bool,
    /// Explicit backing desire from the current correlated reply: the
    /// core already resolved occupancy and requests backing for a
    /// different unbound logical target, so the owner must append
    /// exactly once even when the last proves empty (reusing the
    /// emptied native would retarget the wrong logical). `false`
    /// keeps the usual reuse-or-append behavior.
    pub require_append: bool,
}

/// Owner-verified trailing target: the exact native SID plus the proof
/// rows around the preparation (identical `before`/`after` on reuse),
/// the post-preparation revision, and the runtime-created SID when an
/// append ran (`None` on reuse).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrailingPrepProof {
    pub target_sid: u64,
    pub created: Option<u64>,
    pub revision: u64,
    pub display_id: String,
    pub before: Vec<u64>,
    pub after: Vec<u64>,
}

/// One trailing send request for the effect owner: the engine-admitted
/// original pins (subject, lifetime generation, source domain, operation
/// identity - never re-sampled) plus the optional creation desire the reply
/// published for the unbound trailing target (operation, logical workspace,
/// output - `None` when the target was already bound and no creation was
/// desired) plus the preparation pins. The owner prepares the exact native
/// target, binds it to these pins (original subject/lifetime/source/
/// operation fences intact), executes the forward drag, and reports the
/// proof back on its completion. No second dispatch, no guessed token, no
/// duplicate native effect: the single owner drag is the only actuation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrailingSendRequest {
    pub pid: u32,
    pub wid: u32,
    pub window: String,
    pub app_generation: u64,
    pub source: tiler_core::session::DomainKey,
    pub operation_id: String,
    pub pins: TrailingPrepPins,
    /// Reply-published creation desire for the unbound trailing target
    /// (`None` when the engine desired no creation). The owner stages the
    /// append receipt under this identity so the core binds the appended
    /// native; a missing desire stages no creation row (never invented).
    pub creation_operation: Option<String>,
    pub creation_logical: Option<String>,
    pub creation_output: Option<String>,
}

impl TrailingSendRequest {
    /// Build one owner request from an engine-admitted send claim plus
    /// the main-thread-published display legs. Accepts send-follow
    /// shapes with a public index 0..=9: index 0 rides its usual
    /// trailing reuse-or-append path with an optional desire, while a
    /// numbered index 1..=9 enters only under an explicit matched
    /// creation desire from the current correlated reply (all three
    /// desire legs present and naming the claim's retained target) -
    /// no desire means no creation, a mismatched desire refuses. The
    /// creator backs unbound targets only: a bound target stays on the
    /// pinned lane even under a desire. Refuses stays, malformed
    /// indexes, unpinned subjects/lifetimes/sources/operations, and
    /// unpinned displays - the owner never guesses any of them.
    pub fn from_claim(
        claim: &ClaimedSelect,
        display_index: usize,
        pinned_cgid: u32,
        pinned_uuid: &str,
        trailing_enabled: bool,
    ) -> Result<Self, String> {
        let index = match &claim.action {
            crate::runtime_types::InputSemanticAction::WorkspaceSend {
                index,
                follow: true,
            } if *index <= 9 => *index,
            _ => {
                return Err(
                    "send target unpinned: trailing request needs send follow; refusing".to_owned(),
                );
            }
        };
        // The creator backs unbound targets only: a bound target keeps
        // the pinned numbered lane even when the reply also published a
        // desire for its logical.
        if claim.expected_sid.is_some() {
            return Err(
                "send target unpinned: trailing request needs unbound target; refusing".to_owned(),
            );
        }
        if index != 0 {
            // Numbered follows never create without an explicit desire:
            // all three desire legs must ride the claim, and they must
            // name the claim's retained target (logical/output match).
            // A missing or mismatched desire refuses before any submit.
            let (Some(op), Some(logical), Some(output)) = (
                claim.select_creation_operation.as_deref(),
                claim.select_creation_logical.as_deref(),
                claim.select_creation_output.as_deref(),
            ) else {
                return Err(
                    "send target unpinned: numbered send needs a creation desire; refusing"
                        .to_owned(),
                );
            };
            let _ = op;
            if claim.select_target_workspace.as_deref() != Some(logical)
                || claim.select_target_output.as_deref() != Some(output)
            {
                return Err(
                    "send target unpinned: creation desire mismatches retained target; refusing"
                        .to_owned(),
                );
            }
        }
        let subject = claim.send_subject.as_deref().ok_or_else(|| {
            "send target unpinned: claim carries no subject window; refusing".to_owned()
        })?;
        let (pid, wid) = parse_window_id(subject).ok_or_else(|| {
            format!("send target unpinned: subject {subject:?} unparsable; refusing")
        })?;
        let app_generation = claim.send_generation.ok_or_else(|| {
            "send target unpinned: claim carries no app generation; refusing".to_owned()
        })?;
        let source = claim.send_source.clone().ok_or_else(|| {
            "send target unpinned: claim carries no source domain; refusing".to_owned()
        })?;
        let operation_id = claim.operation_id.as_deref().ok_or_else(|| {
            "send target unpinned: claim carries no operation identity; refusing".to_owned()
        })?;
        if pinned_cgid == 0 || pinned_uuid.is_empty() {
            return Err("send target unpinned: display legs unpublished; refusing".to_owned());
        }
        Ok(Self {
            pid,
            wid,
            window: subject.to_owned(),
            app_generation,
            source,
            operation_id: operation_id.to_owned(),
            pins: TrailingPrepPins {
                display_index,
                pinned_cgid,
                pinned_uuid: pinned_uuid.to_owned(),
                trailing_enabled,
                // An explicit backing desire requires exactly one append
                // (the core already resolved occupancy for a different
                // unbound logical); without a desire the owner keeps the
                // usual reuse-or-append behavior.
                require_append: claim.select_creation_operation.is_some(),
            },
            creation_operation: claim.select_creation_operation.clone(),
            creation_logical: claim.select_creation_logical.clone(),
            creation_output: claim.select_creation_output.clone(),
        })
    }
}

/// One serialized lane request: an admission-pinned native target (the
/// existing numbered path) or a trailing request the owner prepares
/// itself (target unknown until the owner ensures it natively).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendRequest {
    Pinned(ManagedSendTarget),
    Trailing(TrailingSendRequest),
}

impl SendRequest {
    /// Whether one completion settles this request: pinned requests fence
    /// operation, lifetime, revision, and intent; trailing requests fence
    /// operation and lifetime (the revision is owner-prepared, so the
    /// completion carries it back rather than matching it).
    fn settled_by(&self, completion: &SendCompletion) -> bool {
        match self {
            Self::Pinned(target) => {
                completion.operation_id == target.operation_id()
                    && completion.app_generation == target.app_generation()
                    && completion.revision == target.revision()
                    && completion.follow == target.follow()
            }
            Self::Trailing(request) => {
                completion.operation_id == request.operation_id
                    && completion.app_generation == request.app_generation
            }
        }
    }
}

#[derive(Debug, Default)]
struct Lane {
    pending: Option<SendRequest>,
    inflight: Option<SendRequest>,
    completion: Option<SendCompletion>,
    stale_dropped: u64,
}

/// Serialized single-flight send-effect lane. The engine submits
/// nonblocking, exactly one dedicated effect owner takes/proves/actuates/
/// finishes off the engine/AppKit/per-app observation owners, and the main
/// thread polls completion nonblocking. Busy while a request is pending,
/// inflight, or completed-but-unpolled: concurrent submits refuse instead
/// of overlapping, and a sent press is never replayed. Cancellation is a
/// request-to-stop, never a lane reopen: while an effect is inflight the
/// lane stays busy until the terminal completion or a shutdown release
/// after the owner thread has exited — a cancelled inflight never admits
/// a new physical effect concurrently.
#[derive(Debug, Default)]
pub struct SendEffectHandoff {
    inner: Mutex<Lane>,
    /// Owner-visible stop request for an inflight request, shared as one
    /// atomic with the native select tail. The mutex transitions in
    /// [`SendEffectHandoff::cancel`] (set only while inflight stands),
    /// [`SendEffectHandoff::finish`], and [`SendEffectHandoff::release`]
    /// (clear) keep this the single source; owner reads and fallback
    /// cancellations observe the same atomic, never a mirrored copy.
    cancel: Arc<AtomicBool>,
    /// Main-thread wake hint: set once when the owner stages a terminal
    /// completion, consumed once by the main loop (`take_settled`) to run
    /// the cadence body early instead of waiting for the next 250 ms tick.
    /// Coalesced (bursts merge into one wake); cleared whenever a poll
    /// takes the staged completion, so a promptly reconciled settle never
    /// causes a spurious extra cadence run. Never a timer, never a new
    /// thread: one atomic checked on the host-woken main loop.
    settled: std::sync::Arc<AtomicBool>,
    /// Shareable host event-driven main wake: signalled on every terminal
    /// stage (flag-set then signal) so the parked main thread returns
    /// immediately. Set by the controller before first submit; detached
    /// until then (sticky `settled` stays the truth).
    wake: Mutex<crate::ffi::MainWakeSignal>,
    /// Local pending native creation receipts: one per attempted trailing
    /// desire whose post-order is not yet readable. Same seam as the select
    /// lane ([`crate::workspace_select::SelectionState`]): the owner
    /// retains the genuine pre-order with the original stamp, and the main
    /// thread completes each receipt against the first successfully observed
    /// full post-order. Never a fabricated before-echo or empty after-order.
    /// Keyed by creation operation id for dedup/redelivery.
    pending_creations: Mutex<Vec<crate::workspace_select::PendingCreation>>,
    /// Single-take send-lane timing report (same overwrite semantics as the
    /// select lane's slot).
    native_report: Mutex<Option<crate::stage_timing::LaneNativeReport>>,
}

impl SendEffectHandoff {
    /// Empty idle lane.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Install the shareable host event-driven main wake (controller calls
    /// this before first submit; safe any time — mutex-protected,
    /// uncontended). Detached until then (the sticky `settled` stays the
    /// truth, so nothing is lost).
    pub(crate) fn set_wake(&self, wake: crate::ffi::MainWakeSignal) {
        *self
            .wake
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = wake;
    }

    /// Poke the installed main wake without staging work (owner-thread
    /// exit path: the shutdown wait parks on the wake, and the exit
    /// itself is the event — no completion stages here).
    pub(crate) fn signal_wake(&self) {
        self.wake
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .signal();
    }

    /// Nonblocking engine-side submission. Refuses busy while a request is
    /// pending, inflight, or completed-but-unpolled.
    pub fn submit(&self, target: ManagedSendTarget) -> Result<(), &'static str> {
        self.submit_request(SendRequest::Pinned(target))
    }

    /// Nonblocking trailing submission: the owner prepares the exact native
    /// target itself (reuse-or-append) before binding and actuating.
    /// Same single-flight refusal as [`SendEffectHandoff::submit`].
    pub fn submit_trailing(&self, request: TrailingSendRequest) -> Result<(), &'static str> {
        self.submit_request(SendRequest::Trailing(request))
    }

    fn submit_request(&self, request: SendRequest) -> Result<(), &'static str> {
        let mut lane = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if lane.pending.is_some() || lane.inflight.is_some() || lane.completion.is_some() {
            return Err("send-effect-busy");
        }
        lane.pending = Some(request);
        Ok(())
    }

    /// Whether a request is pending, inflight, or completed-but-unpolled.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        let lane = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        lane.pending.is_some() || lane.inflight.is_some() || lane.completion.is_some()
    }

    /// Dedicated-owner take: move one pending request to inflight
    /// (`None` when idle — the owner waits without blocking submitters).
    pub fn take_for_owner(&self) -> Option<SendRequest> {
        let mut lane = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let taken = lane.pending.take()?;
        lane.inflight = Some(taken.clone());
        Some(taken)
    }

    /// Dedicated-owner finish: stage the completion for the main thread.
    /// Returns false (counted, no replay) when nothing is inflight or the
    /// completion settles another request (see
    /// [`SendRequest::settled_by`]). A
    /// terminal finish also resolves a pending stop request: it is the
    /// completion — not the cancel — that frees the active lane.
    pub fn finish(&self, completion: SendCompletion) -> bool {
        let wake = {
            let mut lane = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let Some(inflight) = lane.inflight.as_ref() else {
                lane.stale_dropped += 1;
                return false;
            };
            if !inflight.settled_by(&completion) {
                lane.stale_dropped += 1;
                return false;
            }
            lane.inflight = None;
            lane.completion = Some(completion);
            self.cancel.store(false, Ordering::SeqCst);
            self.settled.store(true, Ordering::SeqCst);
            self.wake
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone()
        };
        // Staged then signalled (race-closed with the main park: the main
        // thread re-takes the settle flag after every park return, so a
        // parked main returns immediately instead of waiting out the
        // backstop). Stale finishes (nothing staged) signal nothing.
        wake.signal();
        true
    }

    /// Consume the settle wake hint once: true when the owner staged a
    /// terminal completion since the last take (or the last poll that took
    /// one). Coalesced across bursts; never blocks.
    #[must_use]
    pub fn take_settled(&self) -> bool {
        self.settled.swap(false, Ordering::SeqCst)
    }

    /// Nonblocking main-thread poll: take the completion only when it
    /// names the expected target's operation, lifetime, revision, and
    /// intent. A stale completion drops counted and reports `None` - never
    /// replayed, never applied to the wrong target.
    pub fn poll_completion_for(&self, target: &ManagedSendTarget) -> Option<SendCompletion> {
        let mut lane = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let completion = lane.completion.take()?;
        // The staged completion is now owned by the caller: clear the
        // settle wake so a promptly reconciled settle wakes nothing extra.
        // (A newer completion cannot exist yet: single-flight admits no new
        // owner work until the main thread submits again.)
        self.settled.store(false, Ordering::SeqCst);
        if completion.operation_id != target.operation_id()
            || completion.app_generation != target.app_generation()
            || completion.revision != target.revision()
            || completion.follow != target.follow()
        {
            lane.stale_dropped += 1;
            return None;
        }
        Some(completion)
    }

    /// Nonblocking main-thread poll for one trailing request: take the
    /// completion only when it settles this exact request (operation plus
    /// lifetime — the revision is owner-prepared and rides back in the
    /// completion proof) AND carries the bound proof. A stale completion
    /// drops counted and reports `None` - never replayed, never applied
    /// to the wrong request. Proof-less completions (preparation never
    /// bound a target) stay staged for
    /// [`SendEffectHandoff::poll_trailing_refusal_for`].
    pub fn poll_trailing_completion_for(
        &self,
        request: &TrailingSendRequest,
    ) -> Option<SendCompletion> {
        self.poll_trailing_where(request, |completion| completion.trailing.is_some())
    }

    /// Nonblocking main-thread poll for one trailing request's proof-less
    /// completion (preparation refused or was cancelled before binding —
    /// feedback-only settlement, no target to rebuild). Same identity and
    /// settlement fencing as the proof path; proof-bearing completions
    /// stay staged for that path. Stale completions drop counted, never
    /// replayed.
    pub fn poll_trailing_refusal_for(
        &self,
        request: &TrailingSendRequest,
    ) -> Option<SendCompletion> {
        self.poll_trailing_where(request, |completion| completion.trailing.is_none())
    }

    fn poll_trailing_where(
        &self,
        request: &TrailingSendRequest,
        want: impl FnOnce(&SendCompletion) -> bool,
    ) -> Option<SendCompletion> {
        // Same shape as the pinned path: the staged completion (already
        // fenced against the inflight request by `finish`) is verified
        // against the caller-passed request. Stale completions drop
        // counted; a completion for the right request but the sibling
        // path restores unstaged for that poll — never counted, never
        // dropped.
        let mut lane = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let completion = lane.completion.take()?;
        // Owned by the caller now (restored below for the sibling path or
        // returned): clear the settle wake; the polling body handles the
        // sibling path in the same tick, so nothing extra wakes.
        self.settled.store(false, Ordering::SeqCst);
        if completion.operation_id != request.operation_id
            || completion.app_generation != request.app_generation
        {
            lane.stale_dropped += 1;
            return None;
        }
        if !want(&completion) {
            lane.completion = Some(completion);
            return None;
        }
        Some(completion)
    }

    /// Explicit cancellation (request-to-stop): drop any pending or
    /// completed-but-unpolled request and flag a stop for an inflight one.
    /// An inflight effect is NOT cleared and the lane stays busy — only
    /// its terminal [`SendEffectHandoff::finish`] or a shutdown
    /// [`SendEffectHandoff::release`] after the owner thread has exited
    /// frees the active lane, so a cancelled inflight never admits a new
    /// physical effect concurrently. Returns whether anything was
    /// outstanding.
    pub fn cancel(&self) -> bool {
        let mut lane = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let had = lane.pending.is_some() || lane.inflight.is_some() || lane.completion.is_some();
        lane.pending = None;
        lane.completion = None;
        // A dropped staged completion will never be polled: clear its
        // wake. A flagged inflight still lands its terminal completion
        // through `finish`, which re-sets the wake then.
        self.settled.store(false, Ordering::SeqCst);
        if lane.inflight.is_some() {
            self.cancel.store(true, Ordering::SeqCst);
        }
        had
    }

    /// Owner-visible stop request: true once [`SendEffectHandoff::cancel`]
    /// ran while an effect was inflight and until its terminal finish or
    /// a shutdown release. The dedicated owner polls this nonblocking
    /// between proof/actuation edges and stops early without posting
    /// further edges.
    #[must_use]
    pub fn cancel_requested(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// The exact stop flag the owner observes, cloned for the native select
    /// tail: the macOS 27 zero-post Mission Control fallback takes this same
    /// atomic so a cancel that lands while the lane is still busy stops the
    /// fallback instead of outliving it under a fresh budget. One atomic,
    /// never a mirrored copy.
    #[must_use]
    pub(crate) fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    /// Shutdown release: drop any pending, inflight, or completed request
    /// and clear a stop request. Call only after the dedicated owner
    /// thread has exited (joined) — never while the owner may still
    /// actuate, or the single-lane physical-effect invariant breaks.
    /// Returns whether anything was outstanding.
    pub fn release(&self) -> bool {
        let mut lane = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let had = lane.pending.is_some() || lane.inflight.is_some() || lane.completion.is_some();
        lane.pending = None;
        lane.inflight = None;
        lane.completion = None;
        self.cancel.store(false, Ordering::SeqCst);
        self.settled.store(false, Ordering::SeqCst);
        had
    }

    /// Counted stale completions dropped without replay.
    #[must_use]
    pub fn stale_dropped(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .stale_dropped
    }

    /// Retain one local pending trailing creation receipt after an
    /// ambiguous preparation (the append may have run but the post-order is
    /// not yet a readable exact append). Keeps the exact desire identity,
    /// the genuine pre-order, the actual dispatch setter, and the original
    /// attempt stamp. Idempotent per creation operation id: redelivery
    /// preserves the original stamp and never duplicates. Called on the
    /// effect owner thread; consumed on the main thread via
    /// [`crate::workspace_send::LiveSendController::observe_trailing_creation_receipts`].
    pub(crate) fn retain_pending_creation(
        &self,
        pending: crate::workspace_select::PendingCreation,
    ) {
        let mut stored = self
            .pending_creations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if !stored
            .iter()
            .any(|existing| existing.operation_id == pending.operation_id)
        {
            stored.push(pending);
        }
    }

    /// Take all retained pending trailing creation receipts (main thread
    /// only, once per observation tick). The caller observes each against
    /// the fresh row and re-retains the still-unreadable ones.
    pub(crate) fn take_pending_creations(&self) -> Vec<crate::workspace_select::PendingCreation> {
        std::mem::take(
            &mut self
                .pending_creations
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        )
    }

    /// Whether any retained trailing creation receipt still waits for a
    /// fresh-row observe (main-loop conditional-recovery reason, same
    /// seam as the select lane).
    pub(crate) fn has_pending_creations(&self) -> bool {
        !self
            .pending_creations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty()
    }

    /// Pending trailing creation receipt count (test plumbing only).
    #[cfg(test)]
    pub(crate) fn pending_creation_count(&self) -> usize {
        self.pending_creations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// Store one lane timing report (overwrites any unpolled one: a
    /// stale-dropped completion's report is replaced by the next job).
    pub(crate) fn store_native_report(&self, report: crate::stage_timing::LaneNativeReport) {
        *self
            .native_report
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(report);
    }

    /// Take the staged lane timing report (`None` when the owner has not
    /// stored one since the last take).
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn take_native_report(&self) -> Option<crate::stage_timing::LaneNativeReport> {
        self.native_report
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiler_core::directional::{OutputId, WorkspaceId};

    fn domain(output: &str, workspace: &str) -> DomainKey {
        DomainKey {
            output: OutputId(output.to_owned()),
            workspace: WorkspaceId(workspace.to_owned()),
        }
    }

    fn source_domain() -> DomainKey {
        domain("macos-display-1", "space-20")
    }

    fn other_domain() -> DomainKey {
        domain("macos-display-1", "space-7")
    }

    fn target() -> ManagedSendTarget {
        ManagedSendTarget::bind(4242, 7, 1, source_domain(), 3, 9, "op-3")
            .expect("fixture target binds")
    }

    fn fresh_ok() -> SendFreshEvidence {
        SendFreshEvidence {
            managed_current: Some(true),
            fullscreen: Some(false),
            borderless_protected: false,
            minimized: Some(false),
            live_generation: Some(1),
            live_revision: Some(9),
            live_source: Some(source_domain()),
            source_current: Some(true),
            focused_window: Some("4242_7".to_owned()),
            focus_agrees: Some(true),
            geometry_ok: Some(true),
            grab_point: Some((100.0, 200.0)),
            ax_hit: Some("4242_7".to_owned()),
            ws_hit: Some("4242_7".to_owned()),
        }
    }

    #[test]
    fn bind_pins_identity_and_rejects_guesses() {
        let pinned = target();
        assert_eq!(pinned.pid(), 4242);
        assert_eq!(pinned.wid(), 7);
        assert_eq!(pinned.window(), "4242_7");
        assert_eq!(pinned.app_generation(), 1);
        assert_eq!(pinned.source(), &source_domain());
        assert_eq!(pinned.target_sid(), 3);
        assert_eq!(pinned.revision(), 9);
        assert_eq!(pinned.operation_id(), "op-3");
        for (pid, wid, sid, op) in [
            (0, 7, 3, "op-3"),
            (4242, 0, 3, "op-3"),
            (4242, 7, 0, "op-3"),
            (4242, 7, 3, ""),
        ] {
            assert!(
                ManagedSendTarget::bind(pid, wid, 1, source_domain(), sid, 9, op).is_err(),
                "pid={pid} wid={wid} sid={sid} op={op:?} refuses"
            );
        }
    }

    #[test]
    fn from_claim_requires_every_admission_pin() {
        use crate::runtime_types::InputSemanticAction;
        let action = InputSemanticAction::WorkspaceSend {
            index: 2,
            follow: true,
        };
        let mut claim = ClaimedSelect::tap(action.clone());
        claim.send_subject = Some("4242_7".to_owned());
        claim.send_generation = Some(1);
        claim.send_source = Some(source_domain());
        claim.expected_sid = Some(3);
        claim.topology_revision = Some(9);
        claim.operation_id = Some("op-3".to_owned());
        let pinned = ManagedSendTarget::from_claim(&claim).expect("pinned claim converts");
        assert_eq!(pinned, target());
        // Each missing pin refuses: a generation sampled later at
        // dispatch (or any other admission gap) never becomes a target.
        for drop_pin in [
            "subject",
            "generation",
            "source",
            "target",
            "revision",
            "operation",
        ] {
            let mut claim = claim.clone();
            match drop_pin {
                "subject" => claim.send_subject = None,
                "generation" => claim.send_generation = None,
                "source" => claim.send_source = None,
                "target" => claim.expected_sid = None,
                "revision" => claim.topology_revision = None,
                _ => claim.operation_id = None,
            }
            assert!(
                ManagedSendTarget::from_claim(&claim).is_err(),
                "{drop_pin} refuses"
            );
        }
        // A subject that no longer parses to its PID/WID refuses.
        let mut claim = claim.clone();
        claim.send_subject = Some("not-a-window".to_owned());
        assert!(ManagedSendTarget::from_claim(&claim).is_err());
    }

    #[test]
    fn proof_accepts_fully_named_target() {
        assert!(prove_managed_send(&target(), &fresh_ok()).is_ok());
    }

    #[test]
    fn proof_refuses_unknown_revision_alongside_drift() {
        // Product send proof requires the fresh revision: unknown refuses
        // (no select-backend-style skip leg), mismatch refuses, exact
        // succeeds.
        let pinned = target();
        let mut fresh = fresh_ok();
        fresh.live_revision = None;
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::UnknownRevision)
        );
        let mut fresh = fresh_ok();
        fresh.live_revision = Some(10);
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::RevisionDrift)
        );
        assert_eq!(
            SendProofRefusal::UnknownRevision.token(),
            "refused-send-unknown-revision"
        );
    }

    #[test]
    fn proof_refuses_scope_and_fullscreen_before_focus() {
        let pinned = target();
        for (mutate, want) in [
            (
                (|fresh: &mut SendFreshEvidence| fresh.managed_current = Some(false))
                    as fn(&mut SendFreshEvidence),
                SendProofRefusal::NotManaged,
            ),
            (
                (|fresh: &mut SendFreshEvidence| fresh.managed_current = None)
                    as fn(&mut SendFreshEvidence),
                SendProofRefusal::UnknownManaged,
            ),
            (
                (|fresh: &mut SendFreshEvidence| fresh.fullscreen = Some(true))
                    as fn(&mut SendFreshEvidence),
                SendProofRefusal::Fullscreen,
            ),
            (
                (|fresh: &mut SendFreshEvidence| fresh.fullscreen = None)
                    as fn(&mut SendFreshEvidence),
                SendProofRefusal::UnknownFullscreen,
            ),
            (
                (|fresh: &mut SendFreshEvidence| fresh.minimized = Some(true))
                    as fn(&mut SendFreshEvidence),
                SendProofRefusal::Minimized,
            ),
            (
                (|fresh: &mut SendFreshEvidence| fresh.minimized = None)
                    as fn(&mut SendFreshEvidence),
                SendProofRefusal::UnknownMinimized,
            ),
        ] {
            let mut fresh = fresh_ok();
            mutate(&mut fresh);
            assert_eq!(prove_managed_send(&pinned, &fresh), Err(want), "{want:?}");
        }
    }

    #[test]
    fn proof_refuses_pid_reuse_and_revision_drift() {
        let pinned = target();
        // Relaunched lifetime under the same PID: the pinned generation
        // no longer matches — never grab the new window.
        let mut fresh = fresh_ok();
        fresh.live_generation = Some(2);
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::GenerationMismatch)
        );
        let mut fresh = fresh_ok();
        fresh.live_generation = None;
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::UnknownGeneration)
        );
        // Display/Space change mid-plan supersedes.
        let mut fresh = fresh_ok();
        fresh.live_revision = Some(10);
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::RevisionDrift)
        );
    }

    #[test]
    fn proof_refuses_moved_or_hidden_source() {
        let pinned = target();
        let mut fresh = fresh_ok();
        fresh.live_source = Some(other_domain());
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::SourceMoved)
        );
        let mut fresh = fresh_ok();
        fresh.live_source = None;
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::UnknownSource)
        );
        let mut fresh = fresh_ok();
        fresh.source_current = Some(false);
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::SourceHidden)
        );
        let mut fresh = fresh_ok();
        fresh.source_current = None;
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::UnknownSourceCurrent)
        );
    }

    #[test]
    fn proof_refuses_pure_focus_swap_while_subject_stays_managed() {
        // The key managed-scope verdict: the subject is still managed,
        // readable, same lifetime and domain — but focus names another
        // window. Never substitute the subsequently focused window.
        let pinned = target();
        let mut fresh = fresh_ok();
        fresh.focused_window = Some("4242_9".to_owned());
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::FocusMismatch)
        );
        let mut fresh = fresh_ok();
        fresh.focused_window = None;
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::UnknownFocus)
        );
        let mut fresh = fresh_ok();
        fresh.focus_agrees = Some(false);
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::FocusDisagree)
        );
        let mut fresh = fresh_ok();
        fresh.focus_agrees = None;
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::UnknownAgreement)
        );
    }

    #[test]
    fn proof_refuses_geometry_and_point_hit_gaps() {
        let pinned = target();
        for (mutate, want) in [
            (
                (|fresh: &mut SendFreshEvidence| fresh.geometry_ok = Some(false))
                    as fn(&mut SendFreshEvidence),
                SendProofRefusal::GeometryMismatch,
            ),
            (
                (|fresh: &mut SendFreshEvidence| fresh.geometry_ok = None)
                    as fn(&mut SendFreshEvidence),
                SendProofRefusal::UnknownGeometry,
            ),
            (
                (|fresh: &mut SendFreshEvidence| {
                    fresh.ax_hit = Some("4242_9".to_owned());
                }) as fn(&mut SendFreshEvidence),
                SendProofRefusal::AxMismatch,
            ),
            (
                (|fresh: &mut SendFreshEvidence| fresh.ax_hit = None) as fn(&mut SendFreshEvidence),
                SendProofRefusal::UnknownAxHit,
            ),
            (
                (|fresh: &mut SendFreshEvidence| {
                    fresh.ws_hit = Some("4242_9".to_owned());
                }) as fn(&mut SendFreshEvidence),
                SendProofRefusal::WsMismatch,
            ),
            (
                (|fresh: &mut SendFreshEvidence| fresh.ws_hit = None) as fn(&mut SendFreshEvidence),
                SendProofRefusal::UnknownWsHit,
            ),
            (
                (|fresh: &mut SendFreshEvidence| fresh.grab_point = None)
                    as fn(&mut SendFreshEvidence),
                SendProofRefusal::UnknownGrabPoint,
            ),
            (
                (|fresh: &mut SendFreshEvidence| {
                    fresh.grab_point = Some((f64::NAN, 200.0));
                }) as fn(&mut SendFreshEvidence),
                SendProofRefusal::UnknownGrabPoint,
            ),
        ] {
            let mut fresh = fresh_ok();
            mutate(&mut fresh);
            assert_eq!(prove_managed_send(&pinned, &fresh), Err(want), "{want:?}");
        }
        // Both point hits must name the pinned target at the grab point:
        // one agreeing leg never excuses the other.
        let mut fresh = fresh_ok();
        fresh.ax_hit = Some("4242_7".to_owned());
        fresh.ws_hit = Some("4242_9".to_owned());
        assert_eq!(
            prove_managed_send(&pinned, &fresh),
            Err(SendProofRefusal::WsMismatch)
        );
    }

    fn completion_for(
        pinned: &ManagedSendTarget,
        setter: FrameSetter,
        outcome: SendEffectOutcome,
    ) -> SendCompletion {
        SendCompletion {
            operation_id: pinned.operation_id().to_owned(),
            app_generation: pinned.app_generation(),
            revision: pinned.revision(),
            follow: pinned.follow(),
            setter,
            outcome,
            display_refusal: None,
            view_called: false,
            trailing: None,
            pre_member: None,
            post_member: None,
            pre_view: None,
            post_view: None,
        }
    }

    #[test]
    fn handoff_settle_wake_sets_once_and_clears_on_poll() {
        // The host-woken main loop runs the cadence body early on a staged
        // terminal completion instead of waiting for the next 250 ms tick
        // (the installed wake poke returns the park on the event).
        let lane = SendEffectHandoff::new();
        assert!(!lane.take_settled(), "idle lane wakes nothing");
        let pinned = target();
        lane.submit(pinned.clone()).expect("submits");
        lane.take_for_owner().expect("takes");
        assert!(
            !lane.take_settled(),
            "inflight without completion wakes nothing"
        );
        assert!(
            lane.finish(completion_for(
                &pinned,
                FrameSetter::Accepted,
                SendEffectOutcome::Applied
            )),
            "matching finish stages"
        );
        assert!(lane.take_settled(), "staged completion wakes the pump once");
        assert!(
            !lane.take_settled(),
            "wake consumed at most once per staging"
        );
        // A refused terminal still wakes: ambiguous outcomes reconcile on
        // the event, never on the 1 s backstop. Repopulate without
        // consuming so the poll take below proves the clear.
        lane.poll_completion_for(&pinned)
            .expect("main polls the first completion");
        lane.submit(pinned.clone()).expect("submits again");
        lane.take_for_owner().expect("takes again");
        assert!(
            lane.finish(completion_for(
                &pinned,
                FrameSetter::Refused,
                SendEffectOutcome::RefusedProven
            )),
            "refused finish stages"
        );
        let done = lane
            .poll_completion_for(&pinned)
            .expect("main polls the completion");
        assert_eq!(done.outcome, SendEffectOutcome::RefusedProven);
        assert!(
            !lane.take_settled(),
            "poll take clears the wake: no spurious extra cadence run"
        );
        // A stale finish (nothing inflight) stages nothing and wakes
        // nothing; a cancel that drops a staged completion clears its wake.
        assert!(
            !lane.finish(completion_for(
                &pinned,
                FrameSetter::Accepted,
                SendEffectOutcome::Applied
            )),
            "no inflight refuses"
        );
        assert!(!lane.take_settled(), "stale finish wakes nothing");
        lane.submit(pinned.clone()).expect("submits");
        lane.take_for_owner().expect("takes");
        assert!(lane.finish(completion_for(
            &pinned,
            FrameSetter::Accepted,
            SendEffectOutcome::Applied
        )));
        assert!(lane.cancel(), "completed cancels");
        assert!(!lane.take_settled(), "cancelled completion wakes nothing");
    }

    #[test]
    fn finish_pokes_installed_main_wake_once_on_stage() {
        // Production terminal publisher through the real handoff: with the
        // main wake installed, a staging `finish` bumps the shared
        // generation exactly once (flag-set then signal). A stale finish
        // stages nothing and bumps nothing — the sticky `settled` flag
        // stays the truth either way. Deterministic: state only, no timing.
        let lane = SendEffectHandoff::new();
        let signal = crate::ffi::MainWakeSignal::detached();
        lane.set_wake(signal.clone());
        let pinned = target();
        lane.submit(pinned.clone()).expect("submits");
        lane.take_for_owner().expect("takes");
        let before = signal.generation();
        assert!(
            lane.finish(completion_for(
                &pinned,
                FrameSetter::Accepted,
                SendEffectOutcome::Applied
            )),
            "matching finish stages"
        );
        assert_eq!(
            signal.generation(),
            before + 1,
            "staging finish pokes the installed wake exactly once"
        );
        assert!(lane.take_settled(), "sticky flag stages regardless");
        assert!(
            !lane.finish(completion_for(
                &pinned,
                FrameSetter::Accepted,
                SendEffectOutcome::Applied
            )),
            "no inflight refuses"
        );
        assert_eq!(
            signal.generation(),
            before + 1,
            "stale finish pokes nothing"
        );
    }

    #[test]
    fn report_stored_before_finish_is_visible_with_completion() {
        // Seam lock for the managed-send owner threads (pinned and trailing
        // arms): the lane report stores BEFORE `finish` stages the
        // completion, because the main thread polls the completion first - a
        // completion staged before its report would let a prompt poll
        // observe the settle with no report stored yet (the lane split would
        // drop silently for that action). The owner thread below follows the
        // production order; the main thread polls in a tight loop and
        // requires the report on every observed completion.
        use std::sync::Arc;
        let lane = Arc::new(SendEffectHandoff::new());
        for _ in 0..8 {
            let pinned = target();
            lane.submit(pinned.clone()).expect("submits");
            lane.take_for_owner().expect("owner takes");
            let owner = Arc::clone(&lane);
            let owner_pinned = pinned.clone();
            let done = std::thread::spawn(move || {
                owner.store_native_report(crate::stage_timing::LaneNativeReport {
                    summary: crate::stage_timing::take_native_agg(),
                    exec_us: 7,
                    kind: "send-drag",
                });
                assert!(
                    owner.finish(completion_for(
                        &owner_pinned,
                        FrameSetter::Accepted,
                        SendEffectOutcome::Applied
                    )),
                    "matching finish stages"
                );
            });
            let completion = loop {
                if let Some(done) = lane.poll_completion_for(&pinned) {
                    break done;
                }
                std::thread::yield_now();
            };
            done.join().expect("owner joins");
            assert_eq!(completion.outcome, SendEffectOutcome::Applied);
            assert!(
                lane.take_native_report().is_some(),
                "report stored before finish is visible with the completion"
            );
        }
    }

    #[test]
    fn handoff_serializes_submit_take_finish_poll() {
        let lane = SendEffectHandoff::new();
        assert!(!lane.is_busy());
        assert!(lane.take_for_owner().is_none());
        let pinned = target();
        lane.submit(pinned.clone()).expect("idle submits");
        assert!(lane.is_busy());
        // Concurrent presses serialize/refuse instead of overlapping.
        assert_eq!(lane.submit(pinned.clone()), Err("send-effect-busy"));
        let taken = lane.take_for_owner().expect("owner takes");
        assert_eq!(taken, SendRequest::Pinned(pinned.clone()));
        assert!(lane.take_for_owner().is_none());
        // A sent press is never replayed through a second take.
        assert!(lane.is_busy());
        assert!(
            lane.finish(completion_for(
                &pinned,
                FrameSetter::Accepted,
                SendEffectOutcome::Applied
            )),
            "matching finish stages"
        );
        let done = lane
            .poll_completion_for(&pinned)
            .expect("main polls the completion");
        assert_eq!(done.outcome, SendEffectOutcome::Applied);
        // Polling consumes: no replay, lane idles for the next request.
        assert!(lane.poll_completion_for(&pinned).is_none());
        assert!(!lane.is_busy());
        lane.submit(pinned).expect("idle again after poll");
        assert!(lane.cancel(), "cancel releases the pending request");
        assert!(!lane.is_busy());
        assert!(!lane.cancel(), "second cancel reports idle");
    }

    #[test]
    fn handoff_rejects_stale_completions_without_replay() {
        let lane = SendEffectHandoff::new();
        let pinned = target();
        // Finish with nothing inflight: stale, counted, no completion.
        assert!(
            !lane.finish(completion_for(
                &pinned,
                FrameSetter::Accepted,
                SendEffectOutcome::Applied
            )),
            "no inflight refuses"
        );
        assert_eq!(lane.stale_dropped(), 1);
        lane.submit(pinned.clone()).expect("submits");
        lane.take_for_owner().expect("takes");
        // Wrong operation identity: another request's completion.
        let mut stale = completion_for(&pinned, FrameSetter::Accepted, SendEffectOutcome::Applied);
        stale.operation_id = "op-9".to_owned();
        assert!(!lane.finish(stale), "wrong operation is stale");
        assert_eq!(lane.stale_dropped(), 2);
        // Relaunched lifetime under the same PID.
        let mut stale = completion_for(&pinned, FrameSetter::Accepted, SendEffectOutcome::Applied);
        stale.app_generation = 2;
        assert!(!lane.finish(stale), "wrong lifetime is stale");
        assert_eq!(lane.stale_dropped(), 3);
        // Superseded revision.
        let mut stale = completion_for(&pinned, FrameSetter::Accepted, SendEffectOutcome::Applied);
        stale.revision = 10;
        assert!(!lane.finish(stale), "wrong revision is stale");
        assert_eq!(lane.stale_dropped(), 4);
        // The inflight request still stands; the correct finish lands.
        assert!(lane.is_busy());
        assert!(lane.finish(completion_for(
            &pinned,
            FrameSetter::Refused,
            SendEffectOutcome::RefusedProven
        )));
        // A poll for another target's identity drops the stored
        // completion instead of applying it to the wrong target.
        let other = ManagedSendTarget::bind(4242, 7, 1, source_domain(), 3, 9, "op-9")
            .expect("other operation binds");
        assert!(lane.poll_completion_for(&other).is_none());
        assert_eq!(lane.stale_dropped(), 5);
        assert!(!lane.is_busy());
    }

    #[test]
    fn handoff_cancel_clears_every_stage() {
        // Pending and completed requests drop and idle the lane.
        for stage in ["pending", "completed"] {
            let lane = SendEffectHandoff::new();
            let pinned = target();
            assert!(!lane.cancel_requested(), "{stage} starts unflagged");
            lane.submit(pinned.clone()).expect("submits");
            if stage == "completed" {
                lane.take_for_owner().expect("takes");
                assert!(lane.finish(completion_for(
                    &pinned,
                    FrameSetter::Accepted,
                    SendEffectOutcome::Applied
                )));
            }
            assert!(lane.is_busy(), "{stage} is busy");
            assert!(lane.cancel(), "{stage} cancels");
            assert!(!lane.is_busy(), "{stage} idles after cancel");
            assert!(!lane.cancel_requested(), "{stage} flags no owner stop");
            assert_eq!(lane.stale_dropped(), 0, "cancel is not stale");
        }
        // Inflight cancel is a request-to-stop, not a lane reopen: the
        // lane stays busy and flagged, refuses new physical effects, and
        // only the terminal finish frees it.
        let lane = SendEffectHandoff::new();
        let pinned = target();
        lane.submit(pinned.clone()).expect("submits");
        lane.take_for_owner().expect("takes");
        assert!(lane.cancel(), "inflight cancels");
        assert!(lane.is_busy(), "inflight cancel keeps the lane busy");
        assert!(lane.cancel_requested(), "owner sees the stop request");
        assert_eq!(
            lane.submit(pinned.clone()),
            Err("send-effect-busy"),
            "no concurrent physical effect while inflight stands"
        );
        assert!(
            lane.finish(completion_for(
                &pinned,
                FrameSetter::Threw,
                SendEffectOutcome::PossiblyExecuted
            )),
            "terminal finish still lands after cancel"
        );
        assert!(
            !lane.cancel_requested(),
            "terminal finish resolves the stop request"
        );
        let done = lane
            .poll_completion_for(&pinned)
            .expect("main polls the terminal completion");
        assert_eq!(done.outcome, SendEffectOutcome::PossiblyExecuted);
        assert!(!lane.is_busy());
        assert_eq!(lane.stale_dropped(), 0, "cancel is not stale");
    }

    #[test]
    fn handoff_cancel_flag_is_the_one_owner_stop_atomic() {
        // The flag handed to the native select tail is the same atomic the
        // owner stop transitions drive: not a mirrored copy with its own
        // lifecycle.
        let lane = SendEffectHandoff::new();
        let shared = lane.cancel_flag();
        assert!(!shared.load(Ordering::SeqCst), "idle flag starts clear");
        let pinned = target();
        lane.submit(pinned.clone()).expect("submits");
        lane.take_for_owner().expect("takes");
        assert!(lane.cancel(), "inflight cancels");
        assert!(Arc::ptr_eq(&shared, &lane.cancel_flag()), "one atomic");
        assert!(
            shared.load(Ordering::SeqCst),
            "the shared flag observes the owner stop"
        );
        assert!(lane.finish(completion_for(
            &pinned,
            FrameSetter::Accepted,
            SendEffectOutcome::Applied
        )));
        assert!(
            !shared.load(Ordering::SeqCst),
            "terminal finish clears the shared flag"
        );
    }

    #[test]
    fn handoff_release_frees_only_after_owner_exit() {
        // Shutdown path: cancel flags the stop, and release frees the lane
        // once the owner thread has exited (joined) — never while the
        // owner may still actuate.
        let lane = SendEffectHandoff::new();
        let pinned = target();
        assert!(!lane.release(), "idle release reports idle");
        lane.submit(pinned.clone()).expect("submits");
        lane.take_for_owner().expect("takes");
        assert!(lane.cancel(), "inflight cancels");
        assert!(lane.is_busy(), "lane stays busy for the exiting owner");
        assert!(lane.release(), "shutdown release frees the active lane");
        assert!(!lane.is_busy());
        assert!(!lane.cancel_requested());
        lane.submit(pinned)
            .expect("next request submits after release");
    }
}
