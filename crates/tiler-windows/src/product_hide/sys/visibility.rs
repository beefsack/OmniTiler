#![forbid(unsafe_code)]
use super::*;

fn pump_once() {
    crate::ffi::drain_messages();
}

/// Post one visibility effect, then pump until the readback observes it.
#[allow(dead_code)]
fn post_visibility(hwnd_u64: u64, cmd: i32, expect_visible: bool, timeout_ms: u64) -> Result<()> {
    post_visibility_traced(hwnd_u64, cmd, expect_visible, timeout_ms, None)
}

/// Trace-only record of one [`poll_visibility`] wait: wall duration on the
/// poll's own preexisting start instant, the count of issued 25 ms sleeps,
/// and the categorical exit (`observed` / `absent` / `timeout`). Armed only
/// when a trace sink is present: with no sink the poll carries `None`, no
/// sleep counter increments, and no extra elapsed read runs beyond the
/// budget check the loop already made. Never a policy input: the poll
/// verdict itself is unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PollNote {
    pub(crate) wait_ms: u64,
    pub(crate) sleeps: u64,
    pub(crate) outcome: &'static str,
}

/// Traced visibility post for the world route: records the actual host API
/// that ran (never the configured mode) into `sink` when armed, then joins
/// the poll wait onto that same row. `None` keeps the legacy behavior
/// exactly (no record, no clock beyond the poll's own start).
pub(super) fn post_visibility_traced(
    hwnd_u64: u64,
    cmd: i32,
    expect_visible: bool,
    timeout_ms: u64,
    mut sink: Option<&mut VisibilityPostTrace>,
) -> Result<()> {
    let posted = post_async_traced(hwnd_u64, cmd, sink.as_deref_mut());
    if !posted {
        return Err(err("error: visibility post failed"));
    }
    let mut poll_note = PollNote::default();
    let result = poll_visibility_traced(
        hwnd_u64,
        expect_visible,
        timeout_ms,
        true,
        if sink.is_some() {
            Some(&mut poll_note)
        } else {
            None
        },
    );
    if let Some(rows) = sink {
        rows.note_poll(hwnd_u64, &poll_note);
    }
    result
}

/// Pump-free nonactivating visibility post for remembered-focus view
/// switches. Reuses the existing budgets and sleep cadence.
#[allow(dead_code)]
fn post_visibility_pos(
    hwnd_u64: u64,
    hide: bool,
    expect_visible: bool,
    timeout_ms: u64,
) -> Result<()> {
    post_visibility_pos_traced(hwnd_u64, hide, expect_visible, timeout_ms, None)
}

/// Traced nonactivating post (see [`post_visibility_traced`]).
pub(super) fn post_visibility_pos_traced(
    hwnd_u64: u64,
    hide: bool,
    expect_visible: bool,
    timeout_ms: u64,
    mut sink: Option<&mut VisibilityPostTrace>,
) -> Result<()> {
    let posted = post_async_pos_traced(hwnd_u64, hide, sink.as_deref_mut());
    if !posted {
        return Err(err("error: visibility post failed"));
    }
    let mut poll_note = PollNote::default();
    let result = poll_visibility_traced(
        hwnd_u64,
        expect_visible,
        timeout_ms,
        false,
        if sink.is_some() {
            Some(&mut poll_note)
        } else {
            None
        },
    );
    if let Some(rows) = sink {
        rows.note_poll(hwnd_u64, &poll_note);
    }
    result
}

/// Visibility actuation mode: pumped `ShowWindowAsync` versus
/// nonactivating `SetWindowPos` for remembered-focus pure views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VisibilityMode {
    PumpedShowAsync,
    NonactivatingPos,
}

/// Actual nonactivating `SetWindowPos` flag words posted by
/// [`post_async_pos`] (hide `0x4097`, show `0x4057`): `SWP_NOMOVE |
/// SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS` plus
/// `SWP_HIDEWINDOW` (hide) or `SWP_SHOWWINDOW` (show). Test-pinned below
/// against the composed `SWP_*` expression so a flag change breaks the
/// build instead of silently desyncing diagnostics vocabulary.
pub(crate) const NA_POS_HIDE_FLAGS: u32 = 0x4097;
pub(crate) const NA_POS_SHOW_FLAGS: u32 = 0x4057;

/// Trace-only host API vocabulary for visibility posts: the exact
/// primitive that ran. Pumped hides/reveals post `ShowWindowAsync` with
/// the show command; nonactivating view hides/reveals post `SetWindowPos`
/// with the async flag word (`SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER |
/// SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS` plus `SWP_HIDEWINDOW`/`SWP_SHOWWINDOW`).
/// Recorded only at the actual post site when the caller arms a sink;
/// early vetos (admission, ledger, pre-read) record nothing and never
/// infer a call from the configured mode. No user content: HWND plus
/// the mechanical call facts only.
pub(crate) const VIEW_POST_API_POS: &str = "SetWindowPos";
pub(crate) const VIEW_POST_API_SHOW: &str = "ShowWindowAsync";

/// Trace-only record of one executed visibility post: which host API ran
/// for which HWND and direction, with the activation-affecting parameter
/// (async `SetWindowPos` flag word or `ShowWindowAsync` command), the
/// post verdict, and stamps strictly around the primitive on the shared
/// log `mono_ms` basis. Call-to-return alone never proves arrival; the
/// existing visibility readback does. The poll fields join the wait that
/// follows this post onto the same row (`poll_outcome` stays `not-run`
/// when no poll followed: a refused post, or a bare post call); the
/// ledger field joins the claim operation's accumulated `ledger_ms`
/// (commit-before-post plus any note removal before/after the poll),
/// stamped by the hide/reveal wrapper once its finish ran. Attempts that
/// never post (shape or pre-read refusals, reveal preparation
/// short-circuits) record no row, so their ledger touches (orphan
/// cleanup) stay unattributed: there is no per-attempt row to join.
/// All trace-only: never a settlement input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VisibilityPostDiag {
    pub(crate) hwnd: u64,
    pub(crate) hide: bool,
    pub(crate) api: &'static str,
    pub(crate) flags: Option<u32>,
    pub(crate) cmd: Option<i32>,
    pub(crate) posted: bool,
    pub(crate) call_mono_ms: u64,
    pub(crate) ret_mono_ms: u64,
    pub(crate) poll_wait_ms: u64,
    pub(crate) poll_sleeps: u64,
    pub(crate) poll_outcome: &'static str,
    pub(crate) ledger_ms: u64,
}

/// Bound for retained executed-visibility-post rows per pass. The
/// production posts themselves are never capped (actuation runs every
/// hide/reveal); only this diagnostic storage caps, with the unbounded
/// total below keeping the world-apply omission honest. Sixteen covers
/// the widest measured switch legs (responsive N=10 plus sentinel and
/// slow-target rows) with margin. Widening this bound changes no
/// product semantics: retention feeds only trace rows and the
/// diagnostic show boundary (`show_posts_done_mono_ms`, serialized in
/// the world-apply diag and read by no gate), so past-cap shows now
/// count toward that boundary stamp instead of truncating it.
pub(crate) const MAX_VISIBILITY_POSTS: usize = 16;

/// Bounded trace accumulator for executed visibility posts: the actual
/// host API records from the post sites, in execution order. `total`
/// counts every executed post including rows past the storage cap, so
/// the tick diag derives an honest omitted count instead of a false
/// zero. Never a policy input; arrivals still prove only through the
/// visibility readback.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct VisibilityPostTrace {
    pub(crate) rows: Vec<VisibilityPostDiag>,
    pub(crate) total: usize,
}

impl VisibilityPostTrace {
    pub(crate) fn push(&mut self, row: VisibilityPostDiag) {
        self.total = self.total.saturating_add(1);
        if self.rows.len() < MAX_VISIBILITY_POSTS {
            self.rows.push(row);
        }
    }

    /// Join one finished poll wait onto the most recent retained post row
    /// for the same HWND (the post that immediately preceded the poll).
    /// Retention guard: joins run immediately after their post, and
    /// retention is a strict prefix of attempts, so the just-finished
    /// post was retained exactly when every attempt so far fits
    /// (`total == rows.len()`). Past the cap the join must skip: a
    /// reverse HWND search would otherwise overwrite an earlier
    /// same-HWND row with this post's poll fields. The skipped post's
    /// omission rides `total`, exactly like its row itself.
    pub(crate) fn note_poll(&mut self, hwnd: u64, poll: &PollNote) {
        if self.total != self.rows.len() {
            return;
        }
        if let Some(row) = self.rows.iter_mut().rev().find(|row| row.hwnd == hwnd) {
            row.poll_wait_ms = poll.wait_ms;
            row.poll_sleeps = poll.sleeps;
            row.poll_outcome = poll.outcome;
        }
    }

    /// Join the claim operation's accumulated ledger time onto the most
    /// recent retained post row for the same HWND. The hide/reveal wrapper
    /// stamps this only after its post/finish ledger touches ran, so the
    /// value is the operation total known at that point, never a partial
    /// pre-post read. Same retention guard as [`Self::note_poll`]: the
    /// wrapper's post is the latest attempt when this runs, so a full
    /// accumulator means it was never retained and no earlier same-HWND
    /// row may be overwritten.
    pub(crate) fn note_ledger(&mut self, hwnd: u64, ledger_ms: u64) {
        if self.total != self.rows.len() {
            return;
        }
        if let Some(row) = self.rows.iter_mut().rev().find(|row| row.hwnd == hwnd) {
            row.ledger_ms = ledger_ms;
        }
    }

    pub(crate) fn take(&mut self) -> (Vec<VisibilityPostDiag>, usize) {
        (
            std::mem::take(&mut self.rows),
            std::mem::take(&mut self.total),
        )
    }
}

/// Async visibility post. Returns `false` when the post refused.
#[allow(dead_code)]
fn post_async(hwnd_u64: u64, cmd: i32) -> bool {
    post_async_traced(hwnd_u64, cmd, None)
}

/// Traced async post (see [`post_visibility_traced`]): stamps and records
/// the actual `ShowWindowAsync` call when `sink` is armed, including
/// refusals; unarmed runs skip the record and the clock.
pub(super) fn post_async_traced(
    hwnd_u64: u64,
    cmd: i32,
    sink: Option<&mut VisibilityPostTrace>,
) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let hide = cmd == SW_HIDE;
    #[cfg(test)]
    {
        if fake::active(hwnd_u64) {
            fake::record_post(hwnd_u64, hide, true);
            let posted = fake::with_mut(hwnd_u64, |w| {
                if !w.alive || !w.post_ok {
                    return false;
                }
                if !w.defer {
                    w.visible = !hide;
                }
                true
            })
            .unwrap_or(false);
            fake::queue_deferred_post(hwnd_u64, hide);
            if let Some(trace) = sink {
                let call_mono_ms = crate::tiling_sys::trace::log_mono_ms();
                let ret_mono_ms = crate::tiling_sys::trace::log_mono_ms();
                trace.push(VisibilityPostDiag {
                    hwnd: hwnd_u64,
                    hide,
                    api: VIEW_POST_API_SHOW,
                    flags: None,
                    cmd: Some(cmd),
                    posted,
                    call_mono_ms,
                    ret_mono_ms,
                    poll_wait_ms: 0,
                    poll_sleeps: 0,
                    poll_outcome: "not-run",
                    ledger_ms: 0,
                });
            }
            return posted;
        }
    }
    let armed = sink.is_some();
    let call_mono_ms = if armed {
        crate::tiling_sys::trace::log_mono_ms()
    } else {
        0
    };
    let posted = crate::ffi::show_window_async(hwnd_u64, cmd);
    if let Some(rows) = sink {
        rows.push(VisibilityPostDiag {
            hwnd: hwnd_u64,
            hide,
            api: VIEW_POST_API_SHOW,
            flags: None,
            cmd: Some(cmd),
            posted,
            call_mono_ms,
            ret_mono_ms: crate::tiling_sys::trace::log_mono_ms(),
            poll_wait_ms: 0,
            poll_sleeps: 0,
            poll_outcome: "not-run",
            ledger_ms: 0,
        });
    }
    posted
}

/// Nonactivating async visibility post via `SetWindowPos` with
/// `SWP_ASYNCWINDOWPOS` (hide `0x4097`, show `0x4057`). The caller never
/// pumps, so edges the wait would deliver stay undelivered during the wait.
#[allow(dead_code)]
fn post_async_pos(hwnd_u64: u64, hide: bool) -> bool {
    post_async_pos_traced(hwnd_u64, hide, None)
}

/// Traced nonactivating post (see [`post_visibility_traced`]): stamps and
/// records the actual `SetWindowPos` flag word when `sink` is armed.
pub(super) fn post_async_pos_traced(
    hwnd_u64: u64,
    hide: bool,
    sink: Option<&mut VisibilityPostTrace>,
) -> bool {
    #[cfg(test)]
    {
        if fake::active(hwnd_u64) {
            fake::record_post(hwnd_u64, hide, false);
            let posted = fake::with_mut(hwnd_u64, |w| {
                if !w.alive || !w.post_ok {
                    return false;
                }
                if !w.defer {
                    w.visible = !hide;
                }
                true
            })
            .unwrap_or(false);
            fake::queue_deferred_post(hwnd_u64, hide);
            if let Some(trace) = sink {
                let call_mono_ms = crate::tiling_sys::trace::log_mono_ms();
                let ret_mono_ms = crate::tiling_sys::trace::log_mono_ms();
                trace.push(VisibilityPostDiag {
                    hwnd: hwnd_u64,
                    hide,
                    api: VIEW_POST_API_POS,
                    flags: Some(if hide {
                        NA_POS_HIDE_FLAGS
                    } else {
                        NA_POS_SHOW_FLAGS
                    }),
                    cmd: None,
                    posted,
                    call_mono_ms,
                    ret_mono_ms,
                    poll_wait_ms: 0,
                    poll_sleeps: 0,
                    poll_outcome: "not-run",
                    ledger_ms: 0,
                });
            }
            return posted;
        }
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_ASYNCWINDOWPOS, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SWP_SHOWWINDOW,
    };
    let flags = SWP_NOMOVE
        | SWP_NOSIZE
        | SWP_NOZORDER
        | SWP_NOACTIVATE
        | SWP_ASYNCWINDOWPOS
        | if hide { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW };
    debug_assert_eq!(
        flags,
        if hide {
            NA_POS_HIDE_FLAGS
        } else {
            NA_POS_SHOW_FLAGS
        },
        "nonactivating SetWindowPos flag word changed: update NA_POS_*_FLAGS"
    );
    let armed = sink.is_some();
    let call_mono_ms = if armed {
        crate::tiling_sys::trace::log_mono_ms()
    } else {
        0
    };
    let posted = crate::ffi::set_window_pos(hwnd_u64, 0, 0, 0, 0, flags);
    if let Some(rows) = sink {
        rows.push(VisibilityPostDiag {
            hwnd: hwnd_u64,
            hide,
            api: VIEW_POST_API_POS,
            flags: Some(flags),
            cmd: None,
            posted,
            call_mono_ms,
            ret_mono_ms: crate::tiling_sys::trace::log_mono_ms(),
            poll_wait_ms: 0,
            poll_sleeps: 0,
            poll_outcome: "not-run",
            ledger_ms: 0,
        });
    }
    posted
}

/// Shared visibility poll. Reuses the existing budgets and sleep cadence.
#[allow(dead_code)]
fn poll_visibility(hwnd_u64: u64, expect_visible: bool, timeout_ms: u64, pump: bool) -> Result<()> {
    poll_visibility_traced(hwnd_u64, expect_visible, timeout_ms, pump, None)
}

/// Traced poll (see [`post_visibility_traced`]): when `note` is armed the
/// wait fills it from the poll's own preexisting start instant (wall
/// duration, 25 ms sleep count, categorical exit); unarmed runs the exact
/// legacy loop with no counter and no extra elapsed reads beyond the
/// budget check. The existing start instant, budget check, pump, and
/// sleep cadence are unchanged in both modes.
pub(super) fn poll_visibility_traced(
    hwnd_u64: u64,
    expect_visible: bool,
    timeout_ms: u64,
    pump: bool,
    mut note: Option<&mut PollNote>,
) -> Result<()> {
    let armed = note.is_some();
    let start = Instant::now();
    let budget = Duration::from_millis(timeout_ms);
    let mut sleeps: u64 = 0;
    loop {
        if pump {
            pump_once();
        }
        // Fake-aware readback (identical native calls in production), so the
        // shared post semantics hold on both paths.
        match batch_is_visible(hwnd_u64) {
            None => {
                if let Some(note) = note.as_deref_mut() {
                    note.wait_ms = start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                    note.sleeps = sleeps;
                    note.outcome = "absent";
                }
                return Err(err("absent: hwnd destroyed"));
            }
            Some(visible) if visible == expect_visible => {
                if let Some(note) = note.as_deref_mut() {
                    note.wait_ms = start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                    note.sleeps = sleeps;
                    note.outcome = "observed";
                }
                return Ok(());
            }
            Some(_) => {}
        }
        let elapsed = start.elapsed();
        if elapsed >= budget {
            if let Some(note) = note.as_deref_mut() {
                // The budget-check elapsed itself is the wait: no second
                // clock read in either mode.
                note.wait_ms = elapsed.as_millis().min(u128::from(u64::MAX)) as u64;
                note.sleeps = sleeps;
                note.outcome = "timeout";
            }
            return Err(err("uncertain: visibility not observed"));
        }
        if armed {
            sleeps = sleeps.saturating_add(1);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Fake-aware HWND liveness for the prepare path: the scripted `alive`
/// flag offline, `IsWindow` in production. Production never inspects
/// fabricated HWNDs.
pub(super) fn live_hwnd(hwnd_u64: u64) -> bool {
    #[cfg(test)]
    if fake::active(hwnd_u64) {
        return fake::with(hwnd_u64, |w| w.alive).unwrap_or(false);
    }
    crate::ffi::is_window(hwnd_u64)
}
