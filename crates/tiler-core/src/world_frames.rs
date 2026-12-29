//! Core-owned frame anti-fighting policy (stages 3a-3b).
//!
//! The core compares its desired frame against the observed frame and owns
//! suppression, transient retry backoff, completion, and conservative
//! learned minima. Adapters report only mechanical write/readback facts
//! ([`FrameAttempt`](crate::world_report::FrameAttempt)); they never send a
//! clamp/suppress verdict, and a setter success alone never proves geometry
//! completion: only an exact desired/observed match clears.
//!
//! Host compensation, not reference policy: native setters can refuse or
//! throw, and clients can move, resize, or clamp frames asynchronously
//! (animations, toolkit-driven sizes), so the core backs off and budgets
//! retries instead of hammering writes. Applications likewise enforce
//! their own minimum sizes, which the core cannot override; proven floors
//! are learned into the hint path instead of forced.
//!
//! Two suppression lanes, a persistent floor, and a burst budget, all keyed
//! by exact window lifetime:
//!
//! - `clamp`: an accepted setter whose inexact synchronous readback matches
//!   the resolved observed frame. An exact readback proves the write landed;
//!   a later observation mismatch is drift, not clamp evidence, and clears
//!   suppression instead. A clamp suppresses the identical
//!   `(desired, observed)` pair until either side genuinely changes.
//! - `transient`: a refused/throwing setter (or an unreadable proof).
//!   Retried with bounded backoff (500ms doubling, capped at 5s) against
//!   the neutral adapter clock; any change re-arms, and an unreported
//!   clock (`0`) never suppresses.
//! - `learned`: proven app-held growth merges into the normalized hint
//!   path, so the next layout actually grows (applied in
//!   [`crate::world_model`]). A later stable eligible smaller observation
//!   disproves the floor and clears that axis; unrelated higher changes
//!   and exact arrivals never erase it.
//! - `burst`: at most two consumed mechanical attempts per lifetime and
//!   unchanged desired target inside a continuous observed frame-change
//!   burst (the initial layout write counts). A >=500ms quiet gap in
//!   observed frame changes or a desired target change re-arms; exact
//!   target echoes never reset the count. Unreadable, minimized, or missing
//!   facts break continuity without spending budget, and a zero clock never
//!   time-rearms, so a resume from an observation gap can never reset the
//!   count. Covers tiled rows and active composed float frames, never
//!   explicit float-placement tokens.
//!
//! Evidence rules: unreadable evidence, minimized lifetimes, unknown
//! lifetimes, and explicit closes record nothing. Unknown DPI on either
//! side means no known transition (learning proceeds); a changed DPI basis
//! is invalidated placement and records nothing. Attempts without a
//! freshness stamp (`attempt_ms` is `None` or `Some(0)`) never learn
//! (unproven clock policy; replay itself is decided by ordered `attempt_id`).
//! Learning and counter-evidence both need a genuinely controlled tiled
//! row. Vetoed: minimized, floating, fullscreen, maximized, fit-excluded,
//! sticky, fixed-auto/suppress flags, missing or unreadable facts, unknown
//! homing, unreadable domains, floating tiling modes, incomplete
//! inventory, and gesture barriers.

use crate::bounds::GEOMETRY_BOUND;
use crate::directional::WindowId;
use crate::geometry::Rect;
use crate::session::DomainKey;
use crate::size_hints::WindowSizeHints;
use crate::window_classify::ClassifiedWindow;
use crate::world_attempts::{
    AttemptDisposition, FrameAttemptEvidence, PropertyAttempt, frame_watermark_stale,
    retain_frame_watermark,
};
use crate::world_report::{FramePurpose, TilingMode, TransferKind, WindowFact};
use crate::world_transaction::WorldTransaction;

#[cfg(test)]
pub(crate) use crate::world_attempts::is_stale_replay;

/// Backoff base for transient setter failures.
pub(crate) const FRAME_TRANSIENT_BASE_MS: u64 = 500;
/// Backoff cap for transient setter failures.
pub(crate) const FRAME_TRANSIENT_MAX_MS: u64 = 5000;

/// Retained per-window frame policy memory: the last clamp/transient pair
/// plus the transient failure count and the attempt stamp of the last
/// consumed failure. Bounded by the window inventory itself (pruned in
/// [`crate::world_engine`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameMemory {
    pub(crate) desired: Rect,
    pub(crate) observed: Rect,
    pub(crate) failures: u32,
    pub(crate) last_ms: u64,
    pub(crate) clamped: bool,
}

/// Bounded backoff for `failures` consecutive transient failures on one
/// pair: 500ms doubling, capped at 5s. Matches the historical native lane
/// exactly (first failure waits 500ms).
#[must_use]
pub(crate) fn transient_backoff_ms(failures: u32) -> u64 {
    (FRAME_TRANSIENT_BASE_MS << failures.min(4)).min(FRAME_TRANSIENT_MAX_MS)
}

/// True when both DPI sides read and disagree: invalidated placement.
/// Unreadable DPI on either side never guesses a transition.
#[must_use]
pub(crate) const fn dpi_basis_changed(before: Option<u32>, after: Option<u32>) -> bool {
    matches!((before, after), (Some(b), Some(a)) if b != a)
}

impl FrameMemory {
    /// `true` when the current `(desired, observed)` pair is suppressed:
    /// a stable app-clamp, or a transient failure still inside its backoff
    /// window. Any desired or observation change re-arms immediately; an
    /// unreported clock never suppresses the transient lane.
    #[must_use]
    pub(crate) fn suppressed(&self, desired: &Rect, observed: &Rect, now_ms: u64) -> bool {
        if self.desired != *desired || self.observed != *observed {
            return false;
        }
        if self.clamped {
            return true;
        }
        if self.last_ms == 0 || now_ms == 0 {
            return false;
        }
        now_ms.saturating_sub(self.last_ms) < transient_backoff_ms(self.failures)
    }
}

/// Cap for consumed mechanical attempts per frame-change burst: the initial
/// layout write plus one retry inside one continuous observed-change burst.
pub(crate) const FRAME_BURST_MAX_ATTEMPTS: u32 = 2;
/// Quiet gap in observed frame changes that re-arms the burst budget.
pub(crate) const FRAME_BURST_QUIET_MS: u64 = 500;

/// Per-lifetime burst budget: consumed mechanical attempts against one
/// unchanged desired target inside a continuous observed frame-change
/// burst. `observed`/`last_change_ms` track continuity only; exact target
/// echoes refresh them without resetting `attempts`. A zero
/// `last_change_ms` means broken continuity (observation gap or zero
/// clock): it never proves quiet, so it never re-arms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameBurst {
    pub(crate) desired: Rect,
    pub(crate) attempts: u32,
    pub(crate) observed: Rect,
    pub(crate) last_change_ms: u64,
}

/// Resolve the observed key for one attempt: the current staged fact where
/// readable, else the immediate readback. The staged fact is the later
/// observation, which may still be in flight, while the readback is the
/// synchronous post-write proof; when they disagree the staged fact owns
/// the pair, so a premature exact readback never proves completion for a
/// still-mismatched window. A staged fact that disagrees with the readback
/// never proves a clamp: an exact readback only proves the write landed,
/// and a mismatched readback pins only when it matches the resolved
/// observed frame (see `consume_attempt`). `None` means unreadable
/// evidence: the core records nothing for the attempt.
#[must_use]
pub(crate) fn attempt_observed(attempt: &FrameAttemptEvidence, fact: Option<Rect>) -> Option<Rect> {
    fact.or(attempt.readback)
}

/// Fold one mechanical frame attempt into retained memory. Returns the new
/// memory (`None` = clear the entry):
///
/// - resolved observed equal to target clears both lanes (completion is
///   desired == observed, never setter success; the staged fact resolves
///   an unreadable post-write proof exactly like a readable one);
/// - unreadable evidence (no readback and no staged frame) records
///   nothing;
/// - replay filtering is enforced upstream at the per-window `attempt_id`
///   watermark (`frame_watermark_stale` in `settle_frames`);
/// - an accepted setter with a changed DPI basis records nothing
///   (invalidated placement retries under fresh state);
/// - an accepted setter with an exact post-write readback clears pair
///   suppression: the write landed at target, so a later staged mismatch is
///   drift, not clamp evidence. A mismatched readback pins the clamp lane
///   only when the resolved observed frame matches it; an inconsistent
///   staged fact clears instead. The independent tiled burst budget still
///   applies; explicit float operations keep their separate settlement
///   behavior; an accepted setter with unreadable post-write proof is a
///   transient like any refused/throwing setter (keyed on the staged
///   fact), never a permanent clamp;
/// - a refused/throwing setter (or an unreadable proof) advances the
///   bounded transient lane for the pair, resetting the count when the
///   pair changed.
///
/// `fact` is the current staged observed frame for the window (`None` when
/// unreadable). `minimized`/`unknown` lifetimes must be filtered by the
/// caller: this function only resolves evidence.
#[must_use]
pub(crate) fn consume_attempt(
    existing: Option<FrameMemory>,
    attempt: &FrameAttemptEvidence,
    fact: Option<Rect>,
) -> Option<FrameMemory> {
    let observed = attempt_observed(attempt, fact)?;
    if observed == attempt.target {
        return None;
    }
    let same_pair = existing
        .as_ref()
        .is_some_and(|memory| memory.desired == attempt.target && memory.observed == observed);
    // A changed DPI basis invalidates the placement for accepted setters:
    // record nothing, never a stable clamp; the next tick retries under
    // fresh state.
    if attempt.disposition == AttemptDisposition::Accepted
        && dpi_basis_changed(attempt.dpi_before, attempt.dpi_after)
    {
        return existing;
    }
    // Without a post-write proof, acceptance alone cannot distinguish a
    // size clamp from a setter that never landed. It rides the transient lane.
    let proven_dispatch = attempt.readback.is_some();
    // Clamp evidence needs a corroborated synchronous mismatch. An exact
    // readback proves the write landed at target, so a later staged mismatch
    // is drift that clears suppression rather than a stable clamp; the burst
    // budget still bounds real fighting. A mismatched readback that matches
    // the resolved observed frame pins below, while an inconsistent pair
    // proves nothing and clears.
    if attempt.disposition == AttemptDisposition::Accepted
        && let Some(readback) = attempt.readback
        && (readback == attempt.target || observed != readback)
    {
        return None;
    }
    let attempt_ms = attempt.attempt_ms.unwrap_or(0);
    match attempt.disposition {
        AttemptDisposition::Accepted if proven_dispatch => Some(FrameMemory {
            desired: attempt.target,
            observed,
            failures: existing.as_ref().map_or(
                0,
                |memory| {
                    if same_pair { memory.failures } else { 0 }
                },
            ),
            last_ms: existing
                .as_ref()
                .map_or(attempt_ms, |memory| memory.last_ms.max(attempt_ms)),
            clamped: true,
        }),
        AttemptDisposition::Accepted | AttemptDisposition::Refused | AttemptDisposition::Threw => {
            Some(FrameMemory {
                desired: attempt.target,
                observed,
                failures: existing.as_ref().map_or(0, |memory| {
                    if same_pair {
                        memory.failures.saturating_add(1)
                    } else {
                        0
                    }
                }),
                last_ms: attempt_ms,
                clamped: existing
                    .as_ref()
                    .is_some_and(|memory| same_pair && memory.clamped),
            })
        }
    }
}

/// Retained conservative learned minimum per exact window lifetime:
/// proven app-held growth sizes feeding the size-hint/layout path.
/// Separate from pair suppression: exact matches clear suppression memory
/// but never a learned bound. Only exact-lifetime end (explicit close,
/// complete-inventory departure, incarnation reset, new generation) or
/// later stable eligible smaller evidence prunes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct LearnedMin {
    pub(crate) min_w: Option<i32>,
    pub(crate) min_h: Option<i32>,
}

/// Per-axis proven growth from one stable accepted mismatch: `Some` on an
/// axis only when the observed frame keeps the requested origin, never
/// shrinks on either axis, and strictly grows on that axis. Position drift
/// never learns; any shrink on either axis vetoes the whole attempt.
#[must_use]
pub(crate) fn learnable_growth(target: &Rect, observed: &Rect) -> (Option<i32>, Option<i32>) {
    if observed.x != target.x || observed.y != target.y {
        return (None, None);
    }
    if observed.w < target.w || observed.h < target.h {
        return (None, None);
    }
    if observed.w == target.w && observed.h == target.h {
        return (None, None);
    }
    let w = (observed.w > target.w).then_some(observed.w);
    let h = (observed.h > target.h).then_some(observed.h);
    (w, h)
}

/// Meaningful learned bound guard: positive and inside the shared
/// carried-geometry bound, exactly like declared hint sanitizing.
fn meaningful_learned(value: i32) -> bool {
    (1..=GEOMETRY_BOUND).contains(&value)
}

impl WorldTransaction<'_> {
    /// Merge retained learned minima into one declared hint vector: a
    /// learned axis applies only when meaningful, above any meaningful
    /// declared minimum, and within any meaningful declared maximum
    /// (contradictions keep the declared pair). Infeasible minima keep the
    /// proportional allocation and flag overconstrained downstream, never
    /// refuse.
    #[must_use]
    pub(crate) fn effective_hints(
        &self,
        window: &WindowId,
        declared: WindowSizeHints,
    ) -> WindowSizeHints {
        let Some(learned) = self.world.settlement.learned_mins.get(window) else {
            return declared;
        };
        let mut out = declared;
        if let Some(lw) = learned.min_w
            && meaningful_learned(lw)
            && declared.meaningful_max_w().is_none_or(|mx| lw <= mx)
            && declared.meaningful_min_w().is_none_or(|mn| lw > mn)
        {
            out.min_w = Some(lw);
        }
        if let Some(lh) = learned.min_h
            && meaningful_learned(lh)
            && declared.meaningful_max_h().is_none_or(|mx| lh <= mx)
            && declared.meaningful_min_h().is_none_or(|mn| lh > mn)
        {
            out.min_h = Some(lh);
        }
        out
    }

    /// Common evidence used by tiled learning and layout burst accounting.
    fn readable_frame(
        &self,
        window: &WindowId,
    ) -> Option<(&WindowFact, &DomainKey, ClassifiedWindow)> {
        if !self.world.staged.observation.inventory_complete || self.world.staged.gesture_barrier {
            return None;
        }
        let fact = self.world.staged.facts.get(window)?;
        let derived = self.derived_for(window);
        if derived.hidden
            || derived.hold
            || derived.excluded
            || derived.overlay_fullscreen
            || derived.overlay_maximized
        {
            return None;
        }
        let key = self.world.staged.homing.get(window)?;
        let domain = self
            .world
            .staged
            .domains
            .iter()
            .find(|staged| &staged.key == key)?;
        if !domain.readable {
            return None;
        }
        if self
            .world
            .workspace
            .tiling
            .get(key)
            .is_some_and(|mode| *mode != TilingMode::Tiled)
        {
            return None;
        }
        Some((fact, key, derived))
    }

    fn eligible_tiled_frame(derived: ClassifiedWindow) -> bool {
        !derived.floating
            && !derived.fit_excluded
            && !derived.sticky
            && !derived.fixed_auto
            && !derived.fixed_suppress
    }

    /// Tiled learning and counter-evidence exclude every float base.
    fn eligible_fact(&self, window: &WindowId) -> Option<Rect> {
        let (fact, _, derived) = self.readable_frame(window)?;
        if !Self::eligible_tiled_frame(derived) {
            return None;
        }
        fact.rect
    }

    /// Unlike learning, the burst budget also protects a float's owned
    /// work-area overlay. Use current staging here: the publish-time scope
    /// maps have not been rebuilt when frame attempts settle.
    fn burst_fact(&self, window: &WindowId, target: Rect) -> Option<Rect> {
        let (fact, key, derived) = self.readable_frame(window)?;
        let rect = fact.rect?;
        if Self::eligible_tiled_frame(derived) {
            return Some(rect);
        }
        let active_float = self.world.runtime.composed_maximized.contains(window)
            && !self
                .connection
                .capabilities()
                .is_some_and(|caps| caps.maximize)
            && self.world.layout().exception_record(key, window).is_some()
            && fact.fullscreen == Some(false)
            && fact.hints.is_some()
            && !self.fullscreen_entry_pending(window)
            && !self.exception_transfer_in_flight(key, window)
            && self.composed_work_area(&key.output) == Some(target);
        active_float.then_some(rect)
    }

    /// Membership transfers fence exception frame writes.
    pub(crate) fn exception_transfer_in_flight(&self, key: &DomainKey, window: &WindowId) -> bool {
        self.world
            .settlement
            .retained
            .iter()
            .any(|flight| match &flight.target.kind {
                TransferKind::Window(subject) => subject == window,
                TransferKind::Migration => {
                    flight.target.target_output == key.output
                        && flight.target.target_workspace == key.workspace.0
                        && flight.members.contains(window)
                }
                TransferKind::View => false,
            })
    }

    /// True when one frame attempt proves a learned minimum: fresh accepted
    /// write with a freshness stamp, stable DPI, staged fact corroborating
    /// the dispatch, same origin, no shrinking axis, at least one growing
    /// axis, eligible row, and no declared-maximum contradiction. Corroboration
    /// is either the stable synchronous shape (staged fact matches readback)
    /// or the async shape (readback proves the write landed at target while
    /// the later staged fact holds the larger stable size). Stale
    /// redeliveries never reach here (skipped first, like suppression).
    /// No just-learned protection needed: counter-evidence runs first
    /// against the prior floor, and learning then takes the per-axis
    /// maximum over it.
    fn learnable_attempt(
        &self,
        attempt: &FrameAttemptEvidence,
        readback: &Rect,
    ) -> Option<(Option<i32>, Option<i32>)> {
        if attempt.disposition != AttemptDisposition::Accepted
            || attempt.attempt_ms.unwrap_or(0) == 0
        {
            return None;
        }
        if dpi_basis_changed(attempt.dpi_before, attempt.dpi_after) {
            return None;
        }
        let rect = self.eligible_fact(&attempt.window)?;
        // Stable corroboration: the staged fact matches the readback
        // (synchronous clamp), or the readback proves the write landed at
        // target and the later staged fact is the stable size (async clamp
        // settles after the synchronous proof). Anything else is not fresh
        // proof of an app-held size.
        let stable = if rect == *readback {
            readback
        } else if *readback == attempt.target {
            &rect
        } else {
            return None;
        };
        let fact = self.world.staged.facts.get(&attempt.window)?;
        let (mut grow_w, mut grow_h) = learnable_growth(&attempt.target, stable);
        if grow_w.is_none() && grow_h.is_none() {
            return None;
        }
        // Declared-maximum contradiction per axis: past a meaningful cap a
        // size proves nothing portable.
        if let Some(w) = grow_w
            && (!meaningful_learned(w)
                || fact
                    .hints
                    .is_some_and(|hints| hints.meaningful_max_w().is_some_and(|mx| w > mx)))
        {
            grow_w = None;
        }
        if let Some(h) = grow_h
            && (!meaningful_learned(h)
                || fact
                    .hints
                    .is_some_and(|hints| hints.meaningful_max_h().is_some_and(|mx| h > mx)))
        {
            grow_h = None;
        }
        if grow_w.is_none() && grow_h.is_none() {
            return None;
        }
        Some((grow_w, grow_h))
    }

    /// Fold one proven growth pair into the retained bound: per-axis maximum.
    fn retain_learned(&mut self, window: &WindowId, growth: (Option<i32>, Option<i32>)) {
        let entry = self
            .world
            .settlement
            .learned_mins
            .entry(window.clone())
            .or_default();
        if let Some(w) = growth.0 {
            entry.min_w = Some(entry.min_w.map_or(w, |cur| cur.max(w)));
        }
        if let Some(h) = growth.1 {
            entry.min_h = Some(entry.min_h.map_or(h, |cur| cur.max(h)));
        }
    }

    /// Drop disproven floors: a stable eligible observation smaller than a
    /// learned minimum on one axis clears that axis. Same row eligibility
    /// as learning. Runs BEFORE attempt consumption/learning against the
    /// prior watermark, so an existing smaller current disproves a prior
    /// higher floor before fresh growth in the same report establishes a
    /// new one. Attempts already consumed (`attempt_id` at or below the prior
    /// watermark) and clockless attempts (`attempt_ms` is `None` or `Some(0)`)
    /// never veto: they are skipped, not treated as fresh counter-proof.
    /// Otherwise skipped per window on any fresh refused/thrown or
    /// DPI-flipped current attempt (transient preimage, not external
    /// proof); per axis when the current accepted target already undercuts
    /// it (impossible-fit request) or a declared maximum contradicts it
    /// (the max explains smallness). Suppression memory never vetoes: an
    /// old clamp cannot defeat fresh smaller evidence.
    fn invalidate_learned(&mut self) {
        let snapshot: Vec<(WindowId, LearnedMin)> = self
            .world
            .settlement
            .learned_mins
            .iter()
            .map(|(window, learned)| (window.clone(), *learned))
            .collect();
        for (window, learned) in snapshot {
            if learned.min_w.is_none() && learned.min_h.is_none() {
                continue;
            }
            let mut undercut_w = false;
            let mut undercut_h = false;
            let mut tainted = false;
            for attempt in self
                .world
                .staged
                .observation
                .property_attempts
                .iter()
                .filter_map(PropertyAttempt::as_frame)
                .filter(|attempt| attempt.window == window)
            {
                // No ordering claim: clockless attempts never veto fresh
                // observation-only counter-evidence (nor prove anything).
                if attempt.attempt_ms.unwrap_or(0) == 0 {
                    continue;
                }
                // Redelivery of already-consumed evidence: not fresh proof.
                // Reads the prior watermark only; this runs before the loop
                // below consumes the current report.
                if frame_watermark_stale(&self.world.settlement.consumed_frames, attempt) {
                    continue;
                }
                if attempt.disposition != AttemptDisposition::Accepted
                    || dpi_basis_changed(attempt.dpi_before, attempt.dpi_after)
                {
                    tainted = true;
                    break;
                }
                undercut_w |= learned.min_w.is_some_and(|floor| attempt.target.w < floor);
                undercut_h |= learned.min_h.is_some_and(|floor| attempt.target.h < floor);
            }
            if tainted {
                continue;
            }
            let Some(rect) = self.eligible_fact(&window) else {
                continue;
            };
            let hints = self
                .world
                .staged
                .facts
                .get(&window)
                .and_then(|fact| fact.hints);
            let conflict_w = learned.min_w.is_some_and(|floor| {
                hints.is_some_and(|hints| hints.meaningful_max_w().is_some_and(|cap| cap < floor))
            });
            let conflict_h = learned.min_h.is_some_and(|floor| {
                hints.is_some_and(|hints| hints.meaningful_max_h().is_some_and(|cap| cap < floor))
            });
            let clear_w =
                !undercut_w && !conflict_w && learned.min_w.is_some_and(|floor| rect.w < floor);
            let clear_h =
                !undercut_h && !conflict_h && learned.min_h.is_some_and(|floor| rect.h < floor);
            if !clear_w && !clear_h {
                continue;
            }
            if let Some(entry) = self.world.settlement.learned_mins.get_mut(&window) {
                if clear_w {
                    entry.min_w = None;
                }
                if clear_h {
                    entry.min_h = None;
                }
                if entry.min_w.is_none() && entry.min_h.is_none() {
                    self.world.settlement.learned_mins.remove(&window);
                }
            }
        }
    }
    /// Re-arm for an explicit user correction or an accepted core frame-lane
    /// transition (float, unfloat, sticky on/off/clear, or a new composed
    /// float overlay). Observation gaps and native fact flaps keep the
    /// budget that bounds client drift against an unchanged core target.
    pub(crate) fn reset_frame_burst(&mut self, window: &WindowId) {
        self.world.settlement.frame_bursts.remove(window);
    }

    /// Refresh burst continuity from the current staged facts before
    /// consuming this report's attempts: readable eligible layout rows only.
    /// Identical observations change nothing; exact target echoes refresh
    /// continuity without resetting the count; other changes reset the
    /// count only on proven quiet (>=500ms between reliably observed
    /// changes). Unreadable, minimized, or missing facts break continuity
    /// (the timestamp clears) without spending budget, so a resume from an
    /// observation gap can never time-reset the count.
    fn update_burst_observations(&mut self) {
        let now_ms = self.world.staged.observation.monotonic_ms;
        let windows: Vec<WindowId> = self.world.settlement.frame_bursts.keys().cloned().collect();
        for window in windows {
            let target = self.world.settlement.frame_bursts[&window].desired;
            let Some(current) = self.burst_fact(&window, target) else {
                if let Some(entry) = self.world.settlement.frame_bursts.get_mut(&window) {
                    entry.last_change_ms = 0;
                }
                continue;
            };
            let Some(entry) = self.world.settlement.frame_bursts.get_mut(&window) else {
                continue;
            };
            if current == entry.observed {
                continue;
            }
            if current != entry.desired
                && now_ms != 0
                && entry.last_change_ms != 0
                && now_ms.saturating_sub(entry.last_change_ms) >= FRAME_BURST_QUIET_MS
            {
                entry.attempts = 0;
            }
            entry.observed = current;
            entry.last_change_ms = now_ms;
        }
    }

    /// True when the layout burst budget vetoes a frame write for this exact
    /// desired target: two consumed attempts already spent inside the
    /// current observed-change burst with no proven quiet gap since. No
    /// entry, an unreadable observation, an exact desired/observed match, a
    /// changed desired target (which drops the old budget), or fewer than
    /// two attempts all permit; proven quiet re-arms the count without a
    /// timer. Explicit float placement never calls this.
    /// Takes the burst map (not `self`) so the tiled publish loop can hold
    /// its retained-session borrow across the call.
    pub(crate) fn frame_burst_gate(
        bursts: &mut std::collections::BTreeMap<WindowId, FrameBurst>,
        window: &WindowId,
        desired: &Rect,
        observed: Option<Rect>,
        now_ms: u64,
    ) -> bool {
        let Some(current) = observed else {
            return false;
        };
        let Some(entry) = bursts.get(window) else {
            return false;
        };
        if entry.desired != *desired {
            bursts.remove(window);
            return false;
        }
        if current == *desired {
            return false;
        }
        if entry.attempts < FRAME_BURST_MAX_ATTEMPTS {
            return false;
        }
        if now_ms != 0
            && entry.last_change_ms != 0
            && now_ms.saturating_sub(entry.last_change_ms) >= FRAME_BURST_QUIET_MS
        {
            if let Some(entry) = bursts.get_mut(window) {
                entry.attempts = 0;
                entry.last_change_ms = now_ms;
            }
            return false;
        }
        true
    }

    /// Settle mechanical frame attempts against the staged observation:
    /// first drop floors disproven by fresh smaller evidence (prior
    /// watermark only), then consume attempts, learn new floors, and prune
    /// memory to live lifetimes. Runs after staging (needs staged facts for
    /// lifetime scoping and observed frames) and before the sweep/publish
    /// below, so suppression and learned floors apply to this same reply.
    /// Attempts for unknown or minimized lifetimes record nothing;
    /// unreadable evidence records nothing. Lost-ack redeliveries (`attempt_id`
    /// at or below the retained watermark) are ignored via the retained
    /// consumed watermark, which survives exact-match clears: a replay never
    /// resurrects stale suppression nor clobbers newer authority. All maps
    /// prune under one predicate (staged fact or retained member).
    pub(crate) fn settle_frames(&mut self) {
        // Counter-evidence first, against the prior watermark only: still
        // narrower than the post-loop maps, so newly consumed current
        // attempts can never masquerade as redeliveries here. Fresh growth
        // in the loop below may then establish a new floor in the same
        // reply. Filtering here must stay a subset decision (stale or
        // clockless); never consult post-loop state.
        self.invalidate_learned();
        self.update_burst_observations();
        // Clone only the canonical frame subset for the mutable-borrow loop,
        // never the whole mixed attempt vector. Relative report order among
        // frame writes is preserved by the filter.
        let attempts: Vec<FrameAttemptEvidence> = self
            .world
            .staged
            .observation
            .property_attempts
            .iter()
            .filter_map(PropertyAttempt::as_frame)
            .cloned()
            .collect();
        let now_ms = self.world.staged.observation.monotonic_ms;
        for attempt in &attempts {
            let (fact_rect, minimized) = match self.world.staged.facts.get(&attempt.window) {
                Some(fact) => (fact.rect, fact.minimized == Some(true)),
                None => continue,
            };
            if minimized {
                continue;
            }
            if frame_watermark_stale(&self.world.settlement.consumed_frames, attempt) {
                continue;
            }
            // Every fresh layout attempt on an eligible row spends budget,
            // whatever the setter or DPI basis. A changed target starts a
            // fresh budget; explicit float placements never spend it.
            if matches!(attempt.purpose, FramePurpose::Layout)
                && let Some(current) = self.burst_fact(&attempt.window, attempt.target)
            {
                match self.world.settlement.frame_bursts.get_mut(&attempt.window) {
                    Some(entry) if entry.desired == attempt.target => {
                        entry.attempts = entry.attempts.saturating_add(1);
                    }
                    _ => {
                        self.world.settlement.frame_bursts.insert(
                            attempt.window.clone(),
                            FrameBurst {
                                desired: attempt.target,
                                attempts: 1,
                                observed: current,
                                last_change_ms: now_ms,
                            },
                        );
                    }
                }
            }
            // Learned minima ride the same fresh-evidence gate but persist:
            // only stable readable accepted growth at the requested origin
            // learns (synchronous shape, or async shape where the readback
            // proves dispatch at target and the later fact holds the size).
            // Counter-evidence already ran above, against the prior
            // floor and watermark.
            if let Some(readback) = attempt.readback
                && fact_rect.is_some()
                && let Some(growth) = self.learnable_attempt(attempt, &readback)
            {
                self.retain_learned(&attempt.window, growth);
            }
            let existing = self.world.settlement.frames.get(&attempt.window).cloned();
            match consume_attempt(existing, attempt, fact_rect) {
                Some(memory) => {
                    self.world
                        .settlement
                        .frames
                        .insert(attempt.window.clone(), memory);
                }
                None => {
                    self.world.settlement.frames.remove(&attempt.window);
                }
            }
            retain_frame_watermark(&mut self.world.settlement.consumed_frames, attempt);
        }
        let closed = &self.world.staged.observation.closed;
        for id in closed {
            self.world.settlement.frames.remove(id);
            self.world.settlement.consumed_frames.remove(id);
            self.world.settlement.learned_mins.remove(id);
            self.world.settlement.frame_bursts.remove(id);
        }
        let doomed: Vec<WindowId> = self
            .world
            .settlement
            .frames
            .keys()
            .chain(self.world.settlement.consumed_frames.keys())
            .chain(self.world.settlement.learned_mins.keys())
            .chain(self.world.settlement.frame_bursts.keys())
            .filter(|window| {
                !self.world.staged.facts.contains_key(*window)
                    && !self.world.workspace.members.contains_key(*window)
            })
            .cloned()
            .collect();
        for window in doomed {
            self.world.settlement.frames.remove(&window);
            self.world.settlement.consumed_frames.remove(&window);
            self.world.settlement.learned_mins.remove(&window);
            self.world.settlement.frame_bursts.remove(&window);
        }
    }

    /// True when the core suppresses a frame write for this exact
    /// `(desired, observed)` pair: a stable clamp or a transient failure
    /// still inside backoff. `None` observed never suppresses.
    #[must_use]
    pub(crate) fn frame_suppressed(
        &self,
        window: &WindowId,
        desired: &Rect,
        observed: Option<Rect>,
        now_ms: u64,
    ) -> bool {
        let Some(current) = observed else {
            return false;
        };
        self.world
            .settlement
            .frames
            .get(window)
            .is_some_and(|memory| memory.suppressed(desired, &current, now_ms))
    }
}
