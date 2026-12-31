#![forbid(unsafe_code)]
use super::*;

mod hide;
mod rehide;
mod reveal;

pub(crate) use hide::hide_claims_batch;
#[cfg(test)]
use hide::hide_claims_batch_with_deadline;
pub(crate) use rehide::rehide_claims_batch;
#[cfg(test)]
use rehide::rehide_claims_batch_with_deadline;
pub(crate) use reveal::reveal_claims_batch;

// Only settlement deadlines and hookless sleeps can be virtual in tests.
#[cfg(not(test))]
use std::{thread::sleep as batch_sleep, time::Instant as DeadlineClock};
#[cfg(test)]
use tests::{FakeDeadline as DeadlineClock, batch_sleep};

/// Shared absolute deadline (ms) for one batch hide/reveal/rehide
/// phase, starting before any post: preparation, ledger commits, and
/// posts all consume the same budget, and settlement never extends
/// it. Matches the former per-window readback bounds
/// (`HIDE_TIMEOUT_MS`/`REVEAL_TIMEOUT_MS`) as one phase bound instead
/// of a per-window bound.
pub(crate) const BATCH_PHASE_DEADLINE_MS: u64 = 2000;

/// Hookless recheck slice (ms): with no waiter, settlement sleeps at
/// most this long between visibility snapshots, so a responsive
/// target is still observed promptly while a hung one costs bounded
/// sleeps under the same absolute deadline.
const HOOKLESS_SLICE_MS: u64 = 25;

/// Narrow side-pump wait seam for batch settlement. The world worker
/// adapts `tiling_sys::observe::VisibilityEventSink` (same
/// `generation`/`wait_for_generation` shape) on the owner thread and
/// passes it here; hookless callers (restore, watcher, teardown)
/// pass `None` and settlement uses the scoped 25 ms recheck fallback
/// instead. No global hook state lives on the product side: the
/// generation is only ever compared for inequality, and a moved
/// generation prompts a snapshot - it never proves any individual
/// post. Waiting never dispatches owner-thread messages.
pub(crate) trait BatchVisibilityWaiter {
    /// Current visibility generation (wraps silently; inequality only).
    fn generation(&self) -> u64;
    /// Wait up to `timeout_ms` for the generation to move past
    /// `from_generation` (or the backing wake to signal). Returns
    /// promptly when the generation already moved.
    fn wait_for_generation(&self, from_generation: u64, timeout_ms: u32) -> bool;
}

/// Fresh pre-post facts handed to the adapter gate: the exact claim
/// about to post and the identity-only snapshot re-read immediately
/// before the post. The adapter answers with its own gates (pending
/// hook edges, person-specific member tags, terminal stop); the
/// product layer has already enforced process, nonce, liveness, and
/// visibility against this snapshot before the gate runs.
pub(crate) struct BatchGateCheck<'a> {
    pub hwnd: u64,
    pub claim: &'a WindowIdentity,
    pub snapshot: &'a ProductSnapshot,
    /// `true` for a hide post, `false` for a reveal post.
    pub hide: bool,
}

/// Adapter gate verdict for one imminent post.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatchGateVerdict {
    /// Post now.
    Allow,
    /// Definite refusal: never post this window in this phase.
    Refuse,
    /// The gate cannot decide: never post this window in this phase.
    Uncertain,
    /// Pre-post hook interruption; distinct from `Uncertain`.
    HookPending,
}

fn gate_verdict(
    gate: Option<&(dyn Fn(&BatchGateCheck) -> BatchGateVerdict + '_)>,
    check: &BatchGateCheck,
) -> BatchGateVerdict {
    match gate {
        Some(gate) => gate(check),
        None => BatchGateVerdict::Allow,
    }
}

/// Per-window hide batch outcome, in input order. Independent
/// windows settle independently: one window's failure never poisons
/// its peers. Claim-carrying rules for the world caller:
///
/// - `Confirmed`: proven exact hidden; returned claim reads cleared
///   (staged lease-locally, no extra fsync) while the durable row
///   stays conservatively marked until the next natural write.
/// - `Pending`: post accepted, proof lacking (shared deadline or
///   ambiguous finish); durable marked row retained. Never synthetic
///   success.
/// - `AlreadyPending`: an exact marked ledger row already existed;
///   the window was deliberately not posted again.
/// - `Uncertain`: retain the returned claim in-session. When the
///   claim reads marked, its durable marked row also stands (a
///   cleanup/settlement commit failed, or the finish was ambiguous
///   after a marked post); prepare-phase ambiguity returns the
///   unmarked admitted claim with no row written.
/// - `PostFailed`: the native post definitely rejected; the new row
///   was removed or the re-armed exact row unwound. Do not retain it
///   as a hidden claim.
/// - `Refused`: definite refusal with a reason code (claim shape,
///   ledger collision, watcher not ready, pre-read mismatch, gate
///   refusal); never posted this phase.
/// - `Absent`: lifetime end independently proven; any row this phase
///   committed was retired/removed with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BatchHideOutcome {
    Confirmed(WindowIdentity),
    Pending(WindowIdentity),
    AlreadyPending(WindowIdentity),
    Uncertain(WindowIdentity),
    PostFailed,
    Refused(&'static str),
    Absent,
    /// Pre-post hook interruption, cleaned up like never-posted.
    HookPending,
}

/// Per-window reveal batch outcome, in input order. `PendingHold`
/// (verified-visible marked claim: nonce and ledger row kept, no
/// post) is deliberately distinct from genuine `Uncertain`
/// unresolved rows so stop/watch restore can keep the watcher
/// running only for the latter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BatchRevealOutcome {
    /// Proven visible after the post; nonce removed before the one
    /// batched retirement commit retired the row.
    Revealed(WindowIdentity),
    /// Already visible unmarked at preparation; nonce removed before
    /// the batched retirement commit.
    AlreadyVisible(WindowIdentity),
    /// Lifetime end proven (destroyed/recycled); row retired in the
    /// batched commit, no window write ran for the retirement.
    Retired(WindowIdentity),
    /// Exact-verified still-visible marked claim: the queued hide
    /// may yet land, so nonce and ledger row are kept and no post
    /// ran. Expected residue, not a genuine failure.
    PendingHold(WindowIdentity),
    /// Genuine unresolved: row kept for a later restore/adoption.
    /// After a failed retirement commit the nonce may already be
    /// removed (removal precedes that commit by design); the
    /// surviving row then retires on a later pass via nonce mismatch.
    Uncertain(WindowIdentity),
    /// Definite post refusal: the native post itself rejected, so
    /// nothing was accepted and no finish readback ran. Row and
    /// nonce are kept exactly like genuine `Uncertain` (restore and
    /// stop still treat it as genuine unresolved), but callers that
    /// carried the serial refused vocabulary can settle it as a
    /// definite refusal instead of an ambiguous failure.
    PostFailed(WindowIdentity),
    /// Pre-post hook interruption; row/nonce kept like `Uncertain`.
    HookPending(WindowIdentity),
}

impl BatchRevealOutcome {
    /// The exact claim this outcome settles.
    #[must_use]
    pub(crate) fn claim(&self) -> &WindowIdentity {
        match self {
            Self::Revealed(c)
            | Self::AlreadyVisible(c)
            | Self::Retired(c)
            | Self::PendingHold(c)
            | Self::Uncertain(c)
            | Self::PostFailed(c)
            | Self::HookPending(c) => c,
        }
    }

    /// True only for the verified-visible pending hold.
    #[must_use]
    pub(crate) fn is_pending_hold(&self) -> bool {
        matches!(self, Self::PendingHold(_))
    }

    /// True for genuine unresolved rows (never for pending holds).
    /// A definite post refusal is genuine too: the row stays for a
    /// later restore attempt, exactly like `Uncertain`.
    #[must_use]
    pub(crate) fn is_genuine_unresolved(&self) -> bool {
        matches!(
            self,
            Self::Uncertain(_) | Self::PostFailed(_) | Self::HookPending(_)
        )
    }

    /// Map onto the legacy per-window teardown vocabulary: holds and
    /// genuine rows both read `Uncertain` there; the genuine list for
    /// watcher decisions comes from [`Self::is_genuine_unresolved`].
    #[must_use]
    pub(crate) fn into_teardown(self) -> super::ProductTeardown {
        match self {
            Self::Revealed(_) => super::ProductTeardown::Revealed,
            Self::AlreadyVisible(_) => super::ProductTeardown::AlreadyVisible,
            Self::Retired(_) => super::ProductTeardown::Retired,
            Self::PendingHold(_)
            | Self::Uncertain(_)
            | Self::PostFailed(_)
            | Self::HookPending(_) => super::ProductTeardown::Uncertain,
        }
    }
}

/// One reveal input: the committed claim plus the in-memory
/// hide-time minimized hint for preimage-less (v3) claims (a durable
/// minimized preimage always wins, as in the single path).
#[derive(Debug, Clone)]
pub(crate) struct BatchRevealRequest {
    pub claim: WindowIdentity,
    pub minimized: bool,
}

/// Per-window rehide batch outcome, in input order, mirroring the
/// single [`RehideOutcome`] vocabulary plus batch refusals:
///
/// - `Confirmed`: proven exact hidden; returned claim reads cleared
///   (staged, no extra fsync).
/// - `Pending`: durable marked row stands - either an accepted post
///   lacking proof or an already-marked row deliberately not posted
///   again.
/// - `Retired`: lifetime end proven; the ledger row was retired.
/// - `Rejected`: the native post definitely rejected and the
///   preparatory mark was unwound (exact row kept, never deleted);
///   the returned claim reads unmarked.
/// - `Refused`: definite refusal with a reason code (kind, missing
///   or inexact ledger row, gate refusal); never posted.
/// - `Uncertain`: retain the returned claim; a failed settlement
///   commit leaves its marked durable row standing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BatchRehideOutcome {
    Confirmed(WindowIdentity),
    Pending(WindowIdentity),
    Retired,
    Rejected(WindowIdentity),
    Refused(&'static str),
    Uncertain(WindowIdentity),
}

/// One hide input: the admitted claim plus its per-item post mode.
/// The mode rides the item (never the phase context) so one phase can
/// post bystander windows nonactivating and the live-foreground
/// departure through the pumped transition without splitting the
/// batch or its ledger writes.
#[derive(Debug, Clone)]
pub(crate) struct BatchHideRequest {
    pub claim: WindowIdentity,
    pub mode: VisibilityMode,
}

/// Hide batch inputs beyond the claims themselves. `dir` is the
/// ledger directory for the once-per-phase watcher check. `gate`
/// runs right before each post with a fresh snapshot (see
/// [`BatchGateCheck`]); `waiter` is the side-pump seam (`None` for
/// hookless callers); `sink` arms post tracing when live.
pub(crate) struct BatchHideContext<'a> {
    pub dir: &'a Path,
    pub gate: Option<&'a (dyn Fn(&BatchGateCheck) -> BatchGateVerdict + 'a)>,
    pub waiter: Option<&'a dyn BatchVisibilityWaiter>,
    pub sink: Option<&'a mut VisibilityPostTrace>,
}

impl<'a> BatchHideContext<'a> {
    #[must_use]
    pub(crate) fn new(dir: &'a Path) -> Self {
        Self {
            dir,
            gate: None,
            waiter: None,
            sink: None,
        }
    }
}

/// Reveal batch context (no watcher: reveals never check it).
#[derive(Default)]
pub(crate) struct BatchRevealContext<'a> {
    pub mode: VisibilityMode,
    pub gate: Option<&'a (dyn Fn(&BatchGateCheck) -> BatchGateVerdict + 'a)>,
    pub waiter: Option<&'a dyn BatchVisibilityWaiter>,
    pub sink: Option<&'a mut VisibilityPostTrace>,
}

/// Rehide batch context. Rehides always post the pumped
/// `ShowWindowAsync` hide, exactly like the single path.
#[derive(Default)]
pub(crate) struct BatchRehideContext<'a> {
    pub gate: Option<&'a (dyn Fn(&BatchGateCheck) -> BatchGateVerdict + 'a)>,
    pub waiter: Option<&'a dyn BatchVisibilityWaiter>,
    pub sink: Option<&'a mut VisibilityPostTrace>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CleanupKind {
    None,
    RemoveRow,
    UnwindMark,
}

/// Result of one `ledger_windows_edit`: published, or nothing
/// written (the apply declined, or no ledger exists - bulk-commit
/// callers tell those apart via their captured plans, whose length
/// only fills when the closure ran).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerEdit {
    NoChange,
    Published,
}

fn millis_since(start: Instant) -> u64 {
    start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

fn is_lifetime_end_msg(msg: &str) -> bool {
    msg.starts_with("absent:") || msg.contains("sid/session mismatch")
}

/// One once-read ledger edit over the windows vector (Snap and owner
/// preserved by construction in `edit_committed`'s record). `apply`
/// returns whether it changed anything; unchanged edits write
/// nothing.
fn ledger_windows_edit(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    apply: impl FnOnce(&mut Vec<WindowIdentity>) -> bool,
) -> Result<LedgerEdit> {
    let mut apply = Some(apply);
    let mut changed = false;
    let applied = store
        .edit_committed(owner, |existing| {
            let mut windows = existing.windows.clone();
            changed = apply.take().expect("ledger edit applies exactly once")(&mut windows);
            if !changed {
                return None;
            }
            Some(crate::model::RecoveryLedger {
                v: crate::model::LEDGER_SCHEMA_VERSION,
                owner: existing.owner.clone(),
                windows,
                mouse_snap: existing.mouse_snap,
            })
        })
        .map_err(store_err)?;
    let _ = changed;
    Ok(if applied.is_some() {
        LedgerEdit::Published
    } else {
        LedgerEdit::NoChange
    })
}

fn visibility_snapshot(hwnds: &[u64]) -> Vec<Option<bool>> {
    hwnds.iter().map(|h| batch_is_visible(*h)).collect()
}

fn all_settled(snapshot: &[Option<bool>], expect_visible: bool) -> bool {
    snapshot
        .iter()
        .all(|v| v.is_none() || *v == Some(expect_visible))
}

/// Shared settlement wait: snapshot every posted window, then wait
/// until all snapshots settle (expected visibility or destroyed) or
/// the absolute `deadline` passes. A waiter wake whose generation
/// moved prompts a fresh snapshot; a wake without a generation move
/// waits again on the same deadline; neither ever confirms by
/// itself - only the snapshot state (and the caller's exact finish
/// readback) does. Hookless, settlement sleeps bounded 25 ms slices
/// between snapshots. No owner message is ever pumped here. The
/// returned note describes this one shared wait (`batch-observed` /
/// `batch-timeout`), never per-window times.
fn confirm_shared(
    hwnds: &[u64],
    expect_visible: bool,
    deadline: Instant,
    waiter: Option<&dyn BatchVisibilityWaiter>,
) -> PollNote {
    let start = Instant::now();
    let mut sleeps: u64 = 0;
    // Capture the generation BEFORE the snapshot, and re-capture
    // before every later snapshot: an edge landing anywhere after
    // the capture - during the snapshot itself or in the gap before
    // the wait - has then already moved past `seen` when the wait
    // starts, so the wait returns promptly and settlement re-reads.
    // (Reading the generation after the snapshot would consume such
    // an edge unseen and wait out the whole deadline on a settled
    // window.)
    let mut seen = waiter.map(|w| w.generation());
    let mut snapshot = visibility_snapshot(hwnds);
    let outcome = loop {
        if all_settled(&snapshot, expect_visible) {
            break "batch-observed";
        }
        let now = DeadlineClock::now();
        if now >= deadline {
            snapshot = visibility_snapshot(hwnds);
            break if all_settled(&snapshot, expect_visible) {
                "batch-observed"
            } else {
                "batch-timeout"
            };
        }
        let remaining = deadline - now;
        match waiter {
            Some(waiter) => {
                let from = seen.unwrap_or_else(|| waiter.generation());
                let timeout_ms = remaining.as_millis().max(1).min(u128::from(u32::MAX - 1)) as u32;
                let _ = waiter.wait_for_generation(from, timeout_ms);
                if waiter.generation() != from {
                    // Capture before this snapshot too (same rule).
                    seen = Some(waiter.generation());
                    snapshot = visibility_snapshot(hwnds);
                }
                // Spurious wake (generation unmoved): wait again on
                // the same fixed deadline without re-snapshotting.
            }
            None => {
                let slice = remaining.min(Duration::from_millis(HOOKLESS_SLICE_MS));
                batch_sleep(slice);
                sleeps = sleeps.saturating_add(1);
                snapshot = visibility_snapshot(hwnds);
            }
        }
    };
    PollNote {
        wait_ms: millis_since(start),
        sleeps,
        outcome,
    }
}

/// Fresh exact-identity snapshot for the pre-post recheck, or the
/// lifetime verdict when the window is verifiably gone/recycled.
/// `Ok(None)` second element means lifetime end proven.
fn recheck_exact(
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
) -> std::result::Result<Option<ProductSnapshot>, DynError> {
    let _cost_span =
        crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::HideRecheck);
    match query_recovery(claim.hwnd, owner) {
        Ok(snap) => {
            if snap.process != claim.process || snap.nonce.as_deref() != Some(claim.tag.as_str()) {
                Ok(None)
            } else {
                Ok(Some(snap))
            }
        }
        Err(e) if is_lifetime_end_msg(&e.to_string()) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Exact-row match for batch cleanup: HWND alone could touch a
/// recycled window's live row, so removal/unwind/retirement key on
/// the full claim tuple (hwnd/kind/process/tag).
fn exact_claim(row: &WindowIdentity, claim: &WindowIdentity) -> bool {
    row.hwnd == claim.hwnd
        && row.kind == claim.kind
        && row.process == claim.process
        && row.tag == claim.tag
}

fn unwind_mark_row(w: &mut WindowIdentity, unwind: &[WindowIdentity], changed: &mut bool) {
    if w.hide_uncertain && unwind.iter().any(|claim| exact_claim(w, claim)) {
        w.hide_uncertain = false;
        *changed = true;
    }
}

#[cfg(test)]
mod tests;
