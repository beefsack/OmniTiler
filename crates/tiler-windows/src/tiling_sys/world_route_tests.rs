//! World route smoke test (offline only): the test-only Windows route
//! captures source-first observations, envelopes a native-free report,
//! and sequences it through the core engine. Receipts echo proven state
//! only (never desire): a fresh bootstrap proves nothing, a proven view
//! echoes, and a commanded-but-unapplied target flight persists. The
//! offline facade actuates the desired snapshot against fresh proof.
//! No HWNDs, hooks, or live effects.

use super::observe::OwnerWaitCounts;
use super::owner_work::OwnerWorkGuard;
use super::pending_seams::{
    clear_pending_seams, inject_pending_elevated, inject_pending_foreground,
    inject_pending_observe, inject_pending_suspend,
};
use super::rmax03_adapter_tests::test_state;
use super::run_loop_tick::{TickFlow, run_active_tick};
use super::world_capture::capture_world;
use super::world_diff::{FakeNative, FreshHost, HostDiff, NativeOps, apply_world_reply};
use super::world_sequencer::{AckOutcome, WorldSequencer};
use super::{MonitorArea, ObservedTarget, ObservedWindow, RetainedRow};
use crate::snapkey::{QueuedWorkspaceIntent, SnapEdge, WorkspaceOp};
use tiler_core::geometry::Rect;
use tiler_core::world_engine::WorldOutcome;

fn area() -> MonitorArea {
    MonitorArea {
        device: "DEV1".to_owned(),
        work: Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 560,
        },
        full: Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        },
        dpi: 96,
    }
}

fn plain_facts() -> crate::tiling::WindowFacts {
    crate::tiling::WindowFacts {
        visible: true,
        minimized: false,
        maximized: false,
        cloaked: false,
        elevated: false,
        shell_kind: crate::tiling::ShellKind::Clear,
        tool_window: false,
        owned: false,
        captionless_fullscreen: false,
        no_activate: false,
        topmost: false,
        dialog: false,
    }
}

fn observed_window() -> ObservedWindow {
    let visible = Rect {
        x: 0,
        y: 0,
        w: 200,
        h: 200,
    };
    let outer = Rect {
        x: -8,
        y: -8,
        w: 216,
        h: 216,
    };
    ObservedWindow {
        hwnd: 101,
        token: "w1".to_owned(),
        outer,
        visible,
        insets: crate::tiling::FrameInsets::measure(outer, visible),
        identity: ObservedTarget {
            hwnd: 101,
            pid: 202,
            process_creation: "proc-1".to_owned(),
            exe_path: "C:\\Apps\\app.exe".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
        },
        facts: plain_facts(),
        member_tag: Some("tag-1".to_owned()),
    }
}

#[test]
fn native_free_route_captures_sequences_actuates_and_echoes_views() {
    let mut state = test_state();
    state.ensure_device("DEV1");
    let key = crate::native_guards::WindowKey {
        hwnd: 101,
        pid: 202,
        creation: "proc-1".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-1".to_owned());
    // Production records the empty-hints read (`rows.rs` stores
    // `WindowSizeHints::none()` for a successful no-hint read); leaving it
    // `None` here would fabricate unreadability the adapter never sees.
    state.hint_logged.insert(
        "w1".to_owned(),
        tiler_core::size_hints::WindowSizeHints::none(),
    );
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: 202,
            process_creation: "proc-1".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    let observed = vec![observed_window()];
    let retained: Vec<RetainedRow> = Vec::new();
    let areas = vec![area()];
    let mut seq = WorldSequencer::bootstrap("adapter-1", "gen-1").expect("bootstrap");
    // Discovery hands out generation-bound bootstrap with no desired state.
    let bootstrap = seq.bootstrap_reply("req-0");
    assert!(!bootstrap.ready);
    assert!(bootstrap.workspaces.is_empty());
    assert_eq!(seq.adapter_incarnation(), "adapter-1");
    assert_eq!(seq.core_generation(), "gen-1");
    assert_eq!(seq.current_obs(), 0);
    assert_eq!(seq.next_request_seq(), 1);
    assert_eq!(seq.next_command_seq(), 1);
    assert!(!seq.has_flight());
    assert!(!seq.in_catchup());
    assert!(!seq.is_ready());

    // First dispatch: the visible member proves the active view, so the
    // report carries a truthful view receipt (never echoed desire). The
    // core bootstraps logical state from the live screens.
    let out_token = state.output_token("DEV1");
    let report = seq
        .try_dispatch(
            &state.inputs(),
            Some(&observed),
            &retained,
            &areas,
            0,
            0,
            None,
            None,
        )
        .expect("dispatch");
    assert_eq!(report.windows.len(), 1);
    assert_eq!(report.windows[0].window.0, "w1");
    let reply = match seq.deliver(&report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert!(reply.ready);
    assert!(!reply.workspaces.is_empty());
    match seq.ack(&reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }
    assert!(seq.is_ready());
    assert!(seq.last_desired().is_some());
    assert_eq!(seq.last_accepted_rev(), reply.state_revision);
    assert_eq!(seq.last_accepted_obs(), 0);
    assert_eq!(seq.last_accepted_req(), "req-1");
    assert_eq!(seq.flight_command_seq(), None);

    // Second dispatch still proves nothing: visibility alone is never a
    // receipt, so the report stays receipt-free instead of echoing desire.
    seq.invalidate();
    let second = seq
        .try_dispatch(
            &state.inputs(),
            Some(&observed),
            &retained,
            &areas,
            0,
            0,
            None,
            None,
        )
        .expect("dispatch");
    let geometry_reply = match seq.deliver(&second) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    match seq.ack(&geometry_reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }

    // A desired view never settles the retained flight without observed
    // application: command a selection of an INACTIVE core-minted
    // workspace, ack the desire, then prove the next report (still
    // receipt-free) keeps the flight with no replay. Nothing here echoes
    // desire: the receipts stay empty because no native arrival proved.
    let current = geometry_reply
        .outputs
        .iter()
        .find(|o| o.output.0 == state.output_token("DEV1"))
        .and_then(|o| o.logical_view.clone())
        .expect("current view");
    let target = geometry_reply
        .workspaces
        .iter()
        .find(|row| row.output.0 == state.output_token("DEV1") && row.id != current)
        .map(|row| row.id.clone())
        .expect("second logical workspace");
    seq.invalidate();
    let commanded = seq
        .try_dispatch(
            &state.inputs(),
            Some(&observed),
            &retained,
            &areas,
            0,
            0,
            Some(tiler_core::world_report::WorldCommand::SelectWorkspace {
                output: tiler_core::directional::OutputId(state.output_token("DEV1")),
                workspace: tiler_core::directional::WorkspaceId(target.clone()),
            }),
            None,
        )
        .expect("command dispatch");
    // The command report still proves the actual (old) view, never the
    // desired one.
    let reply = match seq.deliver(&commanded) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert!(
        reply.transfers.iter().any(|t| t.target_workspace == target),
        "view flight retained, got {:?}",
        reply.transfers
    );
    match seq.ack(&reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }
    // The command report still proves nothing new (no native arrival
    // happened), never the desired target: the flight persists with no
    // re-actuation.
    seq.invalidate();
    let pending = seq
        .try_dispatch(
            &state.inputs(),
            Some(&observed),
            &retained,
            &areas,
            0,
            0,
            None,
            None,
        )
        .expect("dispatch");
    let reply = match seq.deliver(&pending) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert!(
        reply.transfers.iter().any(|t| t.target_workspace == target),
        "flight held without readback, got {:?}",
        reply.transfers
    );
    match seq.ack(&reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }
    // The proven old view (never the desired target) never replays the
    // flight and never settles it: the offline facade performs no view
    // actuation here (live view actuation is the production `LiveNative`
    // path, not invented here).
    seq.invalidate();
    let unrelated = seq
        .try_dispatch(
            &state.inputs(),
            Some(&observed),
            &retained,
            &areas,
            0,
            0,
            None,
            None,
        )
        .expect("dispatch");
    let reply = match seq.deliver(&unrelated) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert!(
        reply.transfers.iter().any(|t| t.target_workspace == target),
        "missing proof holds flight, got {:?}",
        reply.transfers
    );
    match seq.ack(&reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }

    // The flight converges when the view actually actuates: apply the
    // select reply through the facade (the offline stand-in for the
    // production `LiveNative` pass), plant the view receipt that
    // actuation proves, and the next report echoes the new view while the
    // core settles the flight. Nothing here is desire: the facade really
    // switched the offline views map, and the planted receipt mirrors the
    // read-back proof `LiveNative` would have recorded (covered genuinely
    // by the world_native receipt tests).
    let captured = capture_world(&state.inputs(), Some(&observed), &retained, &areas, 0);
    let fresh = FreshHost::from_sources(&state.inputs(), &observed, &retained, &captured);
    let mut vnative = FakeNative::seeded(&fresh);
    let mut vdiff = HostDiff::new("adapter-1", "gen-1");
    vdiff.gate.current_obs = unrelated.observation_seq;
    let mut vmembers = Vec::new();
    let mut vviews = Vec::new();
    let vstats = apply_world_reply(
        &mut vdiff,
        &reply,
        &fresh,
        &mut vnative,
        &mut Vec::new(),
        &mut vmembers,
        &mut vviews,
        0,
    );
    assert_eq!(vstats.view_writes, 1, "stats: {vstats:?}");
    let view_op = reply
        .transfers
        .iter()
        .find(|t| t.target_workspace == target)
        .map(|t| t.operation_id.clone())
        .expect("view flight");
    assert!(
        vviews.iter().any(|a| {
            a.operation_id == view_op
                && a.target_output.0 == out_token
                && a.post.as_deref() == Some(target.as_str())
        }),
        "view actuation proves: {vviews:?}"
    );
    vdiff.gate.note_applied(&reply);
    for attempt in vdiff.take_visibility_attempts() {
        seq.note_visibility_attempt(attempt);
    }
    state
        .applied_views
        .insert(out_token.clone(), target.clone());
    seq.invalidate();
    let echoed = seq
        .try_dispatch(
            &state.inputs(),
            Some(&observed),
            &retained,
            &areas,
            0,
            0,
            None,
            None,
        )
        .expect("dispatch");
    let reply = match seq.deliver(&echoed) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert!(
        reply.transfers.iter().all(|t| t.target_workspace != target),
        "proven arrival settles the flight, got {:?}",
        reply.transfers
    );
    match seq.ack(&reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }
    // Nothing outstanding: no dirty work remains.
    let captured = capture_world(&state.inputs(), Some(&observed), &retained, &areas, 0);
    assert!(seq.outstanding_closes(&captured).is_empty());
    assert!(!seq.is_dirty(&captured));
    // The offline facade applies the pure-observation reply against fresh
    // proof; the selection above already landed.
    let fresh = FreshHost::from_sources(&state.inputs(), &observed, &retained, &captured);
    let mut native = FakeNative::seeded(&fresh);
    let mut diff = HostDiff::new("adapter-1", "gen-1");
    diff.gate.current_obs = second.observation_seq;
    let stats = apply_world_reply(
        &mut diff,
        &geometry_reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    // The pure-observation reply carries the single placement the core
    // computed from the readable facts, so the facade actuates exactly that
    // geometry write and holds nothing.
    assert_eq!(stats.geometry_writes, 1, "stats: {stats:?}");
    assert_eq!(stats.held, 0, "stats: {stats:?}");
    diff.gate.note_applied(&geometry_reply);
    // A racing native invalidation stops the pass before any setter.
    native.pending_invalidation = true;
    let stats = apply_world_reply(
        &mut diff,
        &geometry_reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert!(stats.stopped_mid_apply, "stats: {stats:?}");
    assert_eq!(stats.geometry_writes, 0, "stats: {stats:?}");
    // Raw attempts stage for the next report; a lost flight stays dirty.
    seq.note_frame_attempt(tiler_core::world_report::FrameAttempt {
        window: tiler_core::directional::WindowId("w1".to_owned()),
        target: Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
        disposition: tiler_core::world_report::FrameSetter::Accepted,
        readback: None,
        dpi_before: None,
        dpi_after: None,
        attempt_id: 0,
        attempt_ms: Some(7),
        purpose: tiler_core::world_report::FramePurpose::Layout,
    });
    assert_eq!(seq.pending_frames_len(), 1);
    seq.invalidate();
    let third = seq
        .try_dispatch(
            &state.inputs(),
            Some(&observed),
            &retained,
            &areas,
            0,
            0,
            None,
            None,
        )
        .expect("dispatch");
    assert!(seq.has_flight());
    assert!(seq.note_rejected_or_lost("gen-1", &third.request_id));
    assert!(!seq.has_flight());
    assert!(seq.in_catchup());
    assert!(seq.in_catchup());
    // Close receipts prune only exact delivered pairs.
    let mut pending = std::collections::BTreeMap::new();
    let homing = crate::tiling_sys::retained::PendingClosed {
        output: "DEV1".to_owned(),
        workspace: current.clone(),
    };
    pending.insert("w9".to_owned(), homing.clone());
    let ack_receipt = super::world_sequencer::AckReceipt {
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        request_id: "req-x".to_owned(),
        closed_acked: vec![("w9".to_owned(), homing)],
        frames_acked: Vec::new(),
        members_acked: Vec::new(),
    };
    let pruned = seq.apply_close_receipt(&mut pending, &ack_receipt);
    assert_eq!(pruned, vec!["w9".to_owned()]);
    assert!(pending.is_empty());
    let _ = (&mut native) as &mut dyn NativeOps;
}

fn route_me() -> crate::model::ProcessIdentity {
    crate::model::ProcessIdentity {
        pid: 1,
        process_creation: "owner-1".to_owned(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Owner\\owner.exe".to_owned(),
    }
}

fn route_dirs(
    name: &str,
) -> (
    std::path::PathBuf,
    crate::storage::LedgerStore,
    Vec<MonitorArea>,
    Vec<Rect>,
) {
    let dir = std::env::temp_dir().join(format!(
        "omnitiler-world-route-{name}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let store = crate::storage::LedgerStore::open(&dir).expect("ledger temp dir");
    let areas = vec![area()];
    let fulls = vec![Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 600,
    }];
    (dir, store, areas, fulls)
}

#[test]
fn production_observation_tick_proves_nothing_on_unreadable_natives() {
    // Actual production tick (`run_observation_tick`) with synthetic
    // members on fake HWNDs: admission's real native gates fail closed
    // (no bindings possible on numbers no window owns), capture still
    // facts the rows, the core still converges and homes them, but every
    // `LiveNative` read-back fails so the applied receipt maps stay empty.
    // No crash, no fabrication: the reply converges while proving nothing.
    let mut state = test_state();
    state.ensure_device("DEV1");
    let key = crate::native_guards::WindowKey {
        hwnd: 101,
        pid: 202,
        creation: "proc-1".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-1".to_owned());
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: 202,
            process_creation: "proc-1".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    let observed = vec![observed_window()];
    let (dir, store, areas, fulls) = route_dirs("obs-tick");
    let reply = super::world_tick::run_observation_tick(
        &mut state,
        &route_me(),
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("tick converges");
    assert!(reply.ready);
    assert!(
        state.applied_homing.is_empty(),
        "unreadable natives prove no homing: {:?}",
        state.applied_homing
    );
    assert!(
        state.applied_views.is_empty(),
        "unreadable natives prove no view: {:?}",
        state.applied_views
    );
    assert!(
        state.member_home(&key).is_some(),
        "core still homes the member"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn production_tick_captures_paired_proof_under_trace_only() {
    // Blocker shape at tick level: a quiet accept (no writes, no hover)
    // stays silent on the ordinary world log, yet captures its exact
    // report-bound proof row under trace; trace-off captures nothing.
    fn seeded_trace_state(trace: bool) -> super::TileLoop {
        let mut state = test_state();
        state.trace = trace;
        state.ensure_device("DEV1");
        let key = crate::native_guards::WindowKey {
            hwnd: 101,
            pid: 202,
            creation: "proc-1".to_owned(),
        };
        state.member_tokens.insert(key.clone(), "w1".to_owned());
        state.member_tags.insert(key.clone(), "tag-1".to_owned());
        state.member_identity.insert(
            key.clone(),
            crate::model::ProcessIdentity {
                pid: 202,
                process_creation: "proc-1".to_owned(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Apps\\app.exe".to_owned(),
            },
        );
        state
    }
    let mut state = seeded_trace_state(true);
    let observed = vec![observed_window()];
    let (dir, store, areas, fulls) = route_dirs("trace-proof");
    let me = route_me();
    let first = super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("seed tick converges");
    let proof = state.world.trace_proof().expect("proof captured").clone();
    assert_eq!(proof["event"], serde_json::json!("world-apply"));
    assert_eq!(proof["revision"], serde_json::json!(first.state_revision));
    assert_eq!(
        proof["observation"],
        serde_json::json!(first.based_on_observation_seq)
    );
    assert_eq!(
        proof["request"],
        serde_json::json!(first.request_id.clone())
    );
    assert_eq!(proof["geometry_status"], serde_json::json!("paired"));
    let _ = std::fs::remove_dir_all(&dir);
    // Trace-off captures nothing, even on a fresh accept.
    let mut dark = seeded_trace_state(false);
    let (dir2, store2, areas2, fulls2) = route_dirs("trace-proof-dark");
    let _ = super::world_tick::run_observation_tick(
        &mut dark,
        &me,
        &store2,
        &dir2,
        &observed,
        &[],
        &areas2,
        0,
        &fulls2,
        None,
    )
    .expect("dark tick converges");
    assert!(dark.world.trace_proof().is_none());
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn production_select_route_reports_honest_outcome_without_proof() {
    // Actual production select route (`workspace_do_select`) through the
    // world tick with synthetic members on fake HWNDs: the command
    // dispatches, delivers, and applies against real (fail-closed)
    // natives; the view never actuates (every hide leg fails identity
    // proof), so no receipt proves and the effect stays honest (`ok`
    // means sequencer-accepted and applied, never a claim of native
    // arrival). The unproven flight stays retained in the core.
    let mut state = test_state();
    state.ensure_device("DEV1");
    let key = crate::native_guards::WindowKey {
        hwnd: 101,
        pid: 202,
        creation: "proc-1".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-1".to_owned());
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: 202,
            process_creation: "proc-1".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    let observed = vec![observed_window()];
    let (dir, store, areas, fulls) = route_dirs("select-route");
    let me = route_me();
    let first = super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("seed tick converges");
    assert!(first.ready);
    // Logical authority: the target is a core-minted id from the live
    // engine ring, never an adapter-invented name.
    let out = state.output_token("DEV1");
    let current = state
        .world
        .engine()
        .logical_view(&out)
        .expect("current view");
    let target = state
        .world
        .engine()
        .logical_ring(&out)
        .into_iter()
        .find(|id| id != &current)
        .expect("second workspace");
    let mut observed = vec![observed_window()];
    let ctx = super::ActionCtx {
        correlation: "route-test-select".to_owned(),
        tick: 0,
        queued_at: std::time::Instant::now(),
        start: std::time::Instant::now(),
    };
    let effect = super::workspace_do_select(
        &mut state,
        &me,
        &store,
        &dir,
        &fulls,
        &areas,
        &mut observed,
        &[],
        "DEV1",
        &target,
        None,
        &ctx,
    );
    assert_eq!(effect.outcome, "ok", "effect: {:?}", effect.outcome);
    assert_eq!(effect.target_workspace, target);
    assert!(
        state.applied_views.is_empty(),
        "unactuated view proves nothing: {:?}",
        state.applied_views
    );
    let retained = state
        .world
        .last_reply()
        .expect("applied reply")
        .transfers
        .iter()
        .any(|t| t.target_workspace == target);
    assert!(retained, "unproven flight stays retained");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn production_send_route_reports_honest_outcome_without_proof() {
    // Actual production send route (`run_world_command` with `Send`)
    // through the world tick: the command delivers against the
    // core-minted ring, the unactuated transfer retains, and the reply
    // converges with no receipt proving native arrival (fake-HWND natives
    // fail every read-back). The `workspace_do_send` wrapper only adds the
    // ambient foreground read plus numbered-slot resolution, covered by the
    // CLI parse tests and core resolution tests.
    let mut state = test_state();
    state.ensure_device("DEV1");
    let key = crate::native_guards::WindowKey {
        hwnd: 101,
        pid: 202,
        creation: "proc-1".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-1".to_owned());
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: 202,
            process_creation: "proc-1".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    let observed = vec![observed_window()];
    let (dir, store, areas, fulls) = route_dirs("send-route");
    let me = route_me();
    let first = super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("seed tick converges");
    assert!(first.ready);
    // Target a core-minted workspace id different from the current view
    // (logical authority, never an adapter-invented name).
    let out = state.output_token("DEV1");
    let current = first
        .outputs
        .iter()
        .find(|o| o.output.0 == out)
        .and_then(|o| o.logical_view.clone())
        .expect("current view");
    let target = state
        .world
        .engine()
        .logical_ring(&out)
        .into_iter()
        .find(|id| id != &current)
        .expect("second workspace");
    // Production command path with a controlled foreground: the mover is
    // the focused window, so the core admits the send (the `workspace_do_send`
    // wrapper only adds the ambient foreground read plus numbered-slot
    // resolution, covered by the CLI parse tests and core resolution tests).
    let observed = vec![observed_window()];
    let reply = super::world_tick::run_world_command(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        101,
        &fulls,
        tiler_core::world_report::WorldCommand::Send {
            window: tiler_core::directional::WindowSubject::Window(
                tiler_core::directional::WindowId("w1".to_owned()),
            ),
            target_output: tiler_core::directional::OutputId(out.clone()),
            target_workspace: tiler_core::directional::WorkspaceId(target.clone()),
            follow: false,
        },
        None,
    );
    let reply = reply.expect("send converges").reply;
    assert!(reply.ready);
    assert!(
        state.applied_homing.is_empty(),
        "unactuated send proves no homing: {:?}",
        state.applied_homing
    );
    assert!(
        reply.transfers.iter().any(
            |t| matches!(&t.kind, tiler_core::world_report::TransferKind::Window(w) if w.0 == "w1")
                && t.target_workspace == target
        ),
        "unproven send flight stays retained, got {:?}",
        reply.transfers
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn arrival_reply(
    out: &str,
    rows: Vec<tiler_core::world_report::WindowDesire>,
) -> tiler_core::world_report::WorldReplyV4 {
    use tiler_core::world_report::{
        BorderHideReasonV4, BorderPresentationV4, ScopeAuthority as Auth, ScopeStatus,
        WorldPresentationV4,
    };
    tiler_core::world_report::WorldReplyV4 {
        contract_version: tiler_core::world_report::WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        request_id: "req-9".to_owned(),
        based_on_observation_seq: 9,
        state_revision: 9,
        ready: true,
        command_consumed: false,
        scopes: vec![ScopeStatus {
            scope: tiler_core::world_report::AuthorityScope::Workspace {
                output: tiler_core::directional::OutputId(out.to_owned()),
                workspace: tiler_core::directional::WorkspaceId("ws1".to_owned()),
            },
            authority: Auth::Controlled,
        }],
        workspaces: Vec::new(),
        outputs: Vec::new(),
        windows: rows,
        transfers: Vec::new(),
        focus_request: None,
        drag_preview: None,
        gesture_settled: None,
        operation_settled: Vec::new(),
        native_creations: Vec::new(),
        warp_request: None,
        presentation: WorldPresentationV4 {
            foreground: String::new(),
            rev: 0,
            suspended_output: None,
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

fn arrival_row(
    out: &str,
    ws: &str,
    token: &str,
    allocation: Option<Rect>,
    effective: Option<Rect>,
    frame_auth: tiler_core::world_report::ScopeAuthority,
    floating: bool,
) -> tiler_core::world_report::WindowDesire {
    tiler_core::world_report::WindowDesire {
        lifetime: tiler_core::directional::WindowId(token.to_owned()),
        output: tiler_core::directional::OutputId(out.to_owned()),
        workspace: ws.to_owned(),
        allocation,
        effective_frame: effective,
        frame_authority: frame_auth,
        membership_authority: tiler_core::world_report::ScopeAuthority::Controlled,
        floating,
        float_origin: None,
        frame_operation: None,
        command_seq: None,
        visibility: None,
        visibility_authority: tiler_core::world_report::ScopeAuthority::Untouched,
        state: Vec::new(),
    }
}

#[test]
fn drop_arrival_proves_frameless_floats_only_on_matching_receipts() {
    // Membership-only float lanes preserve their physical frame by design,
    // so arrival settles on the proven applied-homing receipt alone. No
    // live window is needed; a mismatched or absent receipt never proves.
    use tiler_core::world_report::ScopeAuthority as Auth;
    let mut state = test_state();
    state.ensure_device("DEV1");
    let out = state.output_token("DEV1");
    let me = route_me();
    let fulls = vec![Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 600,
    }];
    let areas = vec![area()];
    let reply = arrival_reply(
        &out,
        vec![arrival_row(
            &out,
            "ws1",
            "w1",
            None,
            None,
            Auth::Untouched,
            true,
        )],
    );
    let arrived = |state: &mut super::TileLoop, expect: Option<&str>| {
        super::drop_arrival_verified(state, &me, &fulls, &areas, &reply, "w1", 9999, expect)
    };
    assert!(!arrived(&mut state, None), "no receipt proves nothing");
    state
        .applied_homing
        .insert("w1".to_owned(), (out.clone(), "ws1".to_owned()));
    assert!(arrived(&mut state, None), "matching receipt proves");
    assert!(
        !arrived(&mut state, Some("OTHER")),
        "expected-device mismatch never proves"
    );
    state
        .applied_homing
        .insert("w1".to_owned(), (out.clone(), "ws2".to_owned()));
    assert!(!arrived(&mut state, None), "wrong workspace never proves");
    state.applied_homing.remove("w1");
    assert!(!arrived(&mut state, None), "removed receipt proves nothing");
    assert!(
        !super::drop_arrival_verified(&mut state, &me, &fulls, &areas, &reply, "w9", 9999, None),
        "unknown mover never proves"
    );
}

#[test]
fn drop_arrival_never_proves_from_allocation() {
    // The canonical slot is never the write target and never arrival
    // proof: only the published effective frame (tiled rows) or a proven
    // receipt (frameless lanes) settles. Fake-HWND natives fail every
    // fresh read-back, so framed rows hold offline.
    use tiler_core::world_report::ScopeAuthority as Auth;
    let mut state = test_state();
    state.ensure_device("DEV1");
    let out = state.output_token("DEV1");
    let me = route_me();
    let fulls = vec![Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 600,
    }];
    let areas = vec![area()];
    let slot = Rect {
        x: 0,
        y: 0,
        w: 400,
        h: 560,
    };
    // Fullscreen-style row: the slot is known but there is no frame
    // target and no frame authority. The slot alone never proves.
    let reply = arrival_reply(
        &out,
        vec![arrival_row(
            &out,
            "ws1",
            "w1",
            Some(slot),
            None,
            Auth::Untouched,
            false,
        )],
    );
    assert!(
        !super::drop_arrival_verified(&mut state, &me, &fulls, &areas, &reply, "w1", 9999, None),
        "allocation without a frame target never proves"
    );
    // Tiled row with a published target but no live window: the fresh
    // read-back fails closed instead of echoing the target.
    let reply = arrival_reply(
        &out,
        vec![arrival_row(
            &out,
            "ws1",
            "w1",
            Some(slot),
            Some(slot),
            Auth::Controlled,
            false,
        )],
    );
    assert!(
        !super::drop_arrival_verified(&mut state, &me, &fulls, &areas, &reply, "w1", 9999, None),
        "unreadable live frame never proves"
    );
    // Row homed on an unknown wire fails closed even with a receipt.
    let reply = arrival_reply(
        "o9",
        vec![arrival_row(
            "o9",
            "ws1",
            "w1",
            None,
            None,
            Auth::Untouched,
            true,
        )],
    );
    state
        .applied_homing
        .insert("w1".to_owned(), ("o9".to_owned(), "ws1".to_owned()));
    assert!(
        !super::drop_arrival_verified(&mut state, &me, &fulls, &areas, &reply, "w1", 9999, None),
        "unknown wire never proves"
    );
}

#[test]
fn busy_command_reports_unverified_not_cached_reply() {
    // A command that never dispatches (single-flight busy) must not
    // report the previous accepted reply as its outcome: the cached
    // reply acknowledges older work, never this command.
    let mut state = test_state();
    state.ensure_device("DEV1");
    let key = crate::native_guards::WindowKey {
        hwnd: 101,
        pid: 202,
        creation: "proc-1".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-1".to_owned());
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: 202,
            process_creation: "proc-1".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    let observed = vec![observed_window()];
    let (dir, store, areas, fulls) = route_dirs("busy-cmd");
    let me = route_me();
    super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("seed converges");
    assert!(
        state.world.last_reply().is_some(),
        "seed accepted a cached reply"
    );
    // Open a flight without acknowledging it: the next command dispatch
    // stays busy and the command never runs.
    {
        let super::TileLoop {
            ref mut world,
            ref member_tokens,
            ref member_identity,
            ref member_tags,
            ref member_rects,
            ref float_rects,
            ref hint_logged,
            ref born_fullscreen,
            ref born_first_exit,
            ref fixed_auto_seen,
            ref hidden_claims,
            ref minimized_omitted,
            ref pending_closed,
            ref scope,
            ref settings_live,
            ref output_tokens,
            ref monitor_identities,
            ref active_output,
            ref applied_homing,
            ref applied_views,
            ref active,
            ..
        } = state;
        world.invalidate();
        let inputs = super::TileLoop::owner_inputs(
            member_tokens,
            member_identity,
            member_tags,
            member_rects,
            float_rects,
            hint_logged,
            born_fullscreen,
            born_first_exit,
            fixed_auto_seen,
            hidden_claims,
            minimized_omitted,
            pending_closed,
            scope,
            settings_live,
            output_tokens,
            monitor_identities,
            active_output.as_str(),
            applied_homing,
            applied_views,
            active,
            None,
            None,
            None,
            None,
            false,
            String::new(),
            Vec::new(),
        );
        world
            .try_dispatch_observation(&inputs, Some(&observed), &[], &areas, 0, 0)
            .expect("flight opens");
    }
    let out = state.output_token("DEV1");
    let reply = super::world_tick::run_world_command(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        tiler_core::world_report::WorldCommand::SelectTrailing {
            output: Some(tiler_core::directional::OutputId(out)),
        },
        None,
    );
    assert!(
        reply.is_none(),
        "busy command must not replay the cached reply"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejected_command_catchup_never_strands_the_next_command() {
    use tiler_core::directional::WindowId;
    use tiler_core::world_report::{WorldCommand, WorldReplyV4};
    // Production-shaped catchup-starvation probe through the real
    // owner/command/scheduling path: three tiled windows bootstrap, valid
    // Left and Up from the bottom-right origin dispatch, an edge Right
    // core-rejects (arming observation-only catch-up), then Left and Up
    // from that same origin must dispatch with no unrelated WinEvent
    // between them. The rejected command is never queued or replayed.
    // Host-shaped identity: 16-hex-digit FILETIME creation stamps, and one
    // owner-loop tick per command turn like `dispatch_directional_intent`.
    // Fake handles never actually take focus, so every command names the
    // same origin foreground.
    fn observed_at(hwnd: u64, token: &str, creation: &str, x: i32) -> ObservedWindow {
        let visible = Rect {
            x,
            y: 100,
            w: 200,
            h: 200,
        };
        let outer = Rect {
            x: x - 8,
            y: 92,
            w: 216,
            h: 216,
        };
        ObservedWindow {
            hwnd,
            token: token.to_owned(),
            outer,
            visible,
            insets: crate::tiling::FrameInsets::measure(outer, visible),
            identity: ObservedTarget {
                hwnd,
                pid: 200 + hwnd as u32,
                process_creation: creation.to_owned(),
                exe_path: "C:\\Apps\\app.exe".to_owned(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
            },
            facts: plain_facts(),
            member_tag: Some(format!("tag-{token}")),
        }
    }
    fn fresh_focus(reply: &WorldReplyV4, want: &str) -> String {
        let hit = reply
            .focus_request
            .as_ref()
            .expect("one fresh focus request");
        assert!(
            hit.id.starts_with("focus-"),
            "fresh command focus id, got {:?}",
            hit.id
        );
        assert_eq!(
            hit.target,
            tiler_core::world_report::FocusTarget::Window(WindowId(want.to_owned())),
            "correct focus target"
        );
        hit.id.clone()
    }
    let mut state = test_state();
    state.ensure_device("DEV1");
    for (hwnd, token, creation) in [
        (101, "w1", "01dc9a1b2c3d4e01"),
        (102, "w2", "01dc9a1b2c3d4e02"),
        (103, "w3", "01dc9a1b2c3d4e03"),
    ] {
        let key = crate::native_guards::WindowKey {
            hwnd,
            pid: 200 + hwnd as u32,
            creation: creation.to_owned(),
        };
        state.member_tokens.insert(key.clone(), token.to_owned());
        state
            .member_tags
            .insert(key.clone(), format!("tag-{token}"));
        state.member_identity.insert(
            key,
            crate::model::ProcessIdentity {
                pid: 200 + hwnd as u32,
                process_creation: creation.to_owned(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Apps\\app.exe".to_owned(),
            },
        );
    }
    let observed = vec![
        observed_at(101, "w1", "01dc9a1b2c3d4e01", 0),
        observed_at(102, "w2", "01dc9a1b2c3d4e02", 270),
        observed_at(103, "w3", "01dc9a1b2c3d4e03", 540),
    ];
    let (dir, store, areas, fulls) = route_dirs("catchup-starve");
    let me = route_me();
    state.tick += 1;
    super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        101,
        &fulls,
        None,
    )
    .expect("seed converges");
    let focus = |window: &str, direction: &str| WorldCommand::FocusDirectional {
        window: tiler_core::world_report::FocusDirectionalSubject::Window(WindowId(
            window.to_owned(),
        )),
        direction: tiler_core::directional::Direction::parse_wire(direction).expect("direction"),
    };
    let command = |state: &mut super::TileLoop, window: &str, direction: &str| {
        // One owner-loop turn per command, like `dispatch_directional_intent`.
        state.tick += 1;
        super::world_tick::run_world_command(
            state,
            &me,
            &store,
            &dir,
            &observed,
            &[],
            &areas,
            101,
            &fulls,
            focus(window, direction),
            None,
        )
    };
    // Valid Left and Up from the bottom-right origin: w1 reaches w2 to the
    // left and w3 above (core layout tiles w2 full-height left, w3 top-right).
    let left_id = fresh_focus(
        &command(&mut state, "w1", "left")
            .expect("left dispatches")
            .reply,
        "w2",
    );
    let up_id = fresh_focus(
        &command(&mut state, "w1", "up")
            .expect("up dispatches")
            .reply,
        "w3",
    );
    // A relative selection past the ring rejects unchanged, arming
    // observation-only catch-up.
    state.tick += 1;
    assert!(
        super::world_tick::run_world_command(
            &mut state,
            &me,
            &store,
            &dir,
            &observed,
            &[],
            &areas,
            101,
            &fulls,
            WorldCommand::SelectRelative {
                output: None,
                delta: 99,
            },
            None,
        )
        .is_none(),
        "out-of-range selection must core-reject"
    );
    // Same origin, no unrelated WinEvent between: the owed catch-up must
    // have run, so both dispatch again with their own fresh effects.
    let left_again_id = fresh_focus(
        &command(&mut state, "w1", "left")
            .expect("owed catch-up serves left")
            .reply,
        "w2",
    );
    let up_again_id = fresh_focus(
        &command(&mut state, "w1", "up")
            .expect("owed catch-up serves up")
            .reply,
        "w3",
    );
    let mut ids = vec![left_id, up_id, left_again_id, up_again_id];
    ids.sort();
    ids.dedup();
    assert_eq!(
        ids.len(),
        4,
        "unique fresh effect per valid command, never a replay"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Drive one command-lane turn through the real scheduler with the given
/// workspace batch. Returns the tick delta. The injected observe fixture
/// makes the owed reconcile pass a tick-only no-op in tests; the key-up
/// and poll lanes never enumerate.
#[allow(clippy::too_many_arguments)]
fn drive_command_lane(
    state: &mut super::TileLoop,
    me: &crate::model::ProcessIdentity,
    dir: &std::path::Path,
    store: &crate::storage::LedgerStore,
    areas: &[MonitorArea],
    batch: Vec<QueuedWorkspaceIntent>,
    hook_drain_woke: bool,
) -> u64 {
    let before = state.tick;
    let mut monitor_areas = areas.to_vec();
    let mut fulls = monitor_areas.iter().map(|a| a.full).collect::<Vec<_>>();
    let mut monitor_retry_pending = false;
    let mut monitor = monitor_areas[0].clone();
    let mut monitor_count = monitor_areas.len();
    let log_path = state.log_path.clone();
    let mut owner_work = OwnerWorkGuard::begin(false, &log_path, 0, before, None);
    let ow_counts = OwnerWaitCounts::default();
    let mut snap_primed = false;
    let location_wake =
        std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("location wake created"));
    let location_sink = super::observe::LocationEventSink::new(location_wake, false);
    let flow = run_active_tick(
        state,
        me,
        dir,
        store,
        &mut monitor_areas,
        &mut fulls,
        &mut monitor,
        &mut monitor_count,
        std::time::Instant::now(),
        false,
        &mut monitor_retry_pending,
        false,
        true,
        hook_drain_woke,
        &log_path,
        &mut owner_work,
        &ow_counts,
        false,
        &mut snap_primed,
        0,
        0,
        0,
        0,
        batch
            .into_iter()
            .map(crate::snapkey::QueuedSnapEvent::Workspace)
            .collect::<Vec<_>>(),
        false,
        &mut None,
        &location_sink,
    );
    assert!(
        matches!(flow, TickFlow::Done),
        "command lane runs to completion"
    );
    state.tick.saturating_sub(before)
}

fn keyup_intent() -> QueuedWorkspaceIntent {
    // Win+1 key-up: consumed by the hook, never announced. Settles with
    // no world pass, exactly like the incident's coalesced turn.
    QueuedWorkspaceIntent {
        op: WorkspaceOp::Select,
        index: 1,
        follow: false,
        edge: SnapEdge::Up,
        origin: None,
        consumed: true,
        announce: false,
        stamp: crate::snapkey::PressStamp::default(),
        tick: std::time::Instant::now(),
    }
}

#[test]
fn keyup_only_turn_owes_observation_for_pending_foreground() {
    // Incident shape: the select tick's accepted setter arms in-flight
    // focus; the own foreground edge drains on the next turn coalesced
    // with a Win+1 key-up. The key-up settles with no world pass, so the
    // drained edge sits in the owner with no further wake owed. The turn
    // owes one observation-only pass instead of stranding the flight
    // until an unrelated wake (the pager message in the incident).
    // Pairing: this proves the pass is owed (delta 1); the resolution it
    // buys is pinned at the diff seam by
    // `keyup_owed_pass_resolves_armed_flight_as_own_landing`. The injected
    // reconcile short-circuit records the owed pass as a tick only.
    let mut state = test_state();
    state.ensure_device("DEV1");
    state.keyboard.takeover = true;
    let (dir, store, areas, _) = route_dirs("keyup-owed");
    let me = route_me();
    state.world.push_foreground_drain(vec![101], Vec::new(), 0);
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    let delta = drive_command_lane(
        &mut state,
        &me,
        &dir,
        &store,
        &areas,
        vec![keyup_intent()],
        false,
    );
    assert_eq!(
        delta, 1,
        "key-up-only turn with pending foreground owes one observation pass"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn co_woken_active_turn_consumes_pending_motion_notify() {
    // Co-arrival regression: another edge already woke this turn, and the
    // raw owner event for a pending focus-follows-cursor notification was
    // consumed by the wait. The active tick must still take the notification
    // on every turn; otherwise the side thread's pending bit stays set and
    // refuses every later motion wake.
    let mut state = test_state();
    state.ensure_device("DEV1");
    state.cursor_wake = super::cursor_wake::CursorWake::test_armed_with_pending_notify();
    let mut settings = crate::settings::Settings::default();
    settings.core.focus_follows_cursor = true;
    state.settings_live = Some(crate::settings::LiveSettings::fresh(settings, None));
    let (dir, store, areas, _) = route_dirs("cursor-notify-co-woken");
    let me = route_me();
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    // `drive_command_lane` passes `woke = true`, modeling the co-woken turn.
    drive_command_lane(&mut state, &me, &dir, &store, &areas, Vec::new(), false);
    assert!(
        state.cursor_wake.test_claim_notify(),
        "later motion must still be able to notify after a co-woken turn"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

fn hintwake_gate() -> &'static (std::sync::Mutex<bool>, std::sync::Condvar) {
    static GATE: std::sync::LazyLock<(std::sync::Mutex<bool>, std::sync::Condvar)> =
        std::sync::LazyLock::new(|| (std::sync::Mutex::new(false), std::sync::Condvar::new()));
    &GATE
}

fn hintwake_responder(request: super::HintRequest) -> super::HintResult {
    let (lock, available) = hintwake_gate();
    let mut released = lock.lock().unwrap();
    while !*released {
        released = available.wait(released).unwrap();
    }
    drop(released);
    super::HintResult {
        sample: request.sample,
        hints: tiler_core::size_hints::WindowSizeHints {
            min_w: Some(320),
            min_h: Some(240),
            max_w: Some(2560),
            max_h: Some(1440),
        },
        outcome: super::HintOutcome::Hint,
        generation: request.generation,
        ticket: request.ticket,
        cancelled: false,
    }
}

#[test]
fn pure_hint_completion_wakes_active_turn_and_merges() {
    // Pure hint wake regression: a worker completion carries no hook
    // edge and no other wake. The active tick must promote pending
    // results before its idle skip, enter the observation, and merge
    // them instead of stranding behind an unrelated wake.
    clear_pending_seams();
    *hintwake_gate().0.lock().unwrap() = false;
    let mut state = test_state();
    state.ensure_device("DEV1");
    let key = crate::native_guards::WindowKey {
        hwnd: 501_900,
        pid: 9901,
        creation: "proc-hintwake".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-hw".to_owned());
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: key.pid,
            process_creation: key.creation.clone(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    super::inject_pending_tag(key.hwnd, Some("tag-hw".to_owned()));
    state.hint_worker = super::hint_worker::HintWorker::try_new_with_responder(hintwake_responder);
    let mut window = observed_window();
    window.hwnd = key.hwnd;
    window.identity.hwnd = key.hwnd;
    window.identity.pid = key.pid;
    window.identity.process_creation = key.creation.clone();
    window.member_tag = Some("tag-hw".to_owned());
    let observed = vec![window];
    let (dir, store, areas, _) = route_dirs("hint-completion-wake");
    let me = route_me();
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(observed.clone(), Vec::new(), false);
    // First turn submits; the gated responder cannot complete yet.
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, true);
    assert!(matches!(flow, TickFlow::Done));
    assert!(
        !state.hint_logged.contains_key("w1"),
        "pending newcomer publishes nothing yet"
    );
    // Release the completion; it lands with no other wake pending.
    {
        let mut released = hintwake_gate().0.lock().unwrap();
        *released = true;
        hintwake_gate().1.notify_all();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !state
        .hint_worker
        .as_ref()
        .is_some_and(|worker| worker.has_results())
    {
        assert!(
            std::time::Instant::now() < deadline,
            "hint completion never landed"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // Pure hint turn: no wake flag, no events. It must not idle-skip.
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    assert!(
        matches!(flow, TickFlow::Done),
        "pure hint completion must enter the tick, not idle-skip"
    );
    assert_eq!(
        state.hint_logged.get("w1").and_then(|hints| hints.min_w),
        Some(320),
        "completion merged on the pure hint wake"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Stage the `pure_hint_completion_wakes_active_turn_and_merges`
/// fixture up to a landed-but-undrained completion: first turn submits
/// (gated responder), then the gate releases and the test waits for
/// `has_results`. Returns `(state, dir, store, areas)` with the
/// completion parked in the worker; the caller injects the observe
/// seam for the turn under test.
fn staged_hint_completion(
    tag: &str,
) -> (
    super::TileLoop,
    std::path::PathBuf,
    crate::storage::LedgerStore,
    Vec<MonitorArea>,
) {
    clear_pending_seams();
    *hintwake_gate().0.lock().unwrap() = false;
    let mut state = test_state();
    state.ensure_device("DEV1");
    let key = crate::native_guards::WindowKey {
        hwnd: 501_900,
        pid: 9901,
        creation: "proc-hintwake".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-hw".to_owned());
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: key.pid,
            process_creation: key.creation.clone(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    super::inject_pending_tag(key.hwnd, Some("tag-hw".to_owned()));
    state.hint_worker = super::hint_worker::HintWorker::try_new_with_responder(hintwake_responder);
    let mut window = observed_window();
    window.hwnd = key.hwnd;
    window.identity.hwnd = key.hwnd;
    window.identity.pid = key.pid;
    window.identity.process_creation = key.creation.clone();
    window.member_tag = Some("tag-hw".to_owned());
    let observed = vec![window];
    let (dir, store, areas, _) = route_dirs(tag);
    let me = route_me();
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(observed, Vec::new(), false);
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, true);
    assert!(matches!(flow, TickFlow::Done), "staging turn submits");
    {
        let mut released = hintwake_gate().0.lock().unwrap();
        *released = true;
        hintwake_gate().1.notify_all();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !state
        .hint_worker
        .as_ref()
        .is_some_and(|worker| worker.has_results())
    {
        assert!(
            std::time::Instant::now() < deadline,
            "hint completion never landed"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    (state, dir, store, areas)
}

#[test]
fn hint_results_on_coincident_command_turn_enter_owed_observation() {
    // B3 stranded shape (events lane): a command batch drains on the
    // same turn the hint completion lands, the lane enters no world
    // tick, and `hook_drain_woke` is false. The owed observation
    // (`has_results && !entered_world_tick`) must still collect and
    // merge instead of waiting for an unrelated wake. The injected
    // reconcile short-circuit records the owed pass as a tick only, so
    // the merge assertion rides the follow-up pure hint turn: the owed
    // pass is what re-promotes the parked results on that turn.
    let (mut state, dir, store, areas) = staged_hint_completion("hint-cmd-owed");
    let me = route_me();
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    let mut window = observed_window();
    window.hwnd = 501_900;
    window.identity.hwnd = 501_900;
    window.identity.pid = 9901;
    window.identity.process_creation = "proc-hintwake".to_owned();
    window.member_tag = Some("tag-hw".to_owned());
    inject_pending_observe(vec![window.clone()], Vec::new(), false);
    state.keyboard.takeover = true;
    let delta = drive_command_lane(
        &mut state,
        &me,
        &dir,
        &store,
        &areas,
        vec![keyup_intent()],
        false,
    );
    assert_eq!(
        delta, 1,
        "coincident command turn owes one observation for the hint results"
    );
    assert!(
        state
            .hint_worker
            .as_ref()
            .is_some_and(|worker| worker.has_results()),
        "injected short-circuit leaves results parked for the observing turn"
    );
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(vec![window], Vec::new(), false);
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    assert!(matches!(flow, TickFlow::Done));
    assert_eq!(
        state.hint_logged.get("w1").and_then(|hints| hints.min_w),
        Some(320),
        "stranded completion merged after the owed pass"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hint_results_survive_enum_failed_owed_pass_without_spinning() {
    // B3 enum-failed shape: the owed pass runs but enumeration fails,
    // so no world tick enters and the results stay parked in the
    // worker (drained only on an observing tick). The run-loop
    // backoff (armed by the caller on `entered == false`) bounds the
    // retry; here the tick itself must leave the results undrained
    // and unmerged, then merge cleanly once enumeration succeeds.
    let (mut state, dir, store, areas) = staged_hint_completion("hint-enum-fail");
    let me = route_me();
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), true);
    state.keyboard.takeover = true;
    let _delta = drive_command_lane(
        &mut state,
        &me,
        &dir,
        &store,
        &areas,
        vec![keyup_intent()],
        false,
    );
    // The injected short-circuit still records the owed pass as a
    // tick delta; the contract under test is that no world tick
    // entered, so the results stay parked (the run-loop backoff
    // bounds the retry) instead of merging or spinning.
    assert!(
        state
            .hint_worker
            .as_ref()
            .is_some_and(|worker| worker.has_results()),
        "results stay parked after the failed pass (backoff retries, no zero-spin)"
    );
    assert!(
        !state.hint_logged.contains_key("w1"),
        "no merge without an observation"
    );
    // Enumeration recovers: the parked results merge on the next turn
    // with no unrelated wake (pure hint wake promotes again).
    let mut window = observed_window();
    window.hwnd = 501_900;
    window.identity.hwnd = 501_900;
    window.identity.pid = 9901;
    window.identity.process_creation = "proc-hintwake".to_owned();
    window.member_tag = Some("tag-hw".to_owned());
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(vec![window], Vec::new(), false);
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    assert!(matches!(flow, TickFlow::Done));
    assert_eq!(
        state.hint_logged.get("w1").and_then(|hints| hints.min_w),
        Some(320),
        "parked results merge once enumeration succeeds"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn due_retry_behind_enum_failure_parks_until_observation_recovers() {
    // Spot-check shape: a due unproven retry (no undrained results)
    // promotes the tick, enumeration fails so no world tick enters,
    // and the retry stays armed (the run-loop backoff now covers this
    // owed kind too) instead of re-staging every pass. Once
    // enumeration recovers the same due retry re-offers on the next
    // eligible turn with no unrelated wake.
    clear_pending_seams();
    let mut state = test_state();
    state.ensure_device("DEV1");
    let key = crate::native_guards::WindowKey {
        hwnd: 501_950,
        pid: 9903,
        creation: "proc-retry-enum".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-re".to_owned());
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: key.pid,
            process_creation: key.creation.clone(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    super::inject_pending_tag(key.hwnd, Some("tag-re".to_owned()));
    let mut window = observed_window();
    window.hwnd = key.hwnd;
    window.identity.hwnd = key.hwnd;
    window.identity.pid = key.pid;
    window.identity.process_creation = key.creation.clone();
    window.member_tag = Some("tag-re".to_owned());
    let observed = vec![window];
    let (dir, store, areas, _) = route_dirs("hint-retry-enum-fail");
    let me = route_me();
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(observed.clone(), Vec::new(), false);
    // Seed through one observing turn, then arm a due retry as an
    // accepted unproven failure would (proven stays None). The
    // seeding turn may create the entry via the refresh lanes; when
    // it does not (injected short-circuit), insert the exact row.
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, true);
    assert!(matches!(flow, TickFlow::Done), "seeding turn observes");
    state.hint_entries.insert(
        key.clone(),
        super::hints::HintEntry::new("w1".to_owned(), "tag-re".to_owned()),
    );
    let due = std::time::Instant::now() - std::time::Duration::from_millis(1);
    for entry in state.hint_entries.values_mut() {
        entry.retry_at = Some(due);
        entry.retry_attempts = 1;
    }
    assert_eq!(
        super::rows::hint_retry_at(&state),
        Some(due),
        "retry armed and due"
    );
    assert!(
        !state
            .hint_worker
            .as_ref()
            .is_some_and(|worker| worker.has_results()),
        "no undrained results on this shape"
    );
    // Enum-failed turn: the due retry promotes, enumeration fails, no
    // world tick enters, nothing re-offers, retry stays armed.
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), true);
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    assert!(
        matches!(flow, TickFlow::Done),
        "due retry promotes the enum-failed turn instead of idle-skipping"
    );
    assert_eq!(
        super::rows::hint_retry_at(&state),
        Some(due),
        "failed observation leaves the due retry armed for the bounded backoff"
    );
    // Enumeration recovers: the still-due retry re-offers on the next
    // eligible turn (consumed by the refreshing tick) with no other wake.
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(observed, Vec::new(), false);
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    assert!(matches!(flow, TickFlow::Done));
    assert!(
        super::rows::hint_retry_at(&state).is_none_or(|at| at > due),
        "recovering observation consumes or re-arms the retry, never spins due"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Drive one production active-tick turn with an explicit wake flag and
/// return its flow (the command-lane driver above always passes a wake).
fn drive_turn(
    state: &mut super::TileLoop,
    me: &crate::model::ProcessIdentity,
    dir: &std::path::Path,
    store: &crate::storage::LedgerStore,
    areas: &[MonitorArea],
    woke: bool,
) -> TickFlow {
    let mut monitor_areas = areas.to_vec();
    let mut fulls = monitor_areas.iter().map(|a| a.full).collect::<Vec<_>>();
    let mut monitor_retry_pending = false;
    let mut monitor = monitor_areas[0].clone();
    let mut monitor_count = monitor_areas.len();
    let log_path = state.log_path.clone();
    let mut owner_work = OwnerWorkGuard::begin(false, &log_path, 0, state.tick, None);
    let ow_counts = OwnerWaitCounts::default();
    let mut snap_primed = false;
    let location_wake =
        std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("location wake created"));
    let location_sink = super::observe::LocationEventSink::new(location_wake, false);
    run_active_tick(
        state,
        me,
        dir,
        store,
        &mut monitor_areas,
        &mut fulls,
        &mut monitor,
        &mut monitor_count,
        std::time::Instant::now(),
        false,
        &mut monitor_retry_pending,
        false,
        woke,
        false,
        &log_path,
        &mut owner_work,
        &ow_counts,
        false,
        &mut snap_primed,
        0,
        0,
        0,
        0,
        Vec::new(),
        false,
        &mut None,
        &location_sink,
    )
}

#[test]
fn quiet_dir_watch_notify_consumes_pending_migrate_request() {
    use crate::tiling::MIGRATE_WORKSPACE_REQUEST_FILE;

    let (dir, store, areas, _) = route_dirs("quiet-migrate-notify");
    let me = route_me();
    let mut state = test_state();
    assert!(matches!(
        drive_turn(&mut state, &me, &dir, &store, &areas, false),
        TickFlow::Idle
    ));

    let watch = super::dir_watch::DirWatch::watched_names(&dir).expect("watch temp dir");
    let raw = watch.raw() as _;
    // The malformed body exercises consume/refuse without native migration.
    crate::storage::publish_no_overwrite(&dir, MIGRATE_WORKSPACE_REQUEST_FILE, b"not json", "test")
        .expect("publish migrate request");
    let wake = super::observe::pump_wait_with_intent(0, None, None, std::slice::from_ref(&raw));
    assert!(
        wake.notify && wake.full_turn(),
        "directory notify reaches the tick"
    );
    assert!(watch.rearm());

    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    // The outer wait's notify permits intake but is not itself tick work.
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    let consumed = !dir.join(MIGRATE_WORKSPACE_REQUEST_FILE).exists();
    clear_pending_seams();
    drop(watch);
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        matches!(flow, TickFlow::Done),
        "pending migrate promotes the turn"
    );
    assert!(consumed, "migrate poll consumes the pending request");
}

/// Stage a proved open gesture through the production START path: seed
/// homing with the ordinary observation tick, script the process
/// identity seams the native identity reads consume, then drain a real
/// `MoveSizeStart` hook edge so capture freezes the PRE rect, identity
/// key, member tag, and preview binding exactly as production does.
/// Returns the gesture identity plus the live-process handle (kept bound
/// by the caller so cached identity reads stay alive).
fn stage_open_gesture_via_start(
    state: &mut super::TileLoop,
    me: &crate::model::ProcessIdentity,
    dir: &std::path::Path,
    store: &crate::storage::LedgerStore,
    fulls: &[Rect],
    esc_seq: u64,
) -> (u64, super::observe::TestObservedProcess) {
    let key = crate::native_guards::WindowKey {
        hwnd: 101,
        pid: 202,
        creation: "proc-1".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-1".to_owned());
    state.hint_logged.insert(
        "w1".to_owned(),
        tiler_core::size_hints::WindowSizeHints::none(),
    );
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: 202,
            process_creation: "proc-1".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    let observed = vec![observed_window()];
    let areas = vec![area()];
    super::world_tick::run_observation_tick(
        state,
        me,
        store,
        dir,
        &observed,
        &[],
        &areas,
        0,
        fulls,
        None,
    )
    .expect("seed tick converges");
    super::observe::clear_observed_process_cache();
    super::observe::inject_observed_window_pid(101, 202);
    let live = super::observe::inject_observed_process(
        202,
        crate::model::ProcessIdentity {
            pid: 202,
            process_creation: "proc-1".to_owned(),
            user_sid: me.user_sid.clone(),
            session_id: me.session_id,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
        true,
        Ok(0x2000),
    );
    state.stable.insert(
        101,
        Rect {
            x: 0,
            y: 0,
            w: 200,
            h: 200,
        },
    );
    state.managed.insert(101);
    {
        let queue_arc = super::observe::hook_queue();
        let mut queue = queue_arc.lock().expect("hook queue");
        queue.clear();
        queue.push(super::observe::HookEvent::MoveSizeStart(101, esc_seq));
    }
    let log = crate::owner_log::OwnerLog::disabled();
    super::run_loop_wait::drain_hook_edges(state, me, &log);
    assert!(
        state.gesture_preview_start.contains_key(&101),
        "production START capture binds the proved gesture"
    );
    let gid = *state
        .gesture_seq
        .get(&101)
        .expect("production START allocates the gesture identity");
    assert_eq!(
        super::drag_candidate_gid(state),
        gid,
        "proved START is the cheap drag candidate under its gesture identity"
    );
    (gid, live)
}

#[test]
fn drag_pending_drains_and_demand_retained_on_paused_refresh() {
    // Scoped claim: on this paused turn the pending drag bit drains and
    // demand stays armed through the live gesture refresh. Independent
    // drag-wake promotion from a production-armed claim is pinned by
    // `raw_input_drag_wake_alone_reaches_preview_refresh`; the drag
    // identity fence itself is pinned pre-refresh in
    // `same_turn_end_start_distinct_identity_fence`.
    let mut state = test_state();
    state.ensure_device("DEV1");
    let (dir, store, areas, fulls) = route_dirs("drag-wake-refresh");
    let me = route_me();
    let (gid, _live) = stage_open_gesture_via_start(&mut state, &me, &dir, &store, &fulls, 7);
    assert!(
        super::run_loop_wait::gesture_sampling_open(&state),
        "precondition: the gesture is open"
    );
    state.settings_live = Some(crate::settings::LiveSettings::fresh(
        crate::settings::Settings::default(),
        None,
    ));
    state.cursor_wake = super::cursor_wake::CursorWake::test_armed_with_pending_drag_notify(gid);
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    assert!(
        matches!(flow, TickFlow::Paused),
        "the paused turn must reach the live gesture refresh branch"
    );
    assert!(
        state.cursor_wake.test_claim_drag_notify(),
        "pending drag drained on the turn and demand stayed armed"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn drag_demand_retires_on_suspend_entry_same_turn() {
    // Armed suspension entry through the production tick: the turn
    // that enters suspension must retire drag demand in that same
    // entry (armed already 0 when the suspended turn returns, via the
    // single suspension mode transition) - not on some later suspended
    // tick. A following quiet suspended turn stays idle with demand
    // still disarmed.
    let mut state = test_state();
    state.ensure_device("DEV1");
    let (dir, store, areas, fulls) = route_dirs("drag-suspend-retire");
    let me = route_me();
    let (gid, _live) = stage_open_gesture_via_start(&mut state, &me, &dir, &store, &fulls, 7);
    state.settings_live = Some(crate::settings::LiveSettings::fresh(
        crate::settings::Settings::default(),
        None,
    ));
    state.cursor_wake = super::cursor_wake::CursorWake::test_armed_with_pending_drag_notify(gid);
    assert_eq!(state.cursor_wake.armed_drag_gid(), gid);
    inject_pending_suspend(Some(true));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    assert!(
        matches!(flow, TickFlow::Suspended),
        "the turn enters suspension"
    );
    assert_eq!(
        state.cursor_wake.armed_drag_gid(),
        0,
        "suspension entry retires armed drag demand on the same turn"
    );
    assert!(
        !state.cursor_wake.test_claim_drag_notify(),
        "no drag claim survives suspension entry"
    );
    // A later quiet turn while still suspended owes no second disarm
    // wake: nothing is armed, nothing promotes, the turn stays idle.
    inject_pending_suspend(Some(true));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    assert!(
        matches!(flow, TickFlow::Idle),
        "later suspended quiet turn manufactures no wake"
    );
    assert_eq!(state.cursor_wake.armed_drag_gid(), 0);
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn drag_pending_without_open_gesture_stays_idle_and_disarms() {
    // No proved START: the same pending drag bit is consumed, counts no
    // wake, and the configure disarms demand so no later claim succeeds.
    let mut state = test_state();
    state.ensure_device("DEV1");
    state.settings_live = Some(crate::settings::LiveSettings::fresh(
        crate::settings::Settings::default(),
        None,
    ));
    state.cursor_wake = super::cursor_wake::CursorWake::test_armed_with_pending_drag_notify(1);
    let (dir, store, areas, _) = route_dirs("drag-wake-idle");
    let me = route_me();
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    assert!(
        matches!(flow, TickFlow::Idle),
        "idle drag pending must not manufacture a turn"
    );
    assert!(
        !state.cursor_wake.test_claim_drag_notify(),
        "drag demand disarmed with no open gesture"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ended_gesture_configure_disarms_drag_demand() {
    // Production END drain (gesture tables present, active removed): the
    // settling turn's configure recomputes demand false and disarms.
    let mut state = test_state();
    state.ensure_device("DEV1");
    let (dir, store, areas, fulls) = route_dirs("drag-wake-ended");
    let me = route_me();
    let (gid, _live) = stage_open_gesture_via_start(&mut state, &me, &dir, &store, &fulls, 7);
    {
        let queue_arc = super::observe::hook_queue();
        let mut queue = queue_arc.lock().expect("hook queue");
        queue.clear();
        queue.push(super::observe::HookEvent::MoveSizeEnd(
            101,
            Some((10, 10)),
            7,
        ));
    }
    let log = crate::owner_log::OwnerLog::disabled();
    super::run_loop_wait::drain_hook_edges(&mut state, &me, &log);
    assert!(
        !state.active.contains(&101),
        "production END drain closes the gesture"
    );
    assert_eq!(super::drag_candidate_gid(&state), 0);
    state.settings_live = Some(crate::settings::LiveSettings::fresh(
        crate::settings::Settings::default(),
        None,
    ));
    state.cursor_wake = super::cursor_wake::CursorWake::test_armed_with_pending_drag_notify(gid);
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    // `woke = true` models the END drain edge that woke this turn.
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, true);
    assert!(matches!(flow, TickFlow::Done), "settling turn completes");
    assert!(
        !state.cursor_wake.test_claim_drag_notify(),
        "END disarmed drag demand at configure"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Fresh armed open-gesture fixture for the sampling-promotion route
/// proofs: production START capture, live settings (so the refresh may
/// arm drag demand), a passive Raw Input seam, and the offline suspend/
/// elevation/observation seams scripted for one turn. No refresh has run.
#[allow(clippy::type_complexity)]
fn armed_open_gesture(
    name: &str,
    esc_seq: u64,
) -> (
    super::TileLoop,
    crate::model::ProcessIdentity,
    std::path::PathBuf,
    crate::storage::LedgerStore,
    Vec<MonitorArea>,
    u64,
    super::observe::TestObservedProcess,
) {
    let mut state = test_state();
    state.ensure_device("DEV1");
    let (dir, store, areas, fulls) = route_dirs(name);
    let me = route_me();
    let (gid, live) = stage_open_gesture_via_start(&mut state, &me, &dir, &store, &fulls, esc_seq);
    state.settings_live = Some(crate::settings::LiveSettings::fresh(
        crate::settings::Settings::default(),
        None,
    ));
    state.cursor_wake = super::cursor_wake::CursorWake::test_passive();
    assert!(
        state.preview_bound.is_empty(),
        "precondition: no preview refresh has run"
    );
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    (state, me, dir, store, areas, gid, live)
}

/// The turn reached the held-gesture preview refresh: the paused branch
/// returned and the refresh bound the mover after its lifetime, scope and
/// observation proofs.
fn assert_preview_refreshed(state: &super::TileLoop, flow: TickFlow, route: &str) {
    assert!(
        matches!(flow, TickFlow::Paused),
        "{route}: the turn must reach the paused preview refresh"
    );
    assert!(
        state.preview_bound.contains_key(&101),
        "{route}: the refresh must bind the open mover"
    );
}

#[test]
fn armed_open_gesture_arms_no_wait_deadline() {
    // Quiet hold: a production-START proved open gesture arms no
    // sampling deadline in the shared production mapping, so the wait
    // selects infinite (`NoneIdle`) and a no-event turn stays idle
    // with no preview refresh. Motion reaches the refresh through the
    // location, Raw Input and END edges pinned below instead. An
    // ordinary run-end deadline still forwards through the same
    // mapping and bounds the wait.
    let (mut state, me, dir, store, areas, _gid, _live) =
        armed_open_gesture("no-gesture-deadline", 7);
    assert!(
        super::run_loop_wait::gesture_sampling_open(&state),
        "precondition: the proved START gesture is open"
    );
    let now = std::time::Instant::now();
    let deadlines =
        super::run_loop_wait::owner_deadlines(&state, now, None, None, None, None, false);
    let sel = super::run_loop_wait::owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, super::run_loop_wait::OwnerWaitSource::NoneIdle);
    assert_eq!(
        sel.requested_ms,
        u32::MAX,
        "an open gesture alone arms no bounded wait"
    );
    assert!(!sel.already_due);
    // The shared mapping still forwards an ordinary bounded run.
    let run_end = now + std::time::Duration::from_secs(7);
    let deadlines =
        super::run_loop_wait::owner_deadlines(&state, now, None, None, None, Some(run_end), false);
    let sel = super::run_loop_wait::owner_deadline_source(now, &deadlines);
    assert_eq!(sel.source, super::run_loop_wait::OwnerWaitSource::RunEnd);
    assert!(
        (6900..=7000).contains(&sel.requested_ms),
        "{}",
        sel.requested_ms
    );
    // No edge on the turn: idle, and no preview refresh runs.
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
    assert!(
        matches!(flow, TickFlow::Idle),
        "a no-event hold turn stays idle"
    );
    assert!(
        state.preview_bound.is_empty(),
        "no preview refresh without an edge"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn location_edge_alone_reaches_preview_refresh() {
    use crate::ffi::WinEventSink as _;
    use windows_sys::Win32::UI::WindowsAndMessaging::{EVENT_OBJECT_LOCATIONCHANGE, OBJID_WINDOW};
    // Ordinary drag: the mover's own location edge enters through the
    // dedicated location sink, promotes at the drain boundary, and wakes
    // the turn.
    let (mut state, me, dir, store, areas, _gid, _live) = armed_open_gesture("promo-location", 7);
    let wake =
        std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("location wake created"));
    let sink = super::observe::LocationEventSink::new(std::sync::Arc::clone(&wake), false);
    sink.on_win_event(crate::ffi::WinEvent {
        event: EVENT_OBJECT_LOCATIONCHANGE,
        hwnd: 101,
        id_object: OBJID_WINDOW,
        thread: 11,
        time: 12,
    });
    assert!(
        crate::ffi::event_signaled(&wake),
        "location edge signals the owner"
    );
    assert_eq!(sink.promote_inbox(), 1);
    let drain = super::run_loop_wait::drain_hook_edges(
        &mut state,
        &me,
        &crate::owner_log::OwnerLog::disabled(),
    );
    assert!(drain.woke, "the promoted location edge wakes the drain");
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, drain.woke);
    assert_preview_refreshed(&state, flow, "location edge");
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn raw_input_drag_wake_alone_reaches_preview_refresh() {
    // Outline drag: no location edge. Demand is
    // armed through the refresh's own setter for the proved identity;
    // the side thread then claims on motion, and only that claim wakes.
    let (mut state, me, dir, store, areas, gid, _live) = armed_open_gesture("promo-raw-input", 7);
    state.cursor_wake.set_drag(gid, std::time::Instant::now());
    assert!(
        state.cursor_wake.test_claim_drag_notify(),
        "the side thread claims the armed drag demand"
    );
    let drain = super::run_loop_wait::drain_hook_edges(
        &mut state,
        &me,
        &crate::owner_log::OwnerLog::disabled(),
    );
    assert!(!drain.woke, "no hook edge rides the drag wake");
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, drain.woke);
    assert_preview_refreshed(&state, flow, "raw input drag");
    assert!(
        state.cursor_wake.test_claim_drag_notify(),
        "the turn drained the claim and the refresh kept demand armed"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn end_edge_alone_reaches_gesture_finish() {
    // Release: the drained END wakes the settle (the closed gesture no
    // longer holds sampling open either).
    let (mut state, me, dir, store, areas, _gid, _live) = armed_open_gesture("promo-end", 7);
    {
        let queue_arc = super::observe::hook_queue();
        let mut queue = queue_arc.lock().expect("hook queue");
        queue.clear();
        queue.push(super::observe::HookEvent::MoveSizeEnd(
            101,
            Some((10, 10)),
            7,
        ));
    }
    let drain = super::run_loop_wait::drain_hook_edges(
        &mut state,
        &me,
        &crate::owner_log::OwnerLog::disabled(),
    );
    assert!(drain.woke, "the END edge wakes the drain");
    assert!(!super::run_loop_wait::gesture_sampling_open(&state));
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, drain.woke);
    assert!(matches!(flow, TickFlow::Done), "END turn runs the settle");
    assert!(
        !state.gesture_preview_start.contains_key(&101) && !state.gesture_seq.contains_key(&101),
        "the settle finished the gesture and its preview binding"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Offline product bridge: fake handle (no thread, no hooks) over
/// fresh channels, so `input_bridge: Some` route tests drive the
/// real branch checks with zero native effects.
fn install_test_input_bridge(state: &mut super::TileLoop) {
    let handle = crate::input_pump::InputHandle::test_fake_handle(
        None,
        crate::snapkey::KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        },
    );
    let channels = handle.channels().clone();
    state.input_bridge = Some(super::InputBridge {
        channels: std::sync::Arc::clone(&channels),
        sender: crate::input_pump::InboxSender::new(std::sync::Arc::clone(&channels.inbox)),
        handle,
        last_snapshot: None,
        retry_gen: None,
        published_gen: crate::input_handoff::fence_base_generation(),
        applied_gen: 0,
        last_faults: 0,
        last_deduped: 0,
        pending_ack: None,
        last_ack_logged: 0,
    });
}

#[test]
fn esc_edge_alone_latches_cancel_and_retires_drag_demand() {
    // Esc cancel wake, both routes: a physical Esc queues no batch,
    // so a quiet turn (`woke = false`) must promote on the pending
    // Esc edge alone (managed gesture open) and reach the real
    // latch, preview hide, and drag-demand retirement through the
    // paused refresh. Legacy reads the thread-local edge/sequence;
    // product (`input_bridge: Some`) reads the process-global edge
    // (Acquire) and hook clock. START snapshots the real pre-Esc
    // sequence for the route, so the callback bump after START
    // always orders newer. Serial guard: the callback bumps the
    // process-global Esc clock/edge shared with sibling Esc tests
    // (existing `fence_test_serial` seam). Clock assertions are
    // inequality only: non-fence tests also bump the shared clock.
    use std::sync::atomic::Ordering;
    let _guard = crate::input_handoff::fence_test_serial();
    for bridge in [false, true] {
        let route = if bridge { "bridge" } else { "legacy" };
        crate::input_handoff::global_esc_edge().store(false, Ordering::SeqCst);
        // Fresh hook state first so the legacy START sequence is the
        // real thread-local snapshot the Esc drive then advances.
        crate::snapkey::sys::test_ensure_state(crate::snapkey::KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        });
        let start_seq = if bridge {
            crate::snapkey::sys::shared_esc_seq()
        } else {
            crate::snapkey::sys::esc_seq()
        };
        let (mut state, me, dir, store, areas, gid, _live) =
            armed_open_gesture(&format!("promo-esc-cancel-{route}"), start_seq);
        if bridge {
            install_test_input_bridge(&mut state);
        }
        // Bind the preview (and arm drag demand) through a real
        // location refresh first, so the Esc turn hides a bound
        // preview.
        {
            use crate::ffi::WinEventSink as _;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                EVENT_OBJECT_LOCATIONCHANGE, OBJID_WINDOW,
            };
            let wake = std::sync::Arc::new(
                crate::ffi::create_auto_reset_event().expect("location wake created"),
            );
            let sink = super::observe::LocationEventSink::new(std::sync::Arc::clone(&wake), false);
            sink.on_win_event(crate::ffi::WinEvent {
                event: EVENT_OBJECT_LOCATIONCHANGE,
                hwnd: 101,
                id_object: OBJID_WINDOW,
                thread: 11,
                time: 12,
            });
            assert!(
                crate::ffi::event_signaled(&wake),
                "location edge signals the owner"
            );
            assert_eq!(sink.promote_inbox(), 1);
            let drain = super::run_loop_wait::drain_hook_edges(
                &mut state,
                &me,
                &crate::owner_log::OwnerLog::disabled(),
            );
            assert!(drain.woke, "the promoted location edge wakes the drain");
            let flow = drive_turn(&mut state, &me, &dir, &store, &areas, drain.woke);
            assert_preview_refreshed(&state, flow, "location edge");
        }
        assert_eq!(
            state.cursor_wake.armed_drag_gid(),
            gid,
            "precondition: drag demand armed by the refresh"
        );
        assert!(
            state.preview_bound.contains_key(&101),
            "precondition: preview bound by the refresh"
        );
        if bridge {
            assert!(
                !crate::input_handoff::global_esc_edge().load(Ordering::Acquire),
                "precondition: global Esc edge still clear after the refresh turn"
            );
        }
        inject_pending_suspend(Some(false));
        inject_pending_elevated(Some(false));
        inject_pending_observe(Vec::new(), Vec::new(), false);
        // Physical Esc down edge (flags 0: no injected input, no
        // hooks installed, no live effects): sets the thread-local
        // Esc flag/sequence plus the process-global clock and edge,
        // exactly as the production callback does.
        let clock_before = crate::input_handoff::global_esc_clock().load();
        crate::snapkey::sys::test_drive_llproc(crate::snapkey::VK_ESCAPE, 1, 0, 0);
        if bridge {
            assert!(
                crate::input_handoff::global_esc_edge().load(Ordering::Acquire),
                "precondition: global Esc edge latched for the owner"
            );
            assert_ne!(
                crate::input_handoff::global_esc_clock().load(),
                clock_before,
                "the Esc callback advances the hook clock"
            );
            assert_ne!(
                crate::input_handoff::global_esc_clock().load(),
                start_seq,
                "the post-START hook clock orders newer than START"
            );
        } else {
            assert!(
                crate::snapkey::sys::peek_esc_edge(),
                "precondition: thread-local Esc edge latched for the owner"
            );
            assert_ne!(
                crate::snapkey::sys::esc_seq(),
                start_seq,
                "the post-START thread-local sequence orders newer than START"
            );
        }
        let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
        assert!(
            matches!(flow, TickFlow::Paused),
            "{route}: the Esc edge alone must wake the open-gesture turn"
        );
        assert!(
            state.esc_latched.contains(&101),
            "{route}: the Esc edge latches the open gesture"
        );
        assert!(
            !state.preview_bound.contains_key(&101),
            "{route}: the latch hides the bound preview"
        );
        assert!(
            !state.gesture_preview_start.contains_key(&101),
            "{route}: the latch tears down the preview binding"
        );
        assert_eq!(
            state.cursor_wake.armed_drag_gid(),
            0,
            "{route}: the Esc turn retires drag demand"
        );
        if bridge {
            assert!(
                !crate::input_handoff::global_esc_edge().load(Ordering::Acquire),
                "bridge: the drain consumes the global Esc edge"
            );
        } else {
            assert!(
                !crate::snapkey::sys::peek_esc_edge(),
                "legacy: the drain consumes the thread-local Esc edge"
            );
        }
        crate::snapkey::sys::test_clear_state();
        clear_pending_seams();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn esc_edge_without_gesture_stays_idle() {
    // Bare Esc, both routes: no managed gesture is open, so a
    // pending Esc edge never promotes a quiet turn and stays
    // unconsumed behind the START sequence fence. Serial guard and
    // inequality-only clock assertions as above.
    use std::sync::atomic::Ordering;
    let _guard = crate::input_handoff::fence_test_serial();
    for bridge in [false, true] {
        let route = if bridge { "bridge" } else { "legacy" };
        crate::input_handoff::global_esc_edge().store(false, Ordering::SeqCst);
        let mut state = test_state();
        state.ensure_device("DEV1");
        if bridge {
            install_test_input_bridge(&mut state);
        }
        let (dir, store, areas, _) = route_dirs(&format!("esc-bare-idle-{route}"));
        let me = route_me();
        crate::snapkey::sys::test_ensure_state(crate::snapkey::KeyboardConfig {
            takeover: true,
            allow_win_l: false,
        });
        let clock_before = crate::input_handoff::global_esc_clock().load();
        crate::snapkey::sys::test_drive_llproc(crate::snapkey::VK_ESCAPE, 1, 0, 0);
        if bridge {
            assert!(
                crate::input_handoff::global_esc_edge().load(Ordering::Acquire),
                "precondition: global Esc edge latched for the owner"
            );
            assert_ne!(
                crate::input_handoff::global_esc_clock().load(),
                clock_before,
                "the Esc callback advances the hook clock"
            );
        } else {
            assert!(
                crate::snapkey::sys::peek_esc_edge(),
                "precondition: thread-local Esc edge latched for the owner"
            );
        }
        let flow = drive_turn(&mut state, &me, &dir, &store, &areas, false);
        assert!(
            matches!(flow, TickFlow::Idle),
            "{route}: bare Esc with no gesture stays idle"
        );
        assert!(
            state.esc_latched.is_empty(),
            "{route}: nothing latches without a gesture"
        );
        if bridge {
            assert!(
                crate::input_handoff::global_esc_edge().load(Ordering::Acquire),
                "bridge: the bare global edge stays unconsumed"
            );
        } else {
            assert!(
                crate::snapkey::sys::peek_esc_edge(),
                "legacy: the bare thread-local edge stays unconsumed"
            );
        }
        crate::input_handoff::global_esc_edge().store(false, Ordering::SeqCst);
        crate::snapkey::sys::test_clear_state();
        clear_pending_seams();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn pager_sync_only_staged_turn_does_not_promote_sampling() {
    // Feedback shape: a previous refresh's reply advanced the presentation
    // revision, so only the pager-sync leg stages a zero-timeout collect.
    // That collect returns WAIT_TIMEOUT with no edge; it must not promote
    // the held-gesture sample (the refresh would advance the revision
    // again and re-stage).
    let (mut state, me, dir, store, areas, _gid, _live) = armed_open_gesture("promo-pager-sync", 7);
    state.pager_native_dirty = false;
    state.pager_gate_dirty = false;
    state.pager_present_dirty = false;
    state.pager_areas_fp = super::pager_host::areas_fingerprint(&areas);
    let rev = state
        .world
        .last_reply()
        .map(|reply| reply.presentation.rev)
        .expect("seed reply applied");
    state.pager_presented_rev = Some(rev.wrapping_sub(1));
    assert!(super::pager_host::pager_revision_pending(&state));
    assert_eq!(
        super::run_loop_wait::staged_source_with_hint(
            &state,
            &None,
            false,
            &areas,
            None,
            std::time::Instant::now()
        ),
        Some("pager-sync"),
        "only the pager-sync leg stages this wait"
    );
    let drain = super::run_loop_wait::drain_hook_edges(
        &mut state,
        &me,
        &crate::owner_log::OwnerLog::disabled(),
    );
    assert!(!drain.woke);
    let flow = drive_turn(&mut state, &me, &dir, &store, &areas, drain.woke);
    assert!(
        matches!(flow, TickFlow::Idle),
        "a pager-sync-only staged turn stays idle"
    );
    assert!(
        state.preview_bound.is_empty(),
        "no preview refresh ran on the staged turn"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn keyup_only_turn_without_pending_foreground_stays_quiet() {
    // No drained edges, no owed pass: the same settled-only batch must
    // not spend a pointless observation.
    let mut state = test_state();
    state.ensure_device("DEV1");
    state.keyboard.takeover = true;
    let (dir, store, areas, _) = route_dirs("keyup-quiet");
    let me = route_me();
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    let delta = drive_command_lane(
        &mut state,
        &me,
        &dir,
        &store,
        &areas,
        vec![keyup_intent()],
        false,
    );
    assert_eq!(
        delta, 0,
        "settled-only turn with no pending foreground observes nothing"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn journey_snapshot_refreshes_at_command_delivery_before_callback() {
    use crate::ffi::WinEventSink as _;
    use windows_sys::Win32::UI::WindowsAndMessaging::EVENT_SYSTEM_SWITCHSTART;
    // Same-turn freshness: a real command dispatch refreshes the published
    // journey snapshot at delivery, so a callback firing on a nested pump
    // during the native apply below sees the new command sequence plus
    // core revision with no manual republish between command and callback.
    let mut state = test_state();
    state.ensure_device("DEV1");
    let key = crate::native_guards::WindowKey {
        hwnd: 101,
        pid: 202,
        creation: "proc-1".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-1".to_owned());
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: 202,
            process_creation: "proc-1".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    let observed = vec![observed_window()];
    let (dir, store, areas, fulls) = route_dirs("journey-cmd");
    let me = route_me();
    super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("seed tick converges");
    assert!(super::observe::take_switch_edges().is_empty());
    assert_eq!(super::observe::take_journey_dropped(), 0);
    super::observe::set_switch_diag_enabled(true);
    state.trace = true;
    let out = state.output_token("DEV1");
    let current = state
        .world
        .engine()
        .logical_view(&out)
        .expect("current view");
    let target = state
        .world
        .engine()
        .logical_ring(&out)
        .into_iter()
        .find(|id| id != &current)
        .expect("second workspace");
    let reply = super::world_tick::run_world_command(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        tiler_core::world_report::WorldCommand::SelectWorkspace {
            output: tiler_core::directional::OutputId(out),
            workspace: tiler_core::directional::WorkspaceId(target),
        },
        None,
    )
    .expect("command delivers");
    let want_seq = state.world.next_command_seq().saturating_sub(1);
    assert!(want_seq >= 1, "one command assigned this turn");
    super::observe::JourneyEventSink.on_win_event(crate::ffi::WinEvent {
        event: EVENT_SYSTEM_SWITCHSTART,
        hwnd: 101,
        id_object: 0,
        thread: 1,
        time: 2,
    });
    let edges = super::observe::take_switch_edges();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].observed_command_seq_at_delivery, want_seq);
    assert_eq!(
        edges[0].observed_core_revision_at_delivery,
        reply.reply.state_revision
    );
    // An observation delivery also refreshes the revision before native
    // pumps, without assigning another command sequence.
    super::observe::publish_journey_snapshot(0, 0);
    super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("observation delivers");
    super::observe::JourneyEventSink.on_win_event(crate::ffi::WinEvent {
        event: EVENT_SYSTEM_SWITCHSTART,
        hwnd: 101,
        id_object: 0,
        thread: 1,
        time: 3,
    });
    let edges = super::observe::take_switch_edges();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].observed_command_seq_at_delivery, want_seq);
    assert_eq!(
        edges[0].observed_core_revision_at_delivery,
        state.world.engine().state_revision()
    );
    super::observe::set_switch_diag_enabled(false);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn real_command_turn_consumes_pending_without_extra_pass() {
    // A real select turn dispatches through the owner and consumes the
    // drained edge at apply entry, so no owed pass follows: exactly one
    // tick (the command's own), never a redundant observation.
    let mut state = test_state();
    state.ensure_device("DEV1");
    state.keyboard.takeover = true;
    let key = crate::native_guards::WindowKey {
        hwnd: 101,
        pid: 202,
        creation: "proc-1".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-1".to_owned());
    state.member_identity.insert(
        key,
        crate::model::ProcessIdentity {
            pid: 202,
            process_creation: "proc-1".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    let observed = vec![observed_window()];
    let (dir, store, areas, fulls) = route_dirs("real-cmd");
    let me = route_me();
    super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("seed converges");
    // The drained own edge, exactly as `run_tile_loop` pushes it after
    // the hook-edge drain and before the tick.
    state.world.push_foreground_drain(vec![101], Vec::new(), 0);
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(observed.clone(), Vec::new(), false);
    inject_pending_foreground(Some(101));
    let select_down = QueuedWorkspaceIntent {
        op: WorkspaceOp::Select,
        index: 1,
        follow: false,
        edge: SnapEdge::Down,
        origin: None,
        consumed: true,
        announce: true,
        stamp: crate::snapkey::PressStamp::default(),
        tick: std::time::Instant::now(),
    };
    let delta = drive_command_lane(
        &mut state,
        &me,
        &dir,
        &store,
        &areas,
        vec![select_down],
        false,
    );
    assert!(
        state.world.last_reply().is_some(),
        "real select dispatches through the owner"
    );
    assert_eq!(
        delta, 1,
        "real command turn consumes the edge with no extra observation pass"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hook_drain_keyup_owes_exactly_one_observation() {
    // Non-foreground hook drain + key-up owes one observation pass.
    // (Existing quiet test covers the no-drain case.)
    let mut state = test_state();
    state.ensure_device("DEV1");
    state.keyboard.takeover = true;
    let (dir, store, areas, _) = route_dirs("hook-drain-keyup");
    let me = route_me();
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(Vec::new(), Vec::new(), false);
    let delta = drive_command_lane(
        &mut state,
        &me,
        &dir,
        &store,
        &areas,
        vec![keyup_intent()],
        true,
    );
    assert_eq!(
        delta, 1,
        "hook-drain wake + key-up owes one observation pass"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn real_command_with_hook_drain_needs_no_extra_pass() {
    // A lane that entered a world tick already captured fresh inputs.
    let mut state = test_state();
    state.ensure_device("DEV1");
    state.keyboard.takeover = true;
    let key = crate::native_guards::WindowKey {
        hwnd: 101,
        pid: 202,
        creation: "proc-1".to_owned(),
    };
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state.member_tags.insert(key.clone(), "tag-1".to_owned());
    state.member_identity.insert(
        key,
        crate::model::ProcessIdentity {
            pid: 202,
            process_creation: "proc-1".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        },
    );
    let observed = vec![observed_window()];
    let (dir, store, areas, fulls) = route_dirs("real-cmd-hook-drain");
    let me = route_me();
    super::world_tick::run_observation_tick(
        &mut state,
        &me,
        &store,
        &dir,
        &observed,
        &[],
        &areas,
        0,
        &fulls,
        None,
    )
    .expect("seed converges");
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    inject_pending_observe(observed.clone(), Vec::new(), false);
    inject_pending_foreground(Some(101));
    let select_down = QueuedWorkspaceIntent {
        op: WorkspaceOp::Select,
        index: 1,
        follow: false,
        edge: SnapEdge::Down,
        origin: None,
        consumed: true,
        announce: true,
        stamp: crate::snapkey::PressStamp::default(),
        tick: std::time::Instant::now(),
    };
    let delta = drive_command_lane(
        &mut state,
        &me,
        &dir,
        &store,
        &areas,
        vec![select_down],
        true,
    );
    assert!(
        state.world.last_reply().is_some(),
        "real select dispatches through the owner"
    );
    assert_eq!(
        delta, 1,
        "real command with hook drain needs no extra observation pass"
    );
    clear_pending_seams();
    let _ = std::fs::remove_dir_all(&dir);
}
