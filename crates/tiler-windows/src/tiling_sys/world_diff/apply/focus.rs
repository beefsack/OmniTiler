//! Lane 4: the retained focus request - spent before dispatch, proven by
//! foreground read-back, gated on the exact live view.

use super::super::super::world_capture::capture_facts_rideable;
use super::super::focus_diag::{
    FocusDispatchDiag, InFlightEventDiag, MAX_FOCUS_DIAG, fg_trace_label, gui_resolution_label,
    gui_trace_label,
};
use super::super::fresh::{DiffGate, FreshHost, FreshWindow, lifetime_ok};
use super::super::native_ops::{ForegroundState, NativeOps};
use super::super::proof::{
    Gate, SetterKind, ensure_fresh, inflight_arrived, pre_setter_ok, scope_controlled,
    scope_focusable,
};
use super::super::state::{ApplyStats, DispatchFences, InFlightFocus};
use super::super::visibility::{frame_setter_for, scan_arrival};
use std::collections::{BTreeMap, HashSet};
use tiler_core::directional::WindowId;
use tiler_core::world_report::{
    ArrivalBracket, FocusDisposition, FocusFeedback, FocusNoCallReason, FocusRequestCause,
    VisibilityAttempt, VisibilityReason, WorldReplyV4,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_focus_requests(
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    ops: &mut dyn NativeOps,
    gate: &mut DiffGate,
    entry_obs: u64,
    effects: &mut DispatchFences,
    stats: &mut ApplyStats,
    focus_records: &mut BTreeMap<String, FocusFeedback>,
    pending_focus: &mut BTreeMap<String, FocusFeedback>,
    pending_visibility: &BTreeMap<String, VisibilityAttempt>,
    in_flight: &mut Option<InFlightFocus>,
    pending_foreground: &mut Vec<u64>,
    pending_foreground_meta: &mut Vec<super::super::super::observe::ForegroundEdgeMeta>,
    na_views: &HashSet<(String, String)>,
    mut fg_baseline: ForegroundState,
    entry_mono_ms: u64,
    selection_focus_authority: bool,
    attempt_ms: u64,
) {
    // 4. Retained focus request: spent BEFORE dispatch, proven by read-back,
    // gated on the exact live view (switch-before-focus). A spent request
    // never re-actuates, and a retired request never steals focus later.
    // The core consumes no focus outcomes; the spent proof plus the
    // foreground read-back is the whole contract. Trace-only per-request
    // rows land in `stats.focus_dispatch` (bounded, see MAX_FOCUS_DIAG):
    // `dispatched` plus the raw setter disposition and the immediate
    // foreground proof even when false distinguish dispatched-but-unproven
    // from no setter; `hold` names the individual hold. Static-hover retry
    // behavior is unchanged: no extra dispatch, no re-actuation.
    for request in reply.focus_request.iter() {
        // Bounded trace push helper: request order, honest truncation (the
        // tick reports the omitted count from the recorded total).
        macro_rules! push_focus {
            ($dispatched:expr, $setter:expr, $foreground:expr, $hold:expr) => {{
                if stats.focus_dispatch.len() < MAX_FOCUS_DIAG {
                    stats.focus_dispatch.push(FocusDispatchDiag {
                        id: request.id.clone(),
                        target: request.target.0.clone(),
                        kind: request.cause.as_str(),
                        dispatched: $dispatched,
                        setter: $setter,
                        foreground: $foreground,
                        hold: $hold,
                        fg_baseline: None,
                        fg_live: None,
                        api: None,
                        call_mono_ms: None,
                        ret_mono_ms: None,
                        fg_proof_mono_ms: None,
                        gui_dispatch: None,
                        gui_landing: None,
                        primitive_called: false,
                        native_return: None,
                        hwnd: None,
                        pid: None,
                        creation: None,
                        refusal_gate: None,
                        refusal_reason: None,
                        target_visible: None,
                        target_cloaked: None,
                        target_hidden: None,
                        fg_identity: None,
                        fg_gate_identity: None,
                        fg_veto_kind: None,
                        fg_readable: None,
                        fg_shell: None,
                        fg_fullscreen: None,
                        fg_visible: None,
                        fg_exe: None,
                        desktop_exception: false,
                    });
                }
            }};
        }
        if gate.current_obs != entry_obs {
            push_focus!(false, "skipped", false, Some("stopped"));
            stats.stopped_mid_apply = true;
            break;
        }
        if !gate.fresh_reply(reply) {
            push_focus!(false, "skipped", false, Some("stale"));
            stats.stopped_mid_apply = true;
            break;
        }
        // Durable at-most-once for the native call: an exact
        // `(id, target, revision)` row, called or not-called, is a terminal
        // verdict for that tuple and redelivers verbatim without another
        // native decision. Only a new target or issuing revision re-decides.
        if let Some(existing) = focus_records.get(&request.id) {
            // A reported focus row is a verdict for this tuple, called or
            // not: redeliver it without a new native decision. Only a new
            // target or authorization revision may re-decide.
            if existing.target == request.target && existing.revision == request.issued_revision {
                let hold = match existing.disposition {
                    FocusDisposition::Called { .. } => "already-spent",
                    FocusDisposition::NotCalled { .. } => "already-decided",
                };
                push_focus!(false, "skipped", false, Some(hold));
                pending_focus.insert(request.id.clone(), existing.clone());
                continue;
            }
        }
        let mut arrival_brackets: Vec<ArrivalBracket> = Vec::new();
        // Frozen after_shown gate: every required member must be shown,
        // readable, identity/lifetime clean, homed and framed before this
        // request may dispatch. A member whose truthful visibility row is a
        // no-call (or a refused/threw call) is the evidence that withholds
        // focus; it becomes a correlated not-called focus row. Anything
        // still pending defers with no row so a later pass can decide.
        if let Some(after) = request.after_shown.as_ref() {
            let scan = scan_arrival(
                &after.members,
                pending_visibility,
                ops,
                fresh,
                gate.current_obs,
            );
            if let Some(reason) = scan.blocked {
                let pre = ops.foreground_managed().map(WindowId);
                let feedback = FocusFeedback {
                    id: request.id.clone(),
                    target: request.target.clone(),
                    revision: request.issued_revision,
                    disposition: FocusDisposition::NotCalled { reason },
                    pre: pre.clone(),
                    post: pre,
                    foreground_proven: false,
                    arrival: scan.brackets,
                    attempt_ms,
                };
                focus_records.insert(request.id.clone(), feedback.clone());
                pending_focus.insert(request.id.clone(), feedback);
                push_focus!(false, "skipped", false, Some("show-blocked"));
                stats.held += 1;
                continue;
            }
            if !scan.ready {
                push_focus!(false, "skipped", false, Some("arrival-pending"));
                stats.held += 1;
                continue;
            }
            arrival_brackets = scan.brackets;
        }
        let Some(base) = fresh.baseline.get(&request.target.0) else {
            push_focus!(false, "skipped", false, Some("unknown-baseline"));
            stats.held += 1;
            continue;
        };
        // Same-pass view reveal: section 3 reveals entering members
        // synchronously on a pure view switch, but `fresh.baseline` is
        // the pre-pass preimage, so a view-return target still reads
        // hidden there. Re-read live and proceed only when the target
        // now reads visible with a frame; otherwise hold without
        // marking spent. Minimized/iconic targets never clear this
        // way (reveal does not restore them).
        let live_reveal: Option<FreshWindow> = if base.hidden || base.iconic || base.frame.is_none()
        {
            ops.read_window(&request.target.0)
                .filter(|live| !live.hidden && !live.iconic && live.frame.is_some())
        } else {
            None
        };
        if (base.hidden || base.iconic || base.frame.is_none()) && live_reveal.is_none() {
            push_focus!(false, "skipped", false, Some("hidden-or-unreadable"));
            stats.held += 1;
            continue;
        }
        // The fresh reveal only lifts the stale hidden/unreadable
        // eligibility and facts check below. The pre-setter identity gate
        // keeps the original pre-pass `base`: comparing the recycled live
        // read against itself would lose key drift when `read_window`
        // first sees a recycled HWND with a matching/spoofed old tag.
        let check: &FreshWindow = live_reveal.as_ref().unwrap_or(base);
        if check
            .facts
            .is_some_and(|facts| !capture_facts_rideable(&facts))
        {
            push_focus!(false, "skipped", false, Some("ineligible-facts"));
            stats.held += 1;
            continue;
        }
        if !ensure_fresh(reply, gate, entry_obs, ops) {
            push_focus!(false, "skipped", false, Some("stale"));
            stats.stopped_mid_apply = true;
            break;
        }
        match pre_setter_ok(
            gate,
            entry_obs,
            ops,
            base,
            &fresh.stored_tags,
            SetterKind::Membership,
        ) {
            Gate::Hold => {
                push_focus!(false, "skipped", false, Some("pre-setter-hold"));
                stats.held += 1;
                continue;
            }
            Gate::Stop => {
                push_focus!(false, "skipped", false, Some("pre-setter-stop"));
                stats.stopped_mid_apply = true;
                break;
            }
            Gate::Pass => {}
        }
        // Switch-before-focus liveness: the CURRENT live homing (not the
        // observation preimage) must name a controlled live scope whose
        // exact-output view is shown. A moved lifetime focuses only where
        // it actually lives. The staged lane below relaxes only the
        // shown-view half under arrival-ready proof; the sticky lane
        // relaxes it only for a freshly proven sticky lifetime onto the
        // shown view of the SAME output under selected effective view
        // authority. `read_homing` stays truthful throughout (never
        // normalized): membership is untouched here.
        let arrival_ready_lane = request.after_shown.is_some();
        let Some((live_out, live_ws)) = ops.read_homing(&request.target.0) else {
            push_focus!(false, "skipped", false, Some("unknown-homing"));
            stats.held += 1;
            continue;
        };
        // Positive-close corrections also land on tiling-off (Untouched)
        // scopes; every other cause keeps the Controlled-only gate and
        // Hold scopes refuse every cause.
        let scope_ok = if request.cause == FocusRequestCause::PositiveClose {
            scope_focusable(reply, &live_out, &live_ws)
        } else {
            scope_controlled(reply, &live_out, &live_ws)
        };
        if !scope_ok {
            push_focus!(false, "skipped", false, Some("held-scope"));
            stats.held += 1;
            continue;
        }
        // One live shown-view read for this output, reused by every lane
        // below (never a second native read).
        let shown_view = ops.read_view(&live_out);
        // Narrow sticky return lane state: the shown workspace the sticky
        // focus is allowed onto. `None` on every other path.
        let mut sticky_shown: Option<String> = None;
        if shown_view.as_deref() != Some(live_ws.as_str()) && !arrival_ready_lane {
            // Sticky return lane: the core may return focus to a
            // remembered sticky window whose actual home differs from
            // the selected shown workspace. A sticky window is visible
            // on every workspace of its output, but that visibility
            // alone grants nothing. Require every freshness/safety
            // proof: same output with its shown view under Controlled
            // authority (the home scope above already is), plus a fresh
            // live read proving the sticky lane, the exact lifetime
            // key, the stored tag, visibility, and rideable facts.
            // Ordinary windows, wrong outputs, unshown views, unsafe
            // scopes, and stale/recycled identities all hold below.
            // Never a policy input: the core already selected this
            // exact target; this classifies freshness/safety only.
            let sticky_ready = shown_view.as_deref().is_some_and(|shown_ws| {
                scope_controlled(reply, &live_out, shown_ws)
                    && ops.read_window(&request.target.0).is_some_and(|live| {
                        live.sticky
                            && live.key == base.key
                            && lifetime_ok(&live, &fresh.stored_tags)
                            && !live.hidden
                            && !live.iconic
                            && live.frame.is_some()
                            && live
                                .facts
                                .is_some_and(|facts| capture_facts_rideable(&facts))
                    })
            });
            if !sticky_ready {
                // The live workspace is not shown on its output:
                // focusing now would steal focus from the wrong view.
                // Hold for the view.
                push_focus!(false, "skipped", false, Some("view-not-shown"));
                stats.held += 1;
                continue;
            }
            sticky_shown = shown_view.clone();
        }
        // NA-only foreground identity guard: a changed or unreadable
        // foreground during the nonactivating switch vetoes unless the
        // target already holds it or the change is exactly the remembered
        // in-flight target landing (the product's own prior accepted
        // activation, never a supersession). Pumped paths keep existing
        // behavior. No fallback exemption: a fallback move also vetoes,
        // and any other change vetoes with the in-flight cleared as
        // superseded. A double zero baseline (None/None) still fails
        // closed: verifiably no foreground at both reads proves nothing
        // about the switch, so only a target already holding foreground
        // or an exact in-flight landing proceeds. The guard keys on the
        // switched view: ordinary targets home where shown, while a sticky
        // return focuses from its actual home onto the shown view of the
        // same output. Routing the sticky lane on its shown view keeps a
        // competing-foreground veto from being skipped only because the
        // actual home mismatches; every other path keeps its exact home
        // key, and pumped paths keep existing behavior.
        let na_applies = na_views.contains(&(live_out.clone(), live_ws.clone()))
            || sticky_shown.as_deref().is_some_and(|shown_ws| {
                na_views.contains(&(live_out.clone(), shown_ws.to_owned()))
            });
        if na_applies {
            let fg_live = ops.foreground_state();
            let changed_or_unknown = match (&fg_baseline, &fg_live) {
                (ForegroundState::Known(a), ForegroundState::Known(b)) => a != b,
                _ => true,
            };
            if changed_or_unknown && !ops.is_foreground(&request.target.0) {
                // Event-driven own-landing excuse: the live foreground
                // names the exact full in-flight identity (HWND plus PID
                // plus creation) with its lifetime still proven, so this
                // change is the product's own prior activation arriving
                // mid-switch. Anything else (including a recycled HWND, a
                // changed tag, or a same-PID new window) is not the
                // in-flight target and still vetoes.
                let own_landing = match (&fg_live, &*in_flight) {
                    (ForegroundState::Known(live), Some(flight)) => {
                        live.hwnd == flight.key.hwnd
                            && live.pid == flight.key.pid
                            && live.creation == flight.key.creation
                            && inflight_arrived(ops, fresh, flight)
                    }
                    _ => false,
                };
                if own_landing {
                    // Own landing: no veto, no hold. The in-flight clears
                    // as landed; the trailing setter below replaces it.
                    if let Some(flight) = in_flight.take() {
                        let gui = gui_resolution_label(ops, flight.key.hwnd);
                        let (hwnd, pid, creation) =
                            (flight.key.hwnd, flight.key.pid, flight.key.creation.clone());
                        stats.note_inflight(InFlightEventDiag {
                            token: flight.token,
                            effect: flight.effect,
                            cause: "consumed-na-own-landing",
                            edge_event_ms: None,
                            edge_queued_mono_ms: None,
                            edge_drain_mono_ms: None,
                            resolve_mono_ms: super::super::super::trace::log_mono_ms(),
                            gui,
                            hwnd: Some(hwnd),
                            pid: Some(pid),
                            creation: Some(creation),
                        });
                    }
                } else {
                    // Other-foreground supersession clears the in-flight;
                    // an unreadable read leaves it for the next bracket.
                    if matches!(fg_live, ForegroundState::Known(_))
                        && let Some(flight) = in_flight.take()
                    {
                        let gui = gui_resolution_label(ops, flight.key.hwnd);
                        let (hwnd, pid, creation) =
                            (flight.key.hwnd, flight.key.pid, flight.key.creation.clone());
                        stats.note_inflight(InFlightEventDiag {
                            token: flight.token,
                            effect: flight.effect,
                            cause: "superseded-na-guard",
                            edge_event_ms: None,
                            edge_queued_mono_ms: None,
                            edge_drain_mono_ms: None,
                            resolve_mono_ms: super::super::super::trace::log_mono_ms(),
                            gui,
                            hwnd: Some(hwnd),
                            pid: Some(pid),
                            creation: Some(creation),
                        });
                    }
                    // Veto with causal evidence: the entry baseline versus
                    // the post-switch live read ride the trace so a later
                    // join against `member-admitted` rows identifies
                    // managed versus foreign windows, not causality.
                    // The effect stays unspent. The effect dispatched no
                    // setter, so `api` is `None`: the nonactivating view
                    // switch that ran (if any) rides the `views` attempt
                    // rows, never this row.
                    if stats.focus_dispatch.len() < MAX_FOCUS_DIAG {
                        stats.focus_dispatch.push(FocusDispatchDiag {
                            id: request.id.clone(),
                            target: request.target.0.clone(),
                            kind: request.cause.as_str(),
                            dispatched: false,
                            setter: "skipped",
                            foreground: false,
                            hold: Some("foreground-changed"),
                            fg_baseline: Some(fg_trace_label(&fg_baseline)),
                            fg_live: Some(fg_trace_label(&fg_live)),
                            api: None,
                            call_mono_ms: None,
                            ret_mono_ms: None,
                            fg_proof_mono_ms: None,
                            gui_dispatch: None,
                            gui_landing: None,
                            primitive_called: false,
                            native_return: None,
                            hwnd: Some(base.key.hwnd),
                            pid: Some(base.key.pid),
                            creation: Some(base.key.creation.clone()),
                            refusal_gate: None,
                            refusal_reason: None,
                            target_visible: None,
                            target_cloaked: None,
                            target_hidden: None,
                            fg_identity: None,
                            fg_gate_identity: None,
                            fg_veto_kind: None,
                            fg_readable: None,
                            fg_shell: None,
                            fg_fullscreen: None,
                            fg_visible: None,
                            fg_exe: None,
                            desktop_exception: false,
                        });
                    }
                    stats.held += 1;
                    continue;
                }
            }
        }
        if ops.is_foreground(&request.target.0) {
            // Target equality satisfies the request: no setter runs. Report
            // the truthful no-call verdict (zero setters) and keep the
            // frozen arrival brackets for the arrival proof. `NoReason` is
            // the non-terminal bare token: the core settles the request from
            // the next observation's equality (`already-target`), exactly as
            // it does when the target already holds the foreground at issue.
            let pre = ops.foreground_managed().map(WindowId);
            let feedback = FocusFeedback {
                id: request.id.clone(),
                target: request.target.clone(),
                revision: request.issued_revision,
                disposition: FocusDisposition::NotCalled {
                    reason: FocusNoCallReason::NoReason,
                },
                pre: pre.clone(),
                post: pre,
                foreground_proven: true,
                arrival: arrival_brackets,
                attempt_ms,
            };
            focus_records.insert(request.id.clone(), feedback.clone());
            pending_focus.insert(request.id.clone(), feedback);
            push_focus!(false, "skipped", false, Some("already-foreground"));
            continue;
        }
        if request.cause == FocusRequestCause::PositiveClose {
            // Cut-baseline guard: live managed foreground must still be
            // the capture's own fallback (or still none when the capture
            // saw none). A different managed foreground means the user
            // clicked while the close was in flight, on any display:
            // hold unspent for the next capture's supersession instead
            // of stealing focus back.
            let live = ops.foreground_managed();
            let baseline = &fresh.focused_global;
            let moved = if baseline.is_empty() {
                live.is_some()
            } else {
                live.as_deref() != Some(baseline.as_str())
            };
            if moved {
                push_focus!(false, "skipped", false, Some("foreground-changed"));
                stats.held += 1;
                continue;
            }
        }
        if !effects.mark_focus_spent(&request.id) {
            push_focus!(false, "skipped", false, Some("already-spent"));
            continue;
        }
        if arrival_ready_lane {
            stats.staged_focus += 1;
        }
        // Foreground read-back is authoritative even if the setter throws:
        // a throwing call that still landed proves focus. The per-call
        // record rides the trace on the shared log `mono_ms` basis with
        // stamps strictly around the native primitive (never the
        // surrounding preflight), alongside the raw setter disposition,
        // the primitive-vs-dispatched split, and the immediate foreground
        // proof even when false, so a dispatched-but-unproven setter is
        // distinguishable from no setter at all. The trace-gated
        // target GUI-thread read immediately before the primitive rides
        // along as a dispatch-time observation only, never proof of
        // arrival; the landing GUI below is sampled at the read-back.
        let focus_pre = ops.foreground_managed().map(WindowId);
        let selection_provenance = selection_focus_authority;
        let (setter_outcome, call_diag) =
            ops.focus_window_traced_selected(&request.target.0, selection_provenance);
        let setter = match &setter_outcome {
            Ok(true) => "accepted",
            Ok(false) => "refused",
            Err(()) => "threw",
        };
        let foreground = ops.is_foreground(&request.target.0);
        let focus_post = ops.foreground_managed().map(WindowId);
        let feedback = FocusFeedback {
            id: request.id.clone(),
            target: request.target.clone(),
            revision: request.issued_revision,
            disposition: FocusDisposition::Called {
                setter: frame_setter_for(setter_outcome),
                reason: VisibilityReason::Empty,
            },
            pre: focus_pre,
            post: focus_post,
            foreground_proven: foreground,
            arrival: arrival_brackets,
            attempt_ms,
        };
        focus_records.insert(request.id.clone(), feedback.clone());
        pending_focus.insert(request.id.clone(), feedback);
        // Owner-clock proof stamp immediately after the existing read-back:
        // result context only, never a setter-return-as-proof claim. No
        // native reread, no authority or product logic change.
        let fg_proof_mono_ms = Some(super::super::super::trace::log_mono_ms());
        let gui_landing = if foreground {
            gui_resolution_label(ops, base.key.hwnd)
        } else {
            None
        };
        let armed_ret_mono_ms = call_diag.ret_mono_ms.unwrap_or(entry_mono_ms);
        if setter_outcome == Ok(true) {
            // A newer accepted setter supersedes: drop any drained edges
            // ahead of the new in-flight (no message pump runs mid-pass,
            // so this is empty today; the clear keeps a stale queued edge
            // from ever being processed against the new target).
            pending_foreground.clear();
            pending_foreground_meta.clear();
            // Event-driven in-flight tracking: an accepted setter that
            // does not prove immediately stays remembered by exact full
            // native identity plus lifetime until a drained foreground
            // event resolves its landing or supersession. An immediate
            // landing clears (nothing to remember); a newer accepted
            // setter replaces. No blocking, timers, timeouts, retry, or
            // replay.
            if foreground {
                if let Some(flight) = in_flight.take() {
                    let gui = gui_resolution_label(ops, flight.key.hwnd);
                    let (hwnd, pid, creation) =
                        (flight.key.hwnd, flight.key.pid, flight.key.creation.clone());
                    stats.note_inflight(InFlightEventDiag {
                        token: flight.token,
                        effect: flight.effect,
                        cause: "superseded-new-setter",
                        edge_event_ms: None,
                        edge_queued_mono_ms: None,
                        edge_drain_mono_ms: None,
                        resolve_mono_ms: armed_ret_mono_ms,
                        gui,
                        hwnd: Some(hwnd),
                        pid: Some(pid),
                        creation: Some(creation),
                    });
                }
            } else if let Some(tag) = fresh.stored_tags.get(&request.target.0).cloned()
                && !tag.is_empty()
                && let Some(flight) = in_flight.replace(InFlightFocus {
                    token: request.target.0.clone(),
                    key: base.key.clone(),
                    tag,
                    effect: request.id.clone(),
                    set_mono_ms: armed_ret_mono_ms,
                })
            {
                let gui = gui_resolution_label(ops, flight.key.hwnd);
                let (hwnd, pid, creation) =
                    (flight.key.hwnd, flight.key.pid, flight.key.creation.clone());
                stats.note_inflight(InFlightEventDiag {
                    token: flight.token,
                    effect: flight.effect,
                    cause: "superseded-new-setter",
                    edge_event_ms: None,
                    edge_queued_mono_ms: None,
                    edge_drain_mono_ms: None,
                    resolve_mono_ms: armed_ret_mono_ms,
                    gui,
                    hwnd: Some(hwnd),
                    pid: Some(pid),
                    creation: Some(creation),
                });
            }
        }
        if stats.focus_dispatch.len() < MAX_FOCUS_DIAG {
            stats.focus_dispatch.push(FocusDispatchDiag {
                id: request.id.clone(),
                target: request.target.0.clone(),
                kind: request.cause.as_str(),
                dispatched: true,
                setter,
                foreground,
                hold: if foreground {
                    None
                } else {
                    Some("foreground-unproven")
                },
                fg_baseline: None,
                fg_live: None,
                api: if call_diag.primitive_called {
                    call_diag.api
                } else {
                    None
                },
                call_mono_ms: call_diag.call_mono_ms,
                ret_mono_ms: call_diag.ret_mono_ms,
                fg_proof_mono_ms,
                gui_dispatch: call_diag.gui_before.as_ref().map(gui_trace_label),
                gui_landing,
                primitive_called: call_diag.primitive_called,
                native_return: call_diag.native_return,
                hwnd: Some(base.key.hwnd),
                pid: Some(base.key.pid),
                creation: Some(base.key.creation.clone()),
                refusal_gate: call_diag.refusal_gate,
                refusal_reason: call_diag.refusal_reason,
                target_visible: call_diag.target_visible,
                target_cloaked: call_diag.target_cloaked,
                target_hidden: call_diag.target_hidden,
                fg_identity: call_diag.fg_identity,
                fg_gate_identity: call_diag.fg_gate_identity,
                fg_veto_kind: call_diag.fg_veto_kind,
                fg_readable: call_diag.fg_readable,
                fg_shell: call_diag.fg_shell,
                fg_fullscreen: call_diag.fg_fullscreen,
                fg_visible: call_diag.fg_visible,
                fg_exe: call_diag.fg_exe,
                desktop_exception: call_diag.desktop_exception,
            });
        }
        if foreground {
            stats.effects += 1;
            fg_baseline = ops.foreground_state();
        } else {
            stats.held += 1;
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
    }
}
