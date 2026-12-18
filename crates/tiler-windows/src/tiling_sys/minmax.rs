#![forbid(unsafe_code)]
use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Globally unique hint submission tickets: one per accepted request,
/// never reused, so a terminal completion can only ever retire its
/// own in-flight slot even when an entry/lifetime is recreated and
/// its generation counter restarts for the same HWND.
static NEXT_HINT_TICKET: AtomicU64 = AtomicU64::new(1);

fn next_hint_ticket() -> u64 {
    NEXT_HINT_TICKET.fetch_add(1, Ordering::SeqCst)
}

/// Bounded native query time per window (`SMTO_ABORTIFHUNG` + `WM_GETMINMAXINFO`):
/// a bounded budget for a busy app, off the owner thread only (the
/// owner never waits on this timeout).
pub(super) const MIN_HINT_TIMEOUT_MS: u32 = 75;
/// `SendMessageTimeoutW` timeout failure code (hung-window abort vs other failure).
const ERROR_TIMEOUT: u32 = 1460;

/// Owner snapshot one hint query is fenced by: exact lifetime (key, token,
/// tag), target DPI (seeds `MINMAXINFO` in physical pixels) plus owner
/// output DPI (physical-pixel invalidation fence; `0` unknown), ordinary
/// style/exstyle, frame extents and measured insets (never mere position),
/// and overlay/visibility state. Offered only when this snapshot differs
/// from the last offered sample for the lifetime; accepted only when the
/// completion's echoed snapshot equals the owner's current snapshot.
#[derive(Debug, Clone)]
pub(super) struct HintSample {
    pub(super) key: crate::native_guards::WindowKey,
    pub(super) token: String,
    pub(super) tag: String,
    pub(super) dpi_target: u32,
    pub(super) dpi_owner: u32,
    pub(super) style: Option<u32>,
    pub(super) exstyle: Option<u32>,
    pub(super) outer_size: (i32, i32),
    pub(super) visible_size: (i32, i32),
    pub(super) insets: FrameInsets,
    pub(super) maximized: bool,
    pub(super) fullscreen: bool,
    pub(super) minimized: bool,
    /// Native shown state at snapshot time (hidden/reveal/restore changes it).
    pub(super) shown: bool,
}

/// Sample equality ignores `shown`: a hide-only transition (visible to
/// hidden claim with otherwise identical snapshot) never re-queries,
/// while the owner treats a hidden-to-shown reveal as a change (see
/// `rows`) and re-offers. Every other field fences exactly.
impl PartialEq for HintSample {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.token == other.token
            && self.tag == other.tag
            && self.dpi_target == other.dpi_target
            && self.dpi_owner == other.dpi_owner
            && self.style == other.style
            && self.exstyle == other.exstyle
            && self.outer_size == other.outer_size
            && self.visible_size == other.visible_size
            && self.insets == other.insets
            && self.maximized == other.maximized
            && self.fullscreen == other.fullscreen
            && self.minimized == other.minimized
    }
}

impl Eq for HintSample {}

/// One bounded hint job for the worker transport: the owner snapshot the
/// native query must prove unchanged before and after the send, stamped
/// with the owner generation and the globally unique causal ticket it
/// was submitted under. `cancelled` is this accepted request's own
/// atomic flag: the transport checks it before invoking the responder
/// and the query rechecks it before any process open and again before
/// the send. Cancellation never deletes the job: it still terminates
/// in exactly one owner-visible completion carrying its ticket.
pub(super) struct HintRequest {
    pub(super) sample: HintSample,
    pub(super) generation: u64,
    pub(super) ticket: u64,
    pub(super) cancelled: Arc<AtomicBool>,
    /// Shared group-closed flag (N3): set by the transport `Drop`
    /// before any worker exits, so a detached worker still inside
    /// `query_hint` stops before `HeldProcess::open` and again before
    /// the send instead of issuing native work after the loop ended.
    /// `None` until the transport submits the request (no dummy
    /// allocation for retained owner-side work); `Some(shared)` after.
    pub(super) closed: Option<Arc<AtomicBool>>,
}

impl Clone for HintRequest {
    fn clone(&self) -> Self {
        Self {
            sample: self.sample.clone(),
            generation: self.generation,
            ticket: self.ticket,
            cancelled: Arc::clone(&self.cancelled),
            closed: self.closed.clone(),
        }
    }
}

impl std::fmt::Debug for HintRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HintRequest")
            .field("sample", &self.sample)
            .field("generation", &self.generation)
            .field("ticket", &self.ticket)
            .finish_non_exhaustive()
    }
}

impl HintRequest {
    /// Owner-side constructor for retained work: allocates the causal
    /// ticket this submission will carry to its one terminal
    /// completion. Retries of the same request keep the same ticket.
    pub(super) fn new(sample: HintSample, generation: u64) -> Self {
        Self {
            sample,
            generation,
            ticket: next_hint_ticket(),
            cancelled: Arc::new(AtomicBool::new(false)),
            closed: None,
        }
    }
}

/// One finished hint job: the echoed snapshot plus the converted hints
/// (`WindowSizeHints::none()` unless `HintOutcome::Hint`), stamped with
/// the submitted generation and causal ticket. A `cancelled` terminal
/// carries no hints: it exists only so the owner can retire the
/// ticket's in-flight slot and dispatch coalesced latest work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HintResult {
    pub(super) sample: HintSample,
    pub(super) hints: WindowSizeHints,
    pub(super) outcome: HintOutcome,
    pub(super) generation: u64,
    pub(super) ticket: u64,
    pub(super) cancelled: bool,
}

impl HintResult {
    fn unproven(sample: HintSample, outcome: HintOutcome, generation: u64, ticket: u64) -> Self {
        Self {
            sample,
            hints: WindowSizeHints::none(),
            outcome,
            generation,
            ticket,
            cancelled: false,
        }
    }

    pub(super) fn cancelled_terminal(sample: HintSample, generation: u64, ticket: u64) -> Self {
        Self {
            sample,
            hints: WindowSizeHints::none(),
            outcome: HintOutcome::Invalid,
            generation,
            ticket,
            cancelled: true,
        }
    }
}

/// Live fullscreen verdict for the hint lanes: `Some(true)` fullscreen,
/// `Some(false)` proven non-fullscreen, `None` unreadable. Anything but
/// proven non-fullscreen refuses hint work (uncertainty alone is left
/// alone). The maximized bit is deliberately not consulted. Re-reads the
/// captionless style bit plus full-monitor containment against the
/// window's nearest monitor `rcMonitor`, through the one portable
/// predicate observation uses.
///
/// Test seam: scripted verdicts stand in for native reads; unscripted
/// fake HWNDs read `None` (refuse) rather than falling through to native.
pub(super) fn live_fullscreen_verdict(hwnd_u64: u64) -> Option<bool> {
    #[cfg(test)]
    if let Some(scripted) = super::pending_seams::live_fullscreen_scripted(hwnd_u64) {
        return scripted;
    }
    if hwnd_u64 == 0 || !crate::ffi::is_window(hwnd_u64) {
        return None;
    }
    let style = crate::ffi::window_style_checked(hwnd_u64)?;
    let captionless = style & WS_CAPTION == 0;
    if !captionless {
        return Some(false);
    }
    let full_raw = crate::ffi::monitor_full_for_window(hwnd_u64)?;
    let full = rect_from_win(full_raw)?;
    let visible_raw = crate::ffi::extended_frame_bounds(hwnd_u64)?;
    let visible = rect_from_win(visible_raw)?;
    if !tiler_core::bounds::valid_carried_rect(visible.x, visible.y, visible.w, visible.h) {
        return None;
    }
    Some(crate::tiling::is_borderless_fullscreen(
        true,
        visible,
        &[full],
    ))
}

/// Whether hint work must refuse: anything but proven non-fullscreen.
pub(super) fn live_fullscreen_refuses_hint_query(hwnd_u64: u64) -> bool {
    live_fullscreen_verdict(hwnd_u64) != Some(false)
}

/// Fresh native reads must still describe `sample` exactly (target DPI,
/// style/exstyle, frame sizes, measured insets). Returns the fresh
/// insets on match; `None` on any mismatch or unreadable read. Position
/// is never compared: a pure move is not a hint change.
fn fresh_sample_insets(hwnd_u64: u64, sample: &HintSample) -> Option<FrameInsets> {
    // Missing reads never count as matched proof: zero target DPI or an
    // unreadable style/exstyle refuses the sample instead of comparing
    // `None == None` on a dead or unreadable window.
    let fresh_dpi = crate::ffi::dpi_for_window(hwnd_u64);
    if sample.dpi_target == 0 || fresh_dpi == 0 || fresh_dpi != sample.dpi_target {
        return None;
    }
    let style = sample.style?;
    let exstyle = sample.exstyle?;
    // WS_VISIBLE is masked from the fingerprint on both sides: a pure
    // hide/show flip never trips style proof (the owner's shown-state
    // rules still fence reveal refreshes separately).
    let fresh_style = crate::ffi::window_style_checked(hwnd_u64).map(|s| s & !WS_VISIBLE);
    if fresh_style != Some(style & !WS_VISIBLE)
        || crate::ffi::window_exstyle_checked(hwnd_u64) != Some(exstyle)
    {
        return None;
    }
    let outer = rect_from_win(crate::ffi::window_rect(hwnd_u64)?)?;
    let visible = rect_from_win(crate::ffi::extended_frame_bounds(hwnd_u64)?)?;
    if !tiler_core::bounds::valid_carried_rect(visible.x, visible.y, visible.w, visible.h) {
        return None;
    }
    if (outer.w, outer.h) != sample.outer_size || (visible.w, visible.h) != sample.visible_size {
        return None;
    }
    let insets = FrameInsets::measure(outer, visible);
    if insets != sample.insets {
        return None;
    }
    Some(insets)
}

/// Run one hint job off the owner thread: PMv2 physical pixels via a
/// correctly seeded `MINMAXINFO` (seeded maximums stripped, never app
/// evidence), `SMTO_ABORTIFHUNG` bounded at [`MIN_HINT_TIMEOUT_MS`].
/// Exact key/tag proof runs before and after the send (fresh PID, held
/// process creation, fresh lifetime tag), with a fullscreen/uncertainty
/// re-read before `HeldProcess::open` and again immediately before the
/// send. Any drift answers `Invalid` (unproven) without trusting the
/// queried struct. No geometry, style, or resizeable inference.
pub(super) fn query_hint(request: HintRequest) -> HintResult {
    let HintRequest {
        sample,
        generation,
        ticket,
        cancelled,
        closed,
    } = request;
    let hwnd_u64 = sample.key.hwnd;
    if hwnd_u64 == 0 {
        return HintResult::unproven(sample, HintOutcome::Invalid, generation, ticket);
    }
    // Cancellation and group-closed first (pure atomic reads, before
    // any native probe): superseded or torn-down work never opens the
    // owner process or issues the send. The transport drops a closed
    // result on landing (closed group never signals), preserving the
    // ordinary cancellation terminal path.
    if cancelled.load(Ordering::SeqCst) {
        return HintResult::cancelled_terminal(sample, generation, ticket);
    }
    if closed
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::SeqCst))
    {
        return HintResult::cancelled_terminal(sample, generation, ticket);
    }
    // No fixture seam runs on worker threads: the injected-hint and
    // scripted-fullscreen stores are owner-thread TLS, empty here by
    // construction. Offline synthetic proof lives on the owner fixture
    // path in `rows` instead; this lane is native-only.
    if !crate::ffi::is_window(hwnd_u64) {
        return HintResult::unproven(sample, HintOutcome::Invalid, generation, ticket);
    }
    // Before-proof, in fence order: fresh PID, fullscreen re-read (before
    // any process open), held creation, fresh lifetime tag, sample match.
    let live_pid = crate::ffi::window_pid(hwnd_u64);
    if live_pid == 0 || live_pid != sample.key.pid {
        return HintResult::unproven(sample, HintOutcome::Invalid, generation, ticket);
    }
    if live_fullscreen_refuses_hint_query(hwnd_u64) {
        return HintResult::unproven(sample, HintOutcome::Invalid, generation, ticket);
    }
    // Second closed check immediately before the process open (the
    // first runs before the PID/fullscreen reads): teardown landing
    // mid-proof must not open the owner process.
    if closed
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::SeqCst))
    {
        return HintResult::cancelled_terminal(sample, generation, ticket);
    }
    let held = match HeldProcess::open(live_pid) {
        Ok(held) => held,
        Err(_) => return HintResult::unproven(sample, HintOutcome::Invalid, generation, ticket),
    };
    let proof =
        |held: &HeldProcess, sample: &HintSample, insets: &mut Option<FrameInsets>| -> bool {
            let Ok(live) = held.identity() else {
                return false;
            };
            if !crate::native_guards::member_matches(
                &sample.key,
                sample.key.hwnd,
                live.pid,
                &live.process_creation,
            ) {
                return false;
            }
            let live_tag = crate::product_hide::sys::read_member_tag(sample.key.hwnd);
            if !crate::native_guards::visible_lifetime_ok(&sample.tag, live_tag.as_deref()) {
                return false;
            }
            *insets = fresh_sample_insets(sample.key.hwnd, sample);
            insets.is_some()
        };
    let mut insets = None;
    if !proof(&held, &sample, &mut insets) {
        return HintResult::unproven(sample, HintOutcome::Invalid, generation, ticket);
    }
    // Decisive rechecks immediately before the native send: superseded
    // work stops here, and anything but proven non-fullscreen refuses.
    if cancelled.load(Ordering::SeqCst) {
        return HintResult::cancelled_terminal(sample, generation, ticket);
    }
    if closed
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::SeqCst))
    {
        return HintResult::cancelled_terminal(sample, generation, ticket);
    }
    if live_fullscreen_refuses_hint_query(hwnd_u64) {
        return HintResult::unproven(sample, HintOutcome::Invalid, generation, ticket);
    }
    // Single seeding at the sampled target DPI (proof above already
    // matched it fresh): the query struct and the strip comparison
    // share this one seed, never an independently re-sampled DPI.
    let seed = crate::ffi::seed_minmax_info(sample.dpi_target);
    let seed_max = (seed.ptMaxTrackSize.x, seed.ptMaxTrackSize.y);
    let query = crate::ffi::query_minmax(hwnd_u64, MIN_HINT_TIMEOUT_MS, seed);
    // Error code was captured by the ffi wrapper immediately after the
    // send; nothing interleaves between the call and that capture.
    let send_outcome = if !query.sent {
        if query.error == ERROR_TIMEOUT {
            HintOutcome::Timeout
        } else {
            HintOutcome::Failed
        }
    } else {
        HintOutcome::Hint
    };
    // After-proof: same held creation, fresh PID/tag, matching sample.
    // Drift discards even a completed send's struct.
    let mut after_insets = None;
    if crate::ffi::window_pid(hwnd_u64) != sample.key.pid
        || live_fullscreen_refuses_hint_query(hwnd_u64)
        || !proof(&held, &sample, &mut after_insets)
    {
        return HintResult::unproven(sample, HintOutcome::Invalid, generation, ticket);
    }
    if send_outcome != HintOutcome::Hint {
        return HintResult::unproven(sample, send_outcome, generation, ticket);
    }
    let info = query.info;
    let min_track = Some((info.ptMinTrackSize.x, info.ptMinTrackSize.y));
    let live_max = (info.ptMaxTrackSize.x, info.ptMaxTrackSize.y);
    let max_track = if live_max == seed_max {
        None
    } else {
        Some(live_max)
    };
    let hints =
        crate::tiling::hints_from_outer(min_track, max_track, after_insets.unwrap_or_default());
    if hints.is_empty() {
        HintResult::unproven(sample, HintOutcome::NoHint, generation, ticket)
    } else {
        HintResult {
            sample,
            hints,
            outcome: HintOutcome::Hint,
            generation,
            ticket,
            cancelled: false,
        }
    }
}

#[cfg(test)]
mod gate_tests {
    use super::{
        HintRequest, MIN_HINT_TIMEOUT_MS, live_fullscreen_refuses_hint_query,
        live_fullscreen_verdict, query_hint,
    };
    use crate::tiling_sys::pending_seams::inject_live_fullscreen;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, atomic::AtomicBool};

    fn fake_request(hwnd: u64) -> HintRequest {
        HintRequest::new(
            super::HintSample {
                key: crate::native_guards::WindowKey {
                    hwnd,
                    pid: 4242,
                    creation: "proc-closed".to_owned(),
                },
                token: "w-closed".to_owned(),
                tag: "tag-closed".to_owned(),
                dpi_target: 96,
                dpi_owner: 96,
                style: Some(0x16cf_0000),
                exstyle: Some(0),
                outer_size: (800, 600),
                visible_size: (800, 600),
                insets: crate::tiling::FrameInsets::default(),
                maximized: false,
                fullscreen: false,
                minimized: false,
                shown: true,
            },
            7,
        )
    }

    #[test]
    fn off_owner_timeout_is_bounded_in_the_asked_range() {
        assert!(
            (50..=100).contains(&MIN_HINT_TIMEOUT_MS),
            "SMTO_ABORTIFHUNG bound {MIN_HINT_TIMEOUT_MS} ms must stay in [50, 100]"
        );
    }

    #[test]
    fn closed_group_stops_query_before_any_native_probe() {
        // N3: teardown sets the shared closed atomic; a detached worker
        // still inside `query_hint` must answer a cancelled terminal
        // before any process open/send. The fake HWND would otherwise
        // fail the window probe as Invalid, so a cancelled answer
        // proves the closed check ran first.
        let mut request = fake_request(601_900);
        request.closed = Some(Arc::new(AtomicBool::new(true)));
        let result = query_hint(request);
        assert!(result.cancelled, "closed group cancels before probing");
        assert_eq!(result.generation, 7);
        // Ordinary per-ticket cancellation still wins the same way.
        let request = fake_request(601_901);
        request.cancelled.store(true, Ordering::SeqCst);
        assert!(query_hint(request).cancelled);
    }

    #[test]
    fn verdict_refuses_fullscreen_unreadable_and_allows_proven_plain() {
        // Direct `is_borderless_fullscreen` behavior the live gate reuses:
        // full-monitor containment refuses even with the maximized bit
        // carried by the window; a captioned maximized frame (smaller
        // than the monitor) proves plain and queries. Unreadable
        // verdicts refuse (Gaming leaves uncertainty alone).
        let full = tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let maximized = tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        };
        assert!(
            crate::tiling::is_borderless_fullscreen(true, full, &[full]),
            "captionless full-monitor frame is fullscreen"
        );
        assert!(
            !crate::tiling::is_borderless_fullscreen(true, maximized, &[full]),
            "captionless work-area maximized frame is not fullscreen"
        );
        inject_live_fullscreen(601_001, Some(true));
        inject_live_fullscreen(601_002, Some(false));
        inject_live_fullscreen(601_003, None);
        assert_eq!(live_fullscreen_verdict(601_001), Some(true));
        assert_eq!(live_fullscreen_verdict(601_002), Some(false));
        assert_eq!(live_fullscreen_verdict(601_003), None);
        assert!(
            live_fullscreen_refuses_hint_query(601_001),
            "fullscreen refuses"
        );
        assert!(
            !live_fullscreen_refuses_hint_query(601_002),
            "proven plain queries"
        );
        assert!(
            live_fullscreen_refuses_hint_query(601_003),
            "unreadable refuses"
        );
        crate::tiling_sys::pending_seams::clear_pending_seams();
    }
}
