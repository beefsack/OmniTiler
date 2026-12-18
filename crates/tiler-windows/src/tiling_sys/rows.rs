#![forbid(unsafe_code)]
use super::*;

/// Drop float runtime state whose membership is gone. No writes, no ledger;
/// the next tick re-derives float rows from the canonical intent snapshot.
/// Classification intent lives in the window's own packed slot and is never
/// pruned here: only the runtime maps, and the snapshot refresh re-reads the
/// slot for every surviving member.
pub(super) fn prune_float_state(state: &mut TileLoop) {
    state
        .float_rects
        .retain(|token, _| state.member_tokens.values().any(|live| live == token));
    // Fixed-size admission lanes are membership-bound like the float lanes:
    // automatic origins never outlive their live client, and overlay
    // snapshots never outlive their token. Intent markers (window
    // properties) die with the window and are never pruned here.
    state
        .fixed_auto_seen
        .retain(|key| state.member_tokens.contains_key(key));
    state
        .born_first_exit
        .retain(|key| state.member_tokens.contains_key(key));
    // Departing entries cancel their tickets before removal.
    let departing: Vec<crate::native_guards::WindowKey> = state
        .hint_entries
        .keys()
        .filter(|key| !state.member_tokens.contains_key(*key))
        .cloned()
        .collect();
    for key in departing {
        if let Some(entry) = state.hint_entries.get(&key)
            && let Some(ticket) = &entry.inflight
        {
            ticket.cancel();
        }
    }
    state
        .hint_entries
        .retain(|key, _| state.member_tokens.contains_key(key));
    state
        .hint_pending
        .retain(|key, _| state.member_tokens.contains_key(key));
    state
        .diag_pending
        .retain(|token, _| state.member_tokens.values().any(|live| live == token));
    state
        .diag_emitted
        .retain(|token, _| state.member_tokens.values().any(|live| live == token));
    state
        .diag_class
        .retain(|token, _| state.member_tokens.values().any(|live| live == token));
    state
        .overlay_now
        .retain(|token, _| state.member_tokens.values().any(|live| live == token));
}

/// Drop every runtime table for one dead member: tokens, rects, bands, sticky,
/// born hold, identity, tags, hints, and workspace membership. No writes,
/// no ledger.
/// Classification markers (window properties) die with the window and are
/// never pruned here: only the runtime maps.
pub(super) fn drop_member_state(state: &mut TileLoop, key: &crate::native_guards::WindowKey) {
    if let Some(token) = state.member_tokens.remove(key) {
        state.member_rects.remove(&token);
        state.float_rects.remove(&token);
        state.hint_logged.remove(&token);
        drop_diag_sample(state, &token);
        drop_visibility_sample(state, &token);
        state.overlay_now.remove(&token);
    }
    if state.restore_wake.as_ref().is_some_and(|w| w.key == *key) {
        state.restore_wake = None;
    }
    state.born_first_exit.remove(key);
    state.born_fullscreen.remove(key);
    state.fixed_auto_seen.remove(key);

    // The canonical intent snapshot never outlives membership: the next
    // tick's refresh would prune it anyway, and keeping it here means no
    // stale sticky/float/tile classification survives a same-tick drop or
    // a same-process reuse rebind. The packed slot itself is untouched
    // (properties die with the window; a surviving tag re-reads it).
    state.intent_snapshot.remove(key);
    state.member_identity.remove(key);
    state.member_tags.remove(key);
    // Exact-lifetime retirement cancels the in-flight ticket: its
    // causal terminal still lands worker-side, but the entry is gone,
    // so it can only retire its own (already dropped) slot.
    if let Some(entry) = state.hint_entries.remove(key)
        && let Some(ticket) = &entry.inflight
    {
        ticket.cancel();
    }
    state.hint_pending.remove(key);
    state.fixed_birth_candidates.remove(key);
    state.forget_member(key);
}

/// One bound member's current owner snapshot plus whether this lane may
/// offer it to the worker now. Fullscreen and minimized snapshots still
/// build (merge fences against them) but never offer.
pub(super) struct LaneSample {
    pub(super) offered_now: bool,
    pub(super) sample: HintSample,
}

/// First retry delay after an unproven failure; doubles per consecutive
/// failure up to the cap. Bounded-backoff recovery exists only so a
/// startup-busy or transiently hung newcomer (or a DPI-changed member
/// whose hints were invalidated) recovers once it responds, without
/// polling a settled workspace: the deadline is armed solely while an
/// eligible lane is unproven and exposed via [`hint_retry_at`].
const HINT_RETRY_BASE: Duration = Duration::from_millis(250);
const HINT_RETRY_CAP: Duration = Duration::from_secs(5);

/// Capped exponential backoff for the `attempts`-th consecutive unproven
/// failure (0-based failure index): 250ms, 500ms, 1s, 2s, then 5s.
fn hint_retry_delay(attempts: u32) -> Duration {
    let shift = attempts.min(5);
    HINT_RETRY_BASE
        .checked_mul(1u32 << shift)
        .map(|delay| delay.min(HINT_RETRY_CAP))
        .unwrap_or(HINT_RETRY_CAP)
}

/// Whether a hidden lane must refuse a hint submission, reusing the
/// style/frame its sample already carries instead of a fresh full-frame
/// read. Captioned style proves non-fullscreen on its own (the live
/// verdict's early-out, zero extra reads); captionless or unreadable
/// style on a real window still needs the live containment verdict
/// (anything but proven non-fullscreen refuses, mirroring `query_hint`).
/// Offline synthetic HWNDs have no native source: unscripted lanes keep
/// their cached snapshot verdict (eligible), while a scripted verdict
/// stands in for the live read.
fn live_refuses_submission(hwnd: u64, style: Option<u32>) -> bool {
    #[cfg(test)]
    {
        if let Some(scripted) = super::pending_seams::live_fullscreen_scripted(hwnd) {
            return scripted != Some(false);
        }
        if !crate::ffi::is_window(hwnd) {
            return false;
        }
    }
    #[cfg(not(test))]
    if !crate::ffi::is_window(hwnd) {
        return true;
    }
    if style.is_some_and(|value| value & WS_CAPTION != 0) {
        return false;
    }
    super::minmax::live_fullscreen_verdict(hwnd) != Some(false)
}

/// Owner output DPI for a frame: the `MonitorArea` whose device the frame
/// affines to. `0` when no area observes the output (provisional narrow
/// unknown: the effective-DPI fence then rides the target DPI alone).
fn owner_dpi_for(areas: &[MonitorArea], frame: &Rect) -> u32 {
    if areas.is_empty() {
        return 0;
    }
    let device = output_for_rect(areas, frame);
    areas
        .iter()
        .find(|area| area.device == device)
        .map(|area| area.dpi)
        .unwrap_or(0)
}

fn window_dpi(hwnd: u64) -> u32 {
    #[cfg(test)]
    if let Some(scripted) = super::pending_seams::window_dpi_scripted(hwnd) {
        return scripted;
    }
    #[cfg(test)]
    if !crate::ffi::is_window(hwnd) {
        return 0;
    }
    crate::ffi::dpi_for_window(hwnd)
}

fn monitor_full(hwnd: u64) -> Option<Rect> {
    #[cfg(test)]
    if let Some(scripted) = super::pending_seams::monitor_full_scripted(hwnd) {
        return scripted;
    }
    #[cfg(test)]
    if !crate::ffi::is_window(hwnd) {
        return None;
    }
    crate::ffi::monitor_full_for_window(hwnd).and_then(rect_from_win)
}

/// Live-monitor owner DPI for a frameless retained row: nearest-monitor
/// bounds exact-match a current area. Unproven = `0` (fence fails closed).
fn live_monitor_owner_dpi(areas: &[MonitorArea], hwnd: u64) -> u32 {
    let Some(full) = monitor_full(hwnd) else {
        return 0;
    };
    areas
        .iter()
        .find(|area| area.full == full)
        .map(|area| area.dpi)
        .unwrap_or(0)
}

fn admitted_tag<'a>(state: &'a TileLoop, key: &crate::native_guards::WindowKey) -> Option<&'a str> {
    let tag = state.member_tags.get(key)?;
    (!tag.is_empty()).then_some(tag.as_str())
}

fn base_sample(
    state: &TileLoop,
    key: &crate::native_guards::WindowKey,
    token: &str,
    areas: &[MonitorArea],
    frame: &Rect,
) -> Option<HintSample> {
    base_sample_with_tag(admitted_tag(state, key)?, key, token, areas, frame)
}

fn base_sample_with_tag(
    tag: &str,
    key: &crate::native_guards::WindowKey,
    token: &str,
    areas: &[MonitorArea],
    frame: &Rect,
) -> Option<HintSample> {
    let _cost_span = super::trace::cost_span(super::trace::CostBucket::LaneBase);
    Some(HintSample {
        key: key.clone(),
        token: token.to_owned(),
        tag: tag.to_owned(),
        dpi_target: window_dpi(key.hwnd),
        dpi_owner: owner_dpi_for(areas, frame),
        // WS_VISIBLE masked out of the fingerprint: pure hide/show
        // flips never advance the generation or re-query; the shown
        // state itself still fences reveal refreshes in refresh.
        style: crate::ffi::window_style_checked(key.hwnd).map(|style| style & !WS_VISIBLE),
        exstyle: crate::ffi::window_exstyle_checked(key.hwnd),
        outer_size: (0, 0),
        visible_size: (0, 0),
        insets: FrameInsets::default(),
        maximized: false,
        fullscreen: false,
        minimized: false,
        shown: false,
    })
}

/// (visible rect, outer size, frame insets); visible size re-derives
/// from the rect so position and extents never diverge.
type LaneFrameSample = (Rect, (i32, i32), FrameInsets);

fn lane_frame(
    _state: &TileLoop,
    key: &crate::native_guards::WindowKey,
    _token: &str,
    _fallback: Option<Rect>,
) -> Option<LaneFrameSample> {
    let _cost_span = super::trace::cost_span(super::trace::CostBucket::LaneFrame);
    #[cfg(test)]
    let pair = match super::pending_seams::lane_frame_scripted(key.hwnd) {
        Some(Some(pair)) => Some(pair),
        Some(None) => None,
        None => match (
            crate::ffi::window_rect(key.hwnd),
            crate::ffi::extended_frame_bounds(key.hwnd),
        ) {
            (Some(outer), Some(visible)) => Some((outer, visible)),
            _ => None,
        },
    };
    #[cfg(not(test))]
    let pair = match (
        crate::ffi::window_rect(key.hwnd),
        crate::ffi::extended_frame_bounds(key.hwnd),
    ) {
        (Some(outer), Some(visible)) => Some((outer, visible)),
        _ => None,
    };
    if let Some((outer_raw, visible_raw)) = pair
        && let (Some(outer), Some(visible)) = (rect_from_win(outer_raw), rect_from_win(visible_raw))
        && tiler_core::bounds::valid_carried_rect(visible.x, visible.y, visible.w, visible.h)
    {
        return Some((
            visible,
            (outer.w, outer.h),
            FrameInsets::measure(outer, visible),
        ));
    }
    #[cfg(test)]
    if super::pending_seams::lane_frame_scripted(key.hwnd).is_none()
        && !crate::ffi::is_window(key.hwnd)
    {
        let rect = _fallback
            .or_else(|| _state.member_rects.get(_token).copied())
            .or_else(|| _state.float_rects.get(_token).copied())?;
        return Some((rect, (rect.w, rect.h), FrameInsets::default()));
    }
    None
}

/// Current owner snapshots for every bound member in this tick's lanes,
/// first lane wins per key (observed, then hidden claim, then retained).
/// Lane eligibility mirrors the retired synchronous producer plus the
/// Step 1 fullscreen fences, now expressed as offer gates instead of
/// inline queries: fullscreen/minimized/uncertain lanes build a snapshot
/// for the merge fence but never offer one.
pub(super) fn current_lane_samples(
    state: &TileLoop,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
) -> HashMap<crate::native_guards::WindowKey, LaneSample> {
    let _cost_span = super::trace::cost_span(super::trace::CostBucket::Lane);
    let mut lanes: HashMap<crate::native_guards::WindowKey, LaneSample> = HashMap::new();
    for window in observed {
        let key = crate::native_guards::WindowKey {
            hwnd: window.hwnd,
            pid: window.identity.pid,
            creation: window.identity.process_creation.clone(),
        };
        let Some(bound) = state.member_tokens.get(&key) else {
            continue;
        };
        if *bound != window.token {
            continue;
        }
        let Some(mut sample) = base_sample(state, &key, bound, areas, &window.visible) else {
            continue;
        };
        sample.outer_size = (window.outer.w, window.outer.h);
        sample.visible_size = (window.visible.w, window.visible.h);
        sample.insets = window.insets;
        sample.maximized = window.facts.maximized;
        sample.fullscreen = window.facts.captionless_fullscreen;
        sample.minimized = window.facts.minimized;
        sample.shown = window.facts.visible;
        let offered_now = !window.facts.captionless_fullscreen;
        lanes.entry(key).or_insert(LaneSample {
            sample,
            offered_now,
        });
    }
    for (key, record) in &state.hidden_claims {
        if lanes.contains_key(key) {
            continue;
        }
        let Some(bound) = state.member_tokens.get(key) else {
            continue;
        };
        let minimized =
            record.iconic || record.claim.show.minimized || state.minimized_omitted.contains(key);
        let retained_fullscreen = retained
            .iter()
            .any(|row| row.key == *key && row.token == *bound && row.fullscreen);
        let born = state.born_fullscreen.contains(key);
        let Some(tag) = admitted_tag(state, key) else {
            continue;
        };
        let Some((visible_rect, outer_size, insets)) = lane_frame(state, key, bound, None) else {
            continue;
        };
        let Some(mut sample) = base_sample_with_tag(tag, key, bound, areas, &visible_rect) else {
            continue;
        };
        sample.outer_size = outer_size;
        sample.visible_size = (visible_rect.w, visible_rect.h);
        sample.insets = insets;
        sample.maximized = crate::ffi::is_zoomed(key.hwnd);
        sample.fullscreen = born || retained_fullscreen;
        sample.minimized = minimized;
        sample.shown = false;
        // N1: a hidden ordinary fullscreen window (hidden by workspace
        // switch, so neither born nor retained) still reads live-
        // fullscreen/unreadable; refuse submission on that verdict
        // alone instead of submitting a worker job `query_hint` would
        // immediately reject. Already-ineligible lanes (minimized,
        // born, retained-fullscreen) short-circuit: no live read runs
        // for them at all. The snapshot still builds beside it.
        let live_refuses = if minimized || born || retained_fullscreen {
            false
        } else {
            live_refuses_submission(key.hwnd, sample.style)
        };
        let offered_now = !minimized && !born && !retained_fullscreen && !live_refuses;
        lanes.entry(key.clone()).or_insert(LaneSample {
            sample,
            offered_now,
        });
    }
    for row in retained {
        let key = &row.key;
        if lanes.contains_key(key) {
            continue;
        }
        let Some(bound) = state.member_tokens.get(key) else {
            continue;
        };
        if *bound != row.token {
            continue;
        }
        let owned = state.hidden_claims.contains_key(key);
        if owned {
            continue;
        }
        let Some(tag) = admitted_tag(state, key) else {
            continue;
        };
        let Some((visible_rect, outer_size, insets)) = lane_frame(state, key, bound, row.rect)
        else {
            continue;
        };
        let Some(mut sample) = base_sample_with_tag(tag, key, bound, areas, &visible_rect) else {
            continue;
        };
        let first_exit = state.born_first_exit.contains(key);
        sample.outer_size = outer_size;
        sample.visible_size = (visible_rect.w, visible_rect.h);
        sample.insets = insets;
        sample.maximized = row.maximized;
        sample.fullscreen = row.fullscreen;
        sample.minimized = state.minimized_omitted.contains(key);
        sample.shown = true;
        let offered_now = !row.fullscreen && (first_exit || row.maximized);
        lanes.entry(key.clone()).or_insert(LaneSample {
            sample,
            offered_now,
        });
    }
    lanes
}

/// Resolve the D4 automatic fixed latch on one worker-proven hint under
/// the live predicate plus the canonical tile override, before the tick's
/// capture publishes it. Eligibility is the exact slotless-max birth
/// recorded at admission (`fixed_birth_candidates`), never a frame-table
/// guess: `snapshot_frames` may already have seated a tile rect before
/// this merge. The first proven result (Hint or NoHint) consumes the
/// candidacy either way; the canonical tile override (intent snapshot,
/// refreshed this tick) and the current predicate decide the latch.
fn resolve_fixed_latch(state: &mut TileLoop, sample: &HintSample, hints: WindowSizeHints) {
    let key = &sample.key;
    if !state.fixed_birth_candidates.remove(key) {
        return;
    }
    if state.fixed_auto_seen.contains(key) || state.tile_override_of(key) {
        return;
    }
    if state.born_fullscreen.contains(key) || !sample.maximized || sample.fullscreen {
        return;
    }
    if !tiler_core::size_hints::is_fixed_size_with(
        hints,
        fixed_predicate_for(state.settings_live.as_ref()),
    ) {
        return;
    }
    state.fixed_auto_seen.insert(key.clone());
    log_json_at(
        &state.log_path.clone(),
        serde_json::json!({
            "event": "maximize-admitted-slotless",
            "window": sample.token,
            "outcome": "fixed-float",
        }),
    );
}

/// Earliest armed unproven-retry deadline across all entries, if any.
/// The owner wait arms strictly from `Some(..)`; `None` means every lane
/// is proven or ineligible (zero idle timers). Armed only by an accepted
/// Timeout/Failed/Invalid on an unproven entry in `apply_hint_results`.
pub(super) fn hint_retry_at(state: &TileLoop) -> Option<Instant> {
    state
        .hint_entries
        .values()
        .filter(|entry| entry.proven.is_none())
        .filter_map(|entry| entry.retry_at)
        .min()
}

/// Ensure the scheduling entry for one lane sample exists (identity
/// current, generation sample seated on first sight). Shared by the
/// refresh pre-merge pass and fabricated-result tests.
pub(super) fn ensure_hint_entry<'s>(
    state: &'s mut TileLoop,
    sample: &HintSample,
) -> &'s mut HintEntry {
    let entry = state
        .hint_entries
        .entry(sample.key.clone())
        .or_insert_with(|| HintEntry::new(sample.token.clone(), sample.tag.clone()));
    if entry.token != sample.token || entry.tag != sample.tag {
        entry.reset_identity(sample.token.clone(), sample.tag.clone());
    }
    if entry.generation_sample.is_none() {
        entry.generation_sample = Some(sample.clone());
    }
    entry
}

/// Fresh PID/tag proof for one publishable completion, read live at
/// merge time rather than trusted from the owner cache: production
/// reads the native PID and lifetime tag through the test-aware seams
/// (which fall through to native reads for real windows). Offline
/// synthetic HWNDs take the injected branch: a scripted tag seam
/// fences when present, otherwise the lane equality below (key PID,
/// token, tag) is the fence, as no native source exists.
fn fresh_pid_tag_ok(sample: &HintSample) -> bool {
    let hwnd = sample.key.hwnd;
    let tag_ok = |live: Option<String>| {
        crate::native_guards::visible_lifetime_ok(&sample.tag, live.as_deref())
    };
    if crate::ffi::is_window(hwnd) {
        return super::pending_seams::live_window_pid(hwnd) == sample.key.pid
            && tag_ok(super::pending_seams::live_member_tag(hwnd));
    }
    #[cfg(test)]
    {
        match super::pending_seams::live_member_tag(hwnd) {
            Some(live) => tag_ok(Some(live)),
            None => true,
        }
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// Merge drained worker results against this tick's fresh owner
/// snapshots. Every accepted submission terminates in exactly one
/// completion carrying its causal ticket; a completion retires only
/// its own ticket's in-flight slot, never a newer slot, and publishes
/// only when it is the tracked submission, its generation is still
/// the entry's current generation, fresh PID/tag identity still
/// proves, the lane is currently eligible (never fullscreen), and
/// the echoed sample equals the fresh one (both DPIs, masked style,
/// frame sizes/insets, overlay state): ABA, tag-reused, destroyed,
/// fullscreen-now, and superseded completions are refused without
/// mutating newer cache or pending work. Cancelled terminals only
/// retire their ticket. `Hint` replaces last-good and resolves the
/// D4 latch; `NoHint` publishes proven empty; Timeout/Failed/Invalid
/// keep same-DPI last-good serving unchanged, and arm a capped-backoff
/// retry only while the entry is unproven (no last-good at the same
/// DPI), so a newcomer or DPI-changed window recovers instead of
/// wedging its workspace. Proof clears any armed retry.
/// Returns whether any result was accepted.
pub(super) fn apply_hint_results(
    state: &mut TileLoop,
    results: Vec<HintResult>,
    current: &HashMap<crate::native_guards::WindowKey, LaneSample>,
) -> bool {
    let mut accepted_any = false;
    for result in results {
        let sample = &result.sample;
        let key = &sample.key;
        let Some((entry_token, entry_tag, entry_generation, own_ticket, was_proven)) =
            state.hint_entries.get(key).map(|entry| {
                (
                    entry.token.clone(),
                    entry.tag.clone(),
                    entry.generation,
                    entry
                        .inflight
                        .as_ref()
                        .is_some_and(|ticket| ticket.id == result.ticket),
                    entry.proven.is_some(),
                )
            })
        else {
            continue;
        };
        // Retire only this completion's own causal ticket slot: a
        // stale terminal never clears a newer submission's slot.
        if own_ticket && let Some(entry) = state.hint_entries.get_mut(key) {
            entry.inflight = None;
        }
        // Cancelled terminals exist only to retire their ticket (and
        // thereby release coalesced latest work at schedule time).
        if result.cancelled {
            continue;
        }
        let bound_ok = state
            .member_tokens
            .get(key)
            .is_some_and(|bound| bound == &sample.token)
            && state
                .member_tags
                .get(key)
                .is_some_and(|tag| tag == &sample.tag && !tag.is_empty());
        if !bound_ok || !fresh_pid_tag_ok(sample) {
            if own_ticket {
                diag_identity_broke(state, &sample.token);
                // Drop only this completion's own identity slot: a
                // newer entry bound to a rebound lifetime (different
                // ticket) is never touched by a stale terminal.
                if entry_token == sample.token && entry_tag == sample.tag {
                    state.hint_entries.remove(key);
                    if state
                        .hint_pending
                        .get(key)
                        .is_some_and(|pending| pending.generation == result.generation)
                    {
                        state.hint_pending.remove(key);
                    }
                    state.hint_logged.remove(&sample.token);
                    state.fixed_birth_candidates.remove(key);
                }
            }
            continue;
        }
        // Stale generation: never mutate newer cache or pending work.
        if result.generation != entry_generation {
            continue;
        }
        let Some(lane) = current.get(key) else {
            continue;
        };
        // Dropped on fullscreen (and any ineligible lane): proven
        // last-good survives untouched, and the pre-merge generation
        // advance already retired `offered`, so an eligible exit
        // re-offers instead of stranding.
        if lane.sample.fullscreen || !lane.offered_now {
            continue;
        }
        if lane.sample != *sample {
            continue;
        }
        if entry_token != sample.token || entry_tag != sample.tag {
            continue;
        }
        // Publish only the tracked submission's own completion: an
        // untracked terminal (entry recreated for the same HWND with
        // a restarted generation) can never publish over it.
        if !own_ticket {
            continue;
        }
        {
            let entry = state
                .hint_entries
                .get_mut(key)
                .expect("entry snapshotted above");
            entry.offered = Some(sample.clone());
            match result.outcome {
                HintOutcome::Hint => {
                    entry.proven = Some(sample.clone());
                    entry.proven_hints = Some(result.hints);
                    entry.retry_at = None;
                    entry.retry_attempts = 0;
                }
                HintOutcome::NoHint => {
                    entry.proven = Some(sample.clone());
                    entry.proven_hints = Some(WindowSizeHints::none());
                    entry.retry_at = None;
                    entry.retry_attempts = 0;
                }
                HintOutcome::Timeout | HintOutcome::Failed | HintOutcome::Invalid => {
                    // Arm only while unproven. Merge runs after the
                    // refresh pre-pass already invalidated DPI-stale
                    // proven state (a DPI change also advances the
                    // generation, refusing stale completions), so
                    // `proven.is_none()` here is exactly "no same-DPI
                    // last-good serving"; proven entries stay terminal.
                    if entry.proven.is_none() {
                        let delay = hint_retry_delay(entry.retry_attempts);
                        entry.retry_at = Some(hint_now() + delay);
                        entry.retry_attempts = entry.retry_attempts.saturating_add(1);
                    }
                }
            }
        }
        if state
            .hint_pending
            .get(key)
            .is_some_and(|pending| pending.generation == result.generation)
        {
            state.hint_pending.remove(key);
        }
        match result.outcome {
            HintOutcome::Hint => {
                state.hint_logged.insert(sample.token.clone(), result.hints);
                resolve_fixed_latch(state, sample, result.hints);
                diag_identity_rebound(state, &sample.token);
            }
            HintOutcome::NoHint => {
                state
                    .hint_logged
                    .insert(sample.token.clone(), WindowSizeHints::none());
                // First proven result consumes any D4 candidacy.
                resolve_fixed_latch(state, sample, WindowSizeHints::none());
                diag_identity_rebound(state, &sample.token);
            }
            HintOutcome::Timeout | HintOutcome::Failed | HintOutcome::Invalid => {
                // Unproven: same-DPI last-good (if any) keeps serving;
                // the entry-level check above decided retry vs terminal.
                // A performed query over a lifetime-verified last-good
                // re-binds diag.
                if was_proven {
                    diag_identity_rebound(state, &sample.token);
                }
            }
        }
        accepted_any = true;
    }
    accepted_any
}

/// Event-driven hint scheduling for one tick (owner thread only):
/// build fresh snapshots, merge any drained completions against them,
/// invalidate proven hints immediately on effective-DPI or identity
/// change, then offer only admission/new-lifetime and proven
/// DPI/style/size/frame/reveal-restore snapshot changes. Saturation
/// rejects are retained owner-side (superseded retentions coalesce to
/// the newest sample, never submitted stale) and retried on the
/// completion wake's merge. Returns whether a completion was merged, so
/// a refused command turn can still enter an observation. Never waits,
/// never polls.
pub(super) fn refresh_world_hints(
    state: &mut TileLoop,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
) -> bool {
    let _cost_span = super::trace::cost_span(super::trace::CostBucket::Hints);
    let current = current_lane_samples(state, observed, retained, areas);
    // Generation maintenance BEFORE merge: every owner-observed sample
    // change (including missing/fullscreen/minimized lanes and A->B->A
    // returns) advances the generation and retires offered state,
    // cancelling superseded submitted work worker-side, so a stale
    // completion can never publish over newer state. A hide-only
    // `shown` flip adopts the fresh sample without advancing; a
    // reveal (hidden -> shown) advances like any other change.
    for lane in current.values() {
        let sample = &lane.sample;
        let key = &sample.key;
        let advance = {
            let entry = ensure_hint_entry(state, sample);
            match &entry.generation_sample {
                Some(gen_sample) if !gen_sample.shown && sample.shown && *gen_sample == *sample => {
                    true
                }
                Some(gen_sample) if *gen_sample == *sample => {
                    entry.generation_sample = Some(sample.clone());
                    false
                }
                Some(_) => true,
                None => false,
            }
        };
        if advance {
            let (inflight, generation) = {
                let entry = state
                    .hint_entries
                    .get_mut(key)
                    .expect("entry ensured above");
                entry.generation += 1;
                entry.generation_sample = Some(sample.clone());
                entry.offered = None;
                // Supersession retires any armed retry: the new sample
                // offers immediately on its own merits below.
                entry.retry_at = None;
                entry.retry_attempts = 0;
                (entry.inflight.clone(), entry.generation)
            };
            // Cancel by causal ticket only: the slot stays occupied
            // until that ticket's terminal completion retires it;
            // schedule coalesces the latest sample into pending.
            if let Some(ticket) = &inflight {
                ticket.cancel();
            }
            if state
                .hint_pending
                .get(key)
                .is_some_and(|pending| pending.generation != generation)
            {
                state.hint_pending.remove(key);
            }
        }
        // A non-maximized owner snapshot retires D4 birth candidacy.
        if !sample.maximized {
            state.fixed_birth_candidates.remove(key);
        }
    }
    // Missing lanes advance too (destroyed, cloaked out, lane lost):
    // their completions must never publish over later observations.
    // A missing full retained row (frame unreadable, so no lane built)
    // is the one exception for publication: proven same-DPI hints keep
    // publishing while the retained row still proves fullscreen with a
    // live token, since erasing them would hold the workspace for a
    // frame read that merely went unreadable this tick. The strict
    // owner-DPI fence still applies on this path (see below).
    let missing: Vec<crate::native_guards::WindowKey> = state
        .hint_entries
        .keys()
        .filter(|key| !current.contains_key(*key))
        .cloned()
        .collect();
    for key in missing {
        let (ticket, token, keep_published) = {
            let entry = state
                .hint_entries
                .get_mut(&key)
                .expect("key collected above");
            if entry.generation_sample.is_some() {
                entry.generation += 1;
                entry.generation_sample = None;
                entry.offered = None;
            }
            entry.retry_at = None;
            entry.retry_attempts = 0;
            // Strict fence on the keep path: target (live, target
            // only) first, then owner via row frame, else live-monitor
            // exact-match (unknown fails closed). No matching row
            // reads neither.
            let row_dpi_stale = entry.proven.as_ref().is_some_and(|proven| {
                let Some(row) = retained
                    .iter()
                    .find(|row| row.key == key && row.token == entry.token)
                else {
                    return false;
                };
                if proven.dpi_target != window_dpi(key.hwnd) {
                    return true;
                }
                match row.rect {
                    Some(frame) => {
                        let owner_now = owner_dpi_for(areas, &frame);
                        owner_now != 0 && proven.dpi_owner != owner_now
                    }
                    None => match live_monitor_owner_dpi(areas, key.hwnd) {
                        0 => true,
                        dpi => proven.dpi_owner != dpi,
                    },
                }
            });
            if row_dpi_stale {
                entry.proven = None;
                entry.proven_hints = None;
            }
            let keep_published = !row_dpi_stale
                && entry.proven.is_some()
                && retained
                    .iter()
                    .any(|row| row.key == key && row.token == entry.token && row.fullscreen);
            (entry.inflight.clone(), entry.token.clone(), keep_published)
        };
        if let Some(ticket) = &ticket {
            ticket.cancel();
        }
        // Unpublish while the lane is missing (except the fullscreen
        // retained proof above); the proven cache is kept, so a
        // same-DPI return republishes without poisoning.
        if !keep_published {
            state.hint_logged.remove(&token);
        }
    }
    let mut merged = false;
    if state
        .hint_worker
        .as_ref()
        .is_some_and(|worker| worker.has_results())
    {
        let results = state
            .hint_worker
            .as_mut()
            .expect("checked has_results above")
            .take_results();
        merged = apply_hint_results(state, results, &current);
    }
    // Lazy service creation (pager-icon precedent): first tick that
    // actually needs an offer or a retained retry spawns the group.
    let wants_worker = state.hint_worker.is_none()
        && (!state.hint_pending.is_empty()
            || current.values().any(|lane| {
                lane.offered_now
                    && state
                        .hint_entries
                        .get(&lane.sample.key)
                        .is_none_or(|entry| entry.offered.as_ref() != Some(&lane.sample))
                    // Offline synthetic lanes prove on the owner fixture
                    // path below and never need the worker group.
                    && (!cfg!(test) || crate::ffi::is_window(lane.sample.key.hwnd))
            }));
    if wants_worker {
        state.hint_worker = HintWorker::try_new();
    }
    for lane in current.values() {
        let sample = &lane.sample;
        let key = &sample.key;
        // Both-DPI invalidation: proven hints from a different target
        // or owner DPI never publish this tick, even while the
        // replacement query is still pending. Strict per brief: this
        // fires on fullscreen lanes too (same-DPI only survives).
        let dpi_stale = {
            let entry = ensure_hint_entry(state, sample);
            entry.proven.as_ref().is_some_and(|proven| {
                proven.dpi_target != sample.dpi_target || proven.dpi_owner != sample.dpi_owner
            })
        };
        if dpi_stale {
            let entry = state
                .hint_entries
                .get_mut(key)
                .expect("entry ensured above");
            entry.proven = None;
            entry.proven_hints = None;
            // DPI-invalidated entries become unproven: any stale retry
            // state from the old lifetime view retires, and the
            // replacement failure below re-arms from scratch.
            entry.retry_at = None;
            entry.retry_attempts = 0;
            state.hint_logged.remove(&sample.token);
        }
        #[cfg(test)]
        let mut proven_hints = None;
        // Unchanged-capture guard: an already-proven identical sample
        // is not re-proven (or re-cloned into the entry) every tick.
        #[cfg(test)]
        let already_proven = state.hint_entries.get(key).is_some_and(|entry| {
            entry.offered.as_ref() == Some(sample) && entry.proven.as_ref() == Some(sample)
        });
        #[cfg(test)]
        if !already_proven
            && !crate::ffi::is_window(sample.key.hwnd)
            && lane.offered_now
            && !state
                .hint_worker
                .as_ref()
                .is_some_and(|worker| worker.is_injected())
        {
            // Owner fixture path (offline tests only): synthetic HWNDs
            // have no native constraint source, so Step 1's synchronous
            // truthful proof is restored here on the owner thread for
            // unrelated fixtures. Injected-responder workers bypass it
            // and keep driving real async hold/merge regressions.
            let (hints, outcome) = super::hints::test_hint_for(sample.key.hwnd)
                .unwrap_or((WindowSizeHints::none(), HintOutcome::NoHint));
            let proven_now = {
                let entry = state
                    .hint_entries
                    .get_mut(key)
                    .expect("entry ensured above");
                entry.offered = Some(sample.clone());
                match outcome {
                    HintOutcome::Hint => {
                        entry.proven = Some(sample.clone());
                        entry.proven_hints = Some(hints);
                        Some(hints)
                    }
                    HintOutcome::NoHint => {
                        entry.proven = Some(sample.clone());
                        entry.proven_hints = Some(WindowSizeHints::none());
                        Some(WindowSizeHints::none())
                    }
                    HintOutcome::Timeout | HintOutcome::Failed | HintOutcome::Invalid => None,
                }
            };
            if matches!(outcome, HintOutcome::Hint | HintOutcome::NoHint) {
                resolve_fixed_latch(state, sample, hints);
                diag_identity_rebound(state, &sample.token);
            }
            proven_hints = proven_now;
        }
        let (entry_proven_hints, inflight_busy, generation, offered_matches, retry_due) = {
            let entry = state.hint_entries.get(key).expect("entry ensured above");
            // Armed only post-terminal (`apply_hint_results` retires
            // the own ticket first), never while a submission is live.
            debug_assert!(
                entry.retry_at.is_none() || entry.inflight.is_none(),
                "retry_at armed only after inflight=None"
            );
            // A due retry retires unproven-offered state exactly once so
            // the unchanged sample re-offers below; before the deadline
            // the terminal sample stays offered (zero re-queries). An
            // ineligible lane retires any armed retry outright.
            let retry_due = lane.offered_now
                && entry.proven.is_none()
                && entry
                    .retry_at
                    .is_some_and(|deadline| hint_now() >= deadline);
            (
                entry.proven_hints,
                entry.inflight.is_some(),
                entry.generation,
                entry.offered.as_ref() == Some(sample),
                retry_due,
            )
        };
        if !lane.offered_now {
            if let Some(entry) = state.hint_entries.get_mut(key) {
                entry.retry_at = None;
                entry.retry_attempts = 0;
                // An unchanged sample whose eligibility flips off/on
                // (hidden live-fullscreen verdict) never advances the
                // generation, so an unproven entry's terminal `offered`
                // would strand it forever once eligible again. Clear it
                // for unproven entries only; the causal in-flight slot
                // is untouched and its terminal still retires itself.
                if entry.proven.is_none() {
                    entry.offered = None;
                }
            }
        } else if retry_due {
            let entry = state
                .hint_entries
                .get_mut(key)
                .expect("entry ensured above");
            entry.retry_at = None;
            entry.offered = None;
        }
        let offered_matches = offered_matches && !retry_due;
        let inflight_busy = inflight_busy && !retry_due;
        #[cfg(test)]
        let entry_proven_hints = proven_hints.or(entry_proven_hints);
        // Publication sync: already-proven same-DPI hints keep
        // publishing on every lane including fullscreen (zero queries
        // there, but published hints keep core's scope readable so an
        // explicit fullscreen exit still executes); born-fullscreen and
        // other unproven lanes carry nothing. DPI-stale proven state was
        // cleared above, so only same-DPI hints reach this sync.
        if let Some(hints) = entry_proven_hints {
            state.hint_logged.insert(sample.token.clone(), hints);
        } else {
            state.hint_logged.remove(&sample.token);
        }
        if !lane.offered_now {
            continue;
        }
        // Busy with this key's submitted generation: coalesce the
        // latest eligible sample into pending instead of submitting
        // overlapping work for the same HWND.
        if inflight_busy {
            // One-line guard: an unchanged coalesced sample keeps its
            // existing pending request/ticket instead of allocating a
            // duplicate every capture.
            if !offered_matches
                && state
                    .hint_pending
                    .get(key)
                    .is_none_or(|pending| pending.sample != *sample)
            {
                state
                    .hint_pending
                    .insert(key.clone(), HintRequest::new(sample.clone(), generation));
            }
            continue;
        }
        if !offered_matches {
            // N4: submit the retained coalesced request directly when it
            // matches this sample/generation (same ticket), instead of
            // allocating a fresh request and stranding the stale entry.
            // A superseded retention for this key is dropped here, never
            // stranded beside the fresh submission.
            let retained = match state.hint_pending.remove(key) {
                Some(pending) if pending.generation == generation && pending.sample == *sample => {
                    Some(pending)
                }
                _ => None,
            };
            let request = retained.unwrap_or_else(|| HintRequest::new(sample.clone(), generation));
            let ticket = HintTicket::new(request.ticket, Arc::clone(&request.cancelled));
            let rejected = match state.hint_worker.as_mut() {
                Some(worker) => worker.try_submit(request),
                None => Some(request),
            };
            let accepted = rejected.is_none();
            if let Some(retained) = rejected {
                state.hint_pending.insert(key.clone(), retained);
            }
            let entry = state
                .hint_entries
                .get_mut(key)
                .expect("entry ensured above");
            entry.offered = Some(sample.clone());
            if accepted {
                entry.inflight = Some(ticket);
            }
        } else if let Some(pending) = state.hint_pending.remove(key) {
            // Retry a saturation-retained send, only at its own
            // generation with the current sample (superseded retentions
            // were dropped pre-merge; never submit stale).
            if pending.generation == generation && pending.sample == *sample {
                let ticket = HintTicket::new(pending.ticket, Arc::clone(&pending.cancelled));
                let rejected = match state.hint_worker.as_mut() {
                    Some(worker) => worker.try_submit(pending),
                    None => Some(pending),
                };
                let accepted = rejected.is_none();
                if let Some(retained) = rejected {
                    state.hint_pending.insert(key.clone(), retained);
                } else if accepted {
                    let entry = state
                        .hint_entries
                        .get_mut(key)
                        .expect("entry ensured above");
                    entry.inflight = Some(ticket);
                }
            }
        }
    }
    let mut live: HashSet<String> = state.member_tokens.values().cloned().collect();
    live.extend(observed.iter().map(|window| window.token.clone()));
    live.extend(retained.iter().map(|row| row.token.clone()));
    state.hint_logged.retain(|token, _log| live.contains(token));
    // Departing entries cancel their tickets before removal.
    let departing: Vec<crate::native_guards::WindowKey> = state
        .hint_entries
        .keys()
        .filter(|key| !state.member_tokens.contains_key(*key))
        .cloned()
        .collect();
    for key in departing {
        if let Some(entry) = state.hint_entries.get(&key)
            && let Some(ticket) = &entry.inflight
        {
            ticket.cancel();
        }
    }
    state
        .hint_entries
        .retain(|key, _| state.member_tokens.contains_key(key));
    state
        .hint_pending
        .retain(|key, _| state.member_tokens.contains_key(key));
    merged
}
