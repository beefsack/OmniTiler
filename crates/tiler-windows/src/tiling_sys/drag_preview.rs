#![forbid(unsafe_code)]
use super::*;

/// Prove the preview still names the START lifetime before refreshing it
/// or arming the drag wake.
pub(super) fn preview_lifetime_ok(
    state: &TileLoop,
    me: &ProcessIdentity,
    hwnd: u64,
    start: &PreviewStartBinding,
) -> bool {
    let probe = hwnd as isize as HWND;
    let live = window_identity(probe, hwnd, me);
    let live_tag = crate::product_hide::sys::read_member_tag(hwnd);
    let start_key = state.gesture_start_key.get(&hwnd).cloned();
    let identity_ok = match (&start_key, &live) {
        (Some(key), Some(identity)) => crate::native_guards::member_matches(
            key,
            hwnd,
            identity.pid,
            &identity.process_creation,
        ),
        _ => false,
    };
    let tag_ok = state
        .gesture_start_tag
        .get(&hwnd)
        .is_none_or(|stored| stored == &live_tag);
    let token_ok = start_key.as_ref().is_some_and(|key| {
        state
            .member_tokens
            .get(key)
            .is_some_and(|token| token.as_str() == start.token.as_str())
    });
    identity_ok && tag_ok && token_ok
}

/// Exact preview attribution: the reply's bound gesture id must be this
/// gesture's id and its source must still be the START-frozen source domain.
/// A stale/replacement id or a drifted source hides exactly like a refused
/// preview; a missing gesture id never matches.
fn preview_binding_matches(
    preview_id: u64,
    preview_source: &tiler_core::session::DomainKey,
    gesture_id: Option<u64>,
    expected_source: &tiler_core::session::DomainKey,
) -> bool {
    gesture_id == Some(preview_id) && preview_source == expected_source
}

/// Focused-fullscreen presentation suspension is core-owned: when the reply
/// names the preview's own resolution (pointer) domain output, the core has
/// suspended that output's presentation and no preview may paint there.
fn preview_suspended(reply: Option<&tiler_core::world_report::WorldReplyV4>) -> bool {
    let Some(reply) = reply else {
        return false;
    };
    let Some(preview) = reply.drag_preview.as_ref() else {
        return false;
    };
    reply
        .presentation
        .suspended_output
        .as_ref()
        .is_some_and(|suspended| suspended.0 == preview.domain.output.0)
}

/// Apply the core's suspension verdict to the preview before any geometry or
/// paint work. Returns true when the caller must stop (preview hidden).
fn hide_for_suspended_output(
    state: &mut TileLoop,
    reply: Option<&tiler_core::world_report::WorldReplyV4>,
    hwnd: u64,
) -> bool {
    if !preview_suspended(reply) {
        return false;
    }
    // Bounded evidence row for the defensive gate: a retained preview and a
    // core suspension naming its own output are otherwise indistinguishable
    // from an ordinary hide in the owner log.
    let preview_id = reply
        .and_then(|reply| reply.drag_preview.as_ref())
        .map(|preview| preview.id);
    let suspended_output = reply
        .and_then(|reply| reply.presentation.suspended_output.as_ref())
        .map(|output| output.0.clone());
    log_json_at(
        &state.log_path,
        serde_json::json!({
            "event": "drag-preview-suppress",
            "tick": state.tick,
            "window": state
                .gesture_preview_start
                .get(&hwnd)
                .map(|start| start.token.clone()),
            "preview_id": preview_id,
            "suspended_out": suspended_output,
        }),
    );
    if let Some(bound) = state.preview_bound.get_mut(&hwnd) {
        bound.hover_prior = None;
    }
    hide_preview(state, "suspended");
    true
}

/// Drop-preview refresh for one loop wake while an accepted move gesture
/// holds the loop: a separate owned click-through nonactivating filled
/// target-slot surface ABOVE windows (KWin overlay-item analogue).
///
/// Mechanical renderer only (stage 4a): the core owns the pointer target,
/// the overlay shape, and every content decision. This refresh applies the
/// native fences (single open gesture, Esc, START lifetime identity, fresh
/// observation) then runs the ordinary observation tick — whose capture
/// already carries the Updated ingress — and renders the core-published
/// drop overlay. Refusals (including the core's own zero/outside/float/
/// revision holds) hide with no rectangle. Never focuses, never writes
/// geometry, never touches topology: the only effect is the owned overlay
/// surface, posted in physical coordinates.
///
/// Cross-output points take the same path: the pointer output's current
/// view scopes the core resolution, and the reply carries the destination
/// domain. No adapter output selection, no inset checks, no size gates.
pub(super) fn refresh_drag_preview(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
) {
    refresh_drag_preview_with_cursor(
        state,
        me,
        store,
        dir,
        fulls,
        areas,
        super::observation::sample_cursor,
    );
}

pub(super) fn refresh_drag_preview_with_cursor(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    sample_cursor: impl FnOnce() -> Option<(i32, i32)>,
) {
    use crate::active_border_sys::PREVIEW_DEFAULT_ARGB;
    // Suspended (or foreign-elevated) turns never preview: no overlay work
    // runs under a foreign focused game or elevated foreground, and the
    // game lane unsamples the cursor entirely (the core game pause stays
    // the second fence).
    if state.suspended || suspend_read(state, me, fulls).veto.block || foreground_elevated(me) {
        hide_preview(state, "suspended");
        state.cursor_wake.set_drag(0, std::time::Instant::now());
        return;
    }
    // Open gestures only: managed, held, with START capture.
    let mut movers: Vec<u64> = state
        .active
        .iter()
        .copied()
        .filter(|hwnd| state.managed.contains(hwnd) && state.gesture_before.contains_key(hwnd))
        .collect();
    movers.sort_unstable();
    // Preview-unrelated holds (no START capture, e.g. unmanaged races)
    // never keep a rectangle.
    for hwnd in state.active.iter().copied().collect::<Vec<_>>() {
        if !movers.contains(&hwnd) && state.preview_bound.remove(&hwnd).is_some() {
            state.gesture_start_cursor.remove(&hwnd);
            state.gesture_started_sent.remove(&hwnd);
        }
    }
    if movers.is_empty() {
        // No open move: late samples after Finish must never render.
        if render_carrier_visible(state, RenderCarrier::Preview) || !state.preview_bound.is_empty()
        {
            hide_preview(state, "idle");
        }
        state.preview_bound.clear();
        state.cursor_wake.set_drag(0, std::time::Instant::now());
        return;
    }
    // One gesture at a time by construction; extra entries fail closed
    // with no preview until settle.
    if movers.len() > 1 {
        hide_preview(state, "multi-gesture");
        state.preview_bound.clear();
        state.cursor_wake.set_drag(0, std::time::Instant::now());
        for hwnd in movers {
            state.gesture_start_cursor.remove(&hwnd);
            state.gesture_started_sent.remove(&hwnd);
        }
        return;
    }
    let hwnd = movers[0];
    // Logical cancel hides IMMEDIATELY, never waiting for the modal
    // loop to end it.
    if state.esc_latched.contains(&hwnd) {
        hide_preview(state, "esc-cancelled");
        state.preview_bound.remove(&hwnd);
        state.gesture_preview_start.remove(&hwnd);
        state.gesture_start_cursor.remove(&hwnd);
        state.cursor_wake.set_drag(0, std::time::Instant::now());
        return;
    }
    // START-frozen source binding (token, output/workspace): bound at
    // START, never rebound. The core owns every drift decision from the
    // staged observation; this only proves the mover is still the START
    // lifetime before spending an observation tick on it.
    let Some(start) = state.gesture_preview_start.get(&hwnd).cloned() else {
        hide_preview(state, "no-start");
        state.cursor_wake.set_drag(0, std::time::Instant::now());
        return;
    };
    // Native lifetime fence against the START snapshot: the fresh window
    // must still match the START-time identity snapshot plus the live
    // member lifetime tag and the member token. Anything else hides with
    // no preview and no overlay work; the END path owns the settle.
    if !preview_lifetime_ok(state, me, hwnd, &start) {
        if let Some(bound) = state.preview_bound.get_mut(&hwnd) {
            bound.hover_prior = None;
        }
        hide_preview(state, "identity-changed");
        state.preview_bound.remove(&hwnd);
        state.cursor_wake.set_drag(0, std::time::Instant::now());
        return;
    }
    // Fresh observation for the world preview below; enumeration
    // failure hides (never a lingering rectangle on incomplete input).
    // Demand is retained across a failed enumeration only while live
    // settings hold and the armed identity is still this exact open
    // gesture: a transient failure keeps Raw Input wakes coming so
    // the next good sample can present, without retiring the
    // identity (a retired identity can never rearm for this gesture).
    // Every other shape at this edge (never armed, proof path, or a
    // superseded identity) disarms as before.
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut retained: Vec<RetainedRow> = Vec::new();
    let Some(observed) = state.observe(me, fulls, &mut skipped, &mut retained) else {
        hide_preview(state, "observe-failed");
        let keep_demand = state.settings_live.is_some()
            && state
                .gesture_seq
                .get(&hwnd)
                .copied()
                .is_some_and(|gid| state.cursor_wake.armed_drag_gid() == gid);
        if !keep_demand {
            state.cursor_wake.set_drag(0, std::time::Instant::now());
        }
        return;
    };
    let correlation = state.correlation();
    if !state
        .member_tokens
        .values()
        .any(|token| token == &start.token)
    {
        hide_preview(state, "unmanaged");
        state.preview_bound.remove(&hwnd);
        state.cursor_wake.set_drag(0, std::time::Instant::now());
        return;
    }
    // The 100ms pump already coalesces on the latest pointer; every
    // reaching sample re-resolves so fresh size-hint changes update the
    // preview even while the pointer is static.
    state
        .preview_bound
        .entry(hwnd)
        .or_insert(PreviewBound { hover_prior: None });
    // Normalized preview (stage 4a): the tick's capture already carries
    // the Updated ingress for this open gesture, so the observation tick
    // alone resolves the core drop target and publishes the drop-overlay
    // shape. The carried hover prior lives in the core session; the bound
    // below only mirrors the result for change-only rendering.
    let Some(source_wire) = state.wire_of(&start.output) else {
        hide_preview(state, "unknown-output");
        state.preview_bound.remove(&hwnd);
        state.cursor_wake.set_drag(0, std::time::Instant::now());
        return;
    };
    let source_key = tiler_core::session::DomainKey {
        output: tiler_core::directional::OutputId(source_wire),
        workspace: tiler_core::directional::WorkspaceId(start.workspace.clone()),
    };
    // Single drag-demand arm point: native lifetime, token scope,
    // enumeration, and output topology have just been proven for this
    // exact gesture in this sample, so coalesced motion may wake
    // registration under its identity. Every rejection above disarms
    // instead; a failed enumeration never arms here, though it
    // retains an already-armed identity for this exact gesture (see
    // the observe-failed edge above) so the next good sample may
    // re-prove and present. Proof paths (no live settings) never
    // arm, matching the tick's explicit disarm there. Downstream core
    // refusals (zero/outside geometry, suspended output) hide the
    // preview only; demand persists for the next sample exactly as
    // the 100 ms timer does.
    if state.settings_live.is_some()
        && let Some(gid) = state.gesture_seq.get(&hwnd).copied()
    {
        state.cursor_wake.set_drag(gid, std::time::Instant::now());
    }
    let foreground = crate::ffi::foreground_window();
    // One normalized sample per capture, never a raw read: out-of-bound
    // values drop to `None` so they cannot refuse a report or steer the target.
    let cursor = sample_cursor();
    let reply = super::world_tick::run_observation_tick(
        state, me, store, dir, &observed, &retained, areas, foreground, fulls, cursor,
    );
    // Core-owned focused-fullscreen suspension: no preview paints on the
    // suspended output, and the retained surface hides before geometry or
    // any renderer work.
    if hide_for_suspended_output(state, reply.as_ref(), hwnd) {
        return;
    }
    // Source fence on the correlated result (START bound): a stale result
    // after Finish, drift, or a mover swap never renders.
    let gesture_id = state.gesture_seq.get(&hwnd).copied();
    let Some((rect, next_prior, preview_id)) = reply.as_ref().and_then(|reply| {
        let preview = reply.drag_preview.as_ref()?;
        preview_binding_matches(preview.id, &preview.source, gesture_id, &source_key)
            .then(|| (preview.rect, preview.hover.clone(), preview.id))
    }) else {
        if let Some(bound) = state.preview_bound.get_mut(&hwnd) {
            bound.hover_prior = None;
        }
        hide_preview(state, "refused");
        return;
    };
    if rect.w <= 0 || rect.h <= 0 {
        if let Some(bound) = state.preview_bound.get_mut(&hwnd) {
            bound.hover_prior = None;
        }
        hide_preview(state, "geometry");
        return;
    }
    // Carry the exact sticky hover prior into the next sample and
    // the final drop (the core owns the hover semantics; this
    // only forwards the opaque value).
    let prior_desc = preview_prior_desc(&next_prior);
    let suspended_out = reply
        .as_ref()
        .and_then(|reply| reply.presentation.suspended_output.as_ref())
        .map(|output| output.0.clone());
    if let Some(bound) = state.preview_bound.get_mut(&hwnd) {
        bound.hover_prior = next_prior;
    }
    let probe = hwnd as isize as HWND;
    #[cfg(test)]
    let scripted_probe = super::observe::drag_preview_probe_scripted(hwnd);
    #[cfg(test)]
    let observed = match scripted_probe {
        Some(Some(window)) => Ok(window),
        Some(None) => Err(super::observe::ObserveFailure::Unknown),
        None => observe_window(
            probe,
            me,
            fulls,
            &mut state.tokens,
            super::trace::ObserveSite::DragPreview,
        ),
    };
    #[cfg(not(test))]
    let observed = observe_window(
        probe,
        me,
        fulls,
        &mut state.tokens,
        super::trace::ObserveSite::DragPreview,
    );
    let live_frame = match observed {
        Ok(window) => window,
        Err(_) => {
            hide_preview(state, "no-target");
            // This sample armed demand above before the target probe
            // failed; disarm now so a dead target never keeps waking
            // the loop until some later tick notices.
            state.cursor_wake.set_drag(0, std::time::Instant::now());
            return;
        }
    };
    if state.render_bridge.is_some() {
        let lifetime = WindowLifetime {
            pid: live_frame.identity.pid,
            creation: live_frame.identity.process_creation.clone(),
            member_tag: crate::product_hide::sys::read_member_tag(hwnd),
        };
        post_preview_frame(
            state,
            rect,
            PREVIEW_DEFAULT_ARGB,
            &start.token,
            hwnd,
            lifetime,
            foreground_lifetime(me),
            correlation.as_str(),
            &prior_desc,
        );
        // The ack row proves what the renderer painted but carries no core
        // preview id; this owner-thread post row joins the two by the shared
        // correlation, so the live proof can bind the painted surface back
        // to the accepted preview id.
        if state.trace {
            log_json_at(
                &state.log_path,
                serde_json::json!({
                    "event": "drag-preview-post",
                    "tick": state.tick,
                    "correlation": correlation.as_str(),
                    "window": start.token,
                    "rect": [rect.x, rect.y, rect.w, rect.h],
                    "preview_id": preview_id,
                    "gesture_id": gesture_id,
                    "suspended_out": suspended_out,
                }),
            );
        }
        return;
    }
    let outcome =
        state
            .preview_overlay
            .show_fill_above(rect, PREVIEW_DEFAULT_ARGB, &start.token, hwnd);
    let checksum = state.preview_overlay.snapshot()["dib_checksum"].clone();
    let signature = format!(
        "shown:{}:{},{},{},{}:{checksum}",
        start.token, rect.x, rect.y, rect.w, rect.h
    );
    let changed = state.preview_last.as_deref() != Some(signature.as_str());
    if changed {
        state.preview_last = Some(signature);
    }
    let outcome_name = match outcome {
        OverlayOutcome::Shown => "shown",
        OverlayOutcome::Redrew => "redrew",
        OverlayOutcome::Moved => "moved",
        OverlayOutcome::Unchanged => "unchanged",
        OverlayOutcome::Hidden => "hidden",
    };
    if render_same_thread_gate(
        state,
        RenderCarrier::Preview,
        start.token.as_str(),
        Instant::now(),
        changed || state.trace,
        same_thread_sample(
            outcome_name,
            start.token.clone(),
            [rect.x, rect.y, rect.w, rect.h],
            String::new(),
            checksum.as_str().unwrap_or_default().to_owned(),
        ),
    ) {
        return;
    }
    if changed || state.trace {
        log_json_at(
            &state.log_path,
            serde_json::json!({
                "event": "drag-preview",
                "tick": state.tick,
                "correlation": correlation.as_str(),
                "outcome": match outcome {
                    OverlayOutcome::Shown => "shown",
                    OverlayOutcome::Redrew => "redrew",
                    OverlayOutcome::Moved => "moved",
                    OverlayOutcome::Unchanged => "unchanged",
                    OverlayOutcome::Hidden => "hidden",
                },
                "window": start.token,
                "rect": [rect.x, rect.y, rect.w, rect.h],
                "hover_prior": prior_desc,
                "preview_id": preview_id,
                "gesture_id": gesture_id,
                "suspended_out": suspended_out,
            }),
        );
    }
}

#[cfg(test)]
mod preview_binding_tests {
    use super::preview_binding_matches;
    use tiler_core::directional::{OutputId, WorkspaceId};
    use tiler_core::session::DomainKey;
    fn domain() -> DomainKey {
        DomainKey {
            output: OutputId("o1".to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        }
    }
    fn other() -> DomainKey {
        DomainKey {
            output: OutputId("o1".to_owned()),
            workspace: WorkspaceId("ws-2".to_owned()),
        }
    }

    #[test]
    fn exact_id_and_source_passes() {
        assert!(preview_binding_matches(7, &domain(), Some(7), &domain()));
    }

    #[test]
    fn wrong_id_fails() {
        assert!(!preview_binding_matches(8, &domain(), Some(7), &domain()));
    }

    #[test]
    fn wrong_source_fails() {
        assert!(!preview_binding_matches(7, &other(), Some(7), &domain()));
    }

    #[test]
    fn missing_gesture_id_fails() {
        assert!(!preview_binding_matches(7, &domain(), None, &domain()));
    }

    fn suspended_reply(
        preview_output: &str,
        suspended_output: Option<&str>,
    ) -> tiler_core::world_report::WorldReplyV4 {
        use tiler_core::directional::WindowId;
        use tiler_core::world_report::{
            BorderHideReasonV4, BorderPresentationV4, DragPreviewV4, WorldPresentationV4,
        };
        let domain = DomainKey {
            output: OutputId(preview_output.to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        };
        tiler_core::world_report::WorldReplyV4 {
            contract_version: tiler_core::world_report::WORLD_CONTRACT_VERSION,
            adapter_incarnation: "adapter-1".to_owned(),
            core_generation: "gen-1".to_owned(),
            request_id: "req-1".to_owned(),
            based_on_observation_seq: 1,
            state_revision: 1,
            ready: true,
            command_consumed: false,
            scopes: Vec::new(),
            workspaces: Vec::new(),
            outputs: Vec::new(),
            windows: Vec::new(),
            transfers: Vec::new(),
            focus_request: None,
            drag_preview: Some(DragPreviewV4 {
                id: 1,
                rect: tiler_core::geometry::Rect {
                    x: 0,
                    y: 0,
                    w: 100,
                    h: 100,
                },
                hover: None,
                domain: domain.clone(),
                source: domain,
                target: WindowId("w1".to_owned()),
                revision: 1,
            }),
            gesture_settled: None,
            operation_settled: Vec::new(),
            native_creations: Vec::new(),
            warp_request: None,
            presentation: WorldPresentationV4 {
                foreground: String::new(),
                rev: 0,
                suspended_output: suspended_output.map(|out| OutputId(out.to_owned())),
                border: BorderPresentationV4 {
                    visible: false,
                    reason: Some(BorderHideReasonV4::NoTarget),
                    subject: None,
                    outsets: None,
                    width: None,
                    radius: None,
                    witness: None,
                },
                underlay: tiler_core::world_presentation::PresentationUnderlay::default(),
                pager: Vec::new(),
            },
            intent_desired: Vec::new(),
            switch_settled: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn suspended_output_hides_preview_without_painting() {
        use super::super::rmax03_adapter_tests::test_state;
        use super::hide_for_suspended_output;
        // The preview's own resolution domain names DEV1; the core suspended
        // DEV1, so the gate hides before any geometry/paint.
        let reply = suspended_reply("DEV1", Some("DEV1"));
        let mut state = test_state();
        assert!(hide_for_suspended_output(&mut state, Some(&reply), 77));
        assert_eq!(
            state.preview_last.as_deref(),
            Some("hidden:suspended"),
            "the core's suspension verdict hides the preview"
        );
        assert!(
            !state.preview_overlay.is_visible(),
            "no preview paints on the suspended output"
        );
        // Suspension of a different output (or no verdict) keeps the preview.
        let other = suspended_reply("DEV1", Some("DEV2"));
        let mut state = test_state();
        assert!(!hide_for_suspended_output(&mut state, Some(&other), 77));
        assert!(state.preview_last.is_none());
        let unsuspended = suspended_reply("DEV1", None);
        let mut state = test_state();
        assert!(!hide_for_suspended_output(
            &mut state,
            Some(&unsuspended),
            77
        ));
        assert!(state.preview_last.is_none());
    }
}
